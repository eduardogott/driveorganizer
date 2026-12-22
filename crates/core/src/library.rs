//! One portable file describing the whole library: `library.sqlite` at the top
//! of each library folder. Every photo/video with its date, place, people,
//! events, tags, rating and notes, plus the label hierarchy and people's birth
//! dates. It is a plain SQLite database, so it opens without this app in
//! DB Browser for SQLite, Python, Excel (via ODBC), DBeaver, the sqlite3 shell…
//!
//! Ready-made views:
//! * `photos` — one row per file with people/places/events/tags as text.
//! * `people_in_photos` — one row per (person, file) with the person's age.

use crate::db::{now, Catalog};
use anyhow::{Context, Result};
use rusqlite::params;

pub const LIBRARY_FILE: &str = "library.sqlite";
/// Older versions wrote this; it is removed when library.sqlite is written.
const OLD_LIBRARY_FILE: &str = "library.json";

const SCHEMA: &str = r#"
CREATE TABLE lib.info (key TEXT PRIMARY KEY, value TEXT);

CREATE TABLE lib.labels (
    id         INTEGER PRIMARY KEY,
    kind       TEXT NOT NULL,          -- person | place | event | tag
    name       TEXT NOT NULL,
    full_name  TEXT NOT NULL,          -- with the hierarchy: 'Brasil/Bahia/Salvador'
    parent_id  INTEGER,
    birth_date TEXT,                   -- people: '1950', '1950-03' or '1950-03-21'
    lat REAL, lon REAL,                -- places
    start_at TEXT, end_at TEXT,        -- events (local time)
    notes      TEXT
);

CREATE TABLE lib.files (
    id            INTEGER PRIMARY KEY,
    path          TEXT NOT NULL UNIQUE, -- relative to this file's folder, '/' separated
    kind          TEXT NOT NULL,        -- image | raw | video
    size          INTEGER NOT NULL,
    blake3        TEXT,
    original_size   INTEGER,            -- set when compressed: the original still on Google Drive
    original_blake3 TEXT,
    taken_at      TEXT,                 -- 'YYYY-MM-DD HH:MM:SS', local camera time
    date_source   TEXT,                 -- exif | sidecar | video | filename | manual | mtime
    lat REAL, lon REAL,
    location_source TEXT,               -- camera | manual (set on the map)
    camera        TEXT,
    width INTEGER, height INTEGER,
    duration      REAL,
    rating        INTEGER NOT NULL DEFAULT 0,
    favorite      INTEGER NOT NULL DEFAULT 0,
    notes         TEXT
);

CREATE TABLE lib.file_labels (
    file_id  INTEGER NOT NULL REFERENCES files(id),
    label_id INTEGER NOT NULL REFERENCES labels(id),
    PRIMARY KEY (file_id, label_id)
) WITHOUT ROWID;
CREATE INDEX lib.file_labels_label ON file_labels(label_id);
CREATE INDEX lib.files_taken ON files(taken_at);
"#;

// Views are created inside the library file itself (no `lib.` prefix allowed),
// so they must use only built-in SQL.
const VIEWS: &str = r#"
CREATE VIEW photos AS
SELECT f.*,
  (SELECT group_concat(l.full_name, ', ') FROM file_labels x JOIN labels l ON l.id=x.label_id WHERE x.file_id=f.id AND l.kind='person') AS people,
  (SELECT group_concat(l.full_name, ', ') FROM file_labels x JOIN labels l ON l.id=x.label_id WHERE x.file_id=f.id AND l.kind='place')  AS places,
  (SELECT group_concat(l.full_name, ', ') FROM file_labels x JOIN labels l ON l.id=x.label_id WHERE x.file_id=f.id AND l.kind='event')  AS events,
  (SELECT group_concat(l.full_name, ', ') FROM file_labels x JOIN labels l ON l.id=x.label_id WHERE x.file_id=f.id AND l.kind='tag')    AS tags
FROM files f;

-- Age in whole years on the day of the photo. Year-only birth dates count
-- from 1 July, year-month ones from the 15th.
CREATE VIEW people_in_photos AS
SELECT p.id AS person_id, p.name AS person, p.birth_date, f.id AS file_id, f.path, f.taken_at,
  CASE WHEN p.birth_date IS NULL OR f.taken_at IS NULL THEN NULL ELSE
    CAST(substr(f.taken_at, 1, 4) AS INTEGER) - CAST(substr(p.birth_date, 1, 4) AS INTEGER)
    - (substr(f.taken_at, 6, 5) < CASE length(p.birth_date)
                                    WHEN 4 THEN '07-01'
                                    WHEN 7 THEN substr(p.birth_date, 6, 2) || '-15'
                                    ELSE substr(p.birth_date, 6, 5) END)
  END AS age
FROM file_labels x
JOIN labels p ON p.id = x.label_id AND p.kind = 'person'
JOIN files f ON f.id = x.file_id;
"#;

impl Catalog {
    /// Write `library.sqlite` at the top of every library folder.
    pub fn write_libraries(&self) -> Result<usize> {
        let mut n = 0;
        for r in self.roots()? {
            n += self.write_library(r.id)?;
        }
        Ok(n)
    }

    /// Write `<root>/library.sqlite` describing every photo/video in that
    /// folder. Built in a temp file first, then renamed over the old one, so a
    /// crash never leaves a half-written library.
    pub fn write_library(&self, root_id: i64) -> Result<usize> {
        let dest = self.root_path(root_id)?;
        let tmp = dest.join(format!("{LIBRARY_FILE}.tmp"));
        let _ = std::fs::remove_file(&tmp);
        let tmp_str = tmp.to_string_lossy().to_string();

        self.conn
            .execute("ATTACH DATABASE ?1 AS lib", [&tmp_str])
            .context("creating library.sqlite")?;
        let res = self.fill_library(root_id);
        let _ = self.conn.execute_batch("DETACH DATABASE lib");
        let n = match res {
            Ok(n) => n,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        };
        // views live inside the file, so add them with a direct connection
        {
            let c = rusqlite::Connection::open(&tmp)?;
            c.execute_batch(VIEWS)?;
            c.execute_batch("PRAGMA journal_mode=DELETE; VACUUM;")?;
        }
        std::fs::rename(&tmp, dest.join(LIBRARY_FILE)).with_context(|| {
            format!("could not replace {LIBRARY_FILE} — is it open in another program?")
        })?;
        let _ = std::fs::remove_file(dest.join(OLD_LIBRARY_FILE));
        Ok(n)
    }

    fn fill_library(&self, root_id: i64) -> Result<usize> {
        let media = "f.root_id=?1 AND f.status='active' AND f.kind IN ('image','raw','video')";
        let iso = |c: &str| format!("strftime('%Y-%m-%d %H:%M:%S', {c}, 'unixepoch')");
        let tx = self.conn.unchecked_transaction()?;
        tx.execute_batch(SCHEMA)?;
        tx.execute(
            "INSERT INTO lib.info(key, value) VALUES
               ('format', 'drive-organizer-library'), ('version', '2'), ('generated_at', ?1), ('generator', ?2),
               ('notes', 'Dates are local camera time without time zone. path is relative to this file''s folder. original_* describe the file before compression (the copy kept on Google Drive). See the photos and people_in_photos views.')",
            params![
                chrono::DateTime::from_timestamp(now(), 0).map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string()),
                format!("Drive Organizer {}", env!("CARGO_PKG_VERSION"))
            ],
        )?;
        tx.execute(
            &format!(
                "WITH RECURSIVE tree(id, full_name) AS (
                    SELECT id, name FROM labels WHERE parent_id IS NULL
                    UNION ALL SELECT l.id, tree.full_name || '/' || l.name FROM labels l JOIN tree ON l.parent_id = tree.id)
                 INSERT INTO lib.labels(id, kind, name, full_name, parent_id, birth_date, lat, lon, start_at, end_at, notes)
                 SELECT l.id, l.kind, l.name, COALESCE(t.full_name, l.name), l.parent_id, l.birth_date, l.lat, l.lon,
                        {}, {}, l.notes
                 FROM labels l LEFT JOIN tree t ON t.id = l.id",
                iso("l.start_at"),
                iso("l.end_at")
            ),
            [],
        )?;
        let n = tx.execute(
            &format!(
                "INSERT INTO lib.files(id, path, kind, size, blake3, original_size, original_blake3, taken_at, date_source,
                                       lat, lon, location_source, camera, width, height, duration, rating, favorite, notes)
                 SELECT f.id, f.rel_path, f.kind, f.size, f.hash,
                        CASE WHEN f.orig_size IS NOT NULL AND f.orig_size <> f.size THEN f.orig_size END,
                        CASE WHEN f.orig_size IS NOT NULL AND f.orig_size <> f.size THEN f.orig_hash END,
                        {}, f.taken_src, f.lat, f.lon,
                        CASE WHEN f.lat IS NULL THEN NULL WHEN f.gps_src='manual' THEN 'manual' ELSE 'camera' END, f.camera, f.width, f.height, f.duration, f.rating, f.favorite, f.notes
                 FROM files f WHERE {media}",
                iso("f.taken_at")
            ),
            [root_id],
        )?;
        tx.execute(
            &format!("INSERT INTO lib.file_labels(file_id, label_id) SELECT fl.file_id, fl.label_id FROM file_labels fl JOIN files f ON f.id=fl.file_id WHERE {media}"),
            [root_id],
        )?;
        tx.commit()?;
        Ok(n)
    }
}
