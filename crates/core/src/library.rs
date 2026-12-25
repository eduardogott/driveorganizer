//! One portable file describing the whole library: `library.sqlite` at the top
//! of each library folder. Every photo/video with its date (and how precisely
//! it is known), where it came from, camera and exposure facts, checksums,
//! people, places, events and notes, plus the label hierarchy, people's birth
//! dates and the history of what was done. It is a plain SQLite database, so it
//! opens without this app in DB Browser for SQLite, Python, DBeaver, the
//! sqlite3 shell…
//!
//! Ready-made views:
//! * `photos` — one row per file with people/places/events as text.
//! * `people_in_photos` — one row per (person, file) with the person's age.
//!
//! Next to it: `library.sqlite.sha256` (its checksum) and dated snapshots in
//! `.organizer-backups/` (one per day, the last 30 days kept).

use crate::db::{now, Catalog};
use anyhow::{Context, Result};
use rusqlite::params;
use std::path::Path;

pub const LIBRARY_FILE: &str = "library.sqlite";
pub const BACKUPS_DIR: &str = ".organizer-backups";
const KEEP_SNAPSHOTS: usize = 30;
/// Older versions wrote this; it is removed when library.sqlite is written.
const OLD_LIBRARY_FILE: &str = "library.json";

const SCHEMA: &str = r#"
CREATE TABLE lib.info (key TEXT PRIMARY KEY, value TEXT);

CREATE TABLE lib.labels (
    id         INTEGER PRIMARY KEY,
    kind       TEXT NOT NULL,          -- person | place | event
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
    sha256        TEXT,
    blake3        TEXT,
    original_path   TEXT,               -- where it was in the Takeout (= on Google Drive), when re-filed
    original_name   TEXT,               -- set when compression changed the name (.png → .jpg)
    original_size   INTEGER,            -- set when compressed: the original still on Google Drive
    original_sha256 TEXT,
    original_blake3 TEXT,
    compression   TEXT,                 -- how it was compressed
    taken_at      TEXT,                 -- 'YYYY-MM-DD HH:MM:SS', local camera time
    date_precision TEXT,                -- exact | day | month | year | decade | unknown (only the file's own date)
    date_text     TEXT,                 -- the date as known: '1985', '1985-06', '1980s', '2011-01-01 10:00'
    date_source   TEXT,                 -- exif | sidecar | video | filename | manual | scan | mtime
    origin        TEXT,                 -- camera | phone | whatsapp | scanner | screenshot | edited | download | unknown
    origin_source TEXT,                 -- detected | manual
    lat REAL, lon REAL, altitude REAL,
    location_source TEXT,               -- camera | manual (set on the map)
    camera        TEXT,
    make TEXT, model TEXT, lens TEXT, software TEXT,
    iso INTEGER, exposure_s REAL, f_number REAL, focal_mm REAL,
    width INTEGER, height INTEGER,
    duration      REAL,
    video_codec TEXT, fps REAL, audio_codec TEXT,
    notes         TEXT,
    added_at      TEXT,                 -- first seen by the scanner
    reviewed_at   TEXT,
    edited_at     TEXT
);

CREATE TABLE lib.file_labels (
    file_id  INTEGER NOT NULL REFERENCES files(id),
    label_id INTEGER NOT NULL REFERENCES labels(id),
    PRIMARY KEY (file_id, label_id)
) WITHOUT ROWID;

-- What was done, when: scans, compressions, re-files, trash, restores…
CREATE TABLE lib.history (id INTEGER PRIMARY KEY, at TEXT NOT NULL, action TEXT NOT NULL, details TEXT);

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
  (SELECT group_concat(l.full_name, ', ') FROM file_labels x JOIN labels l ON l.id=x.label_id WHERE x.file_id=f.id AND l.kind='event')  AS events
FROM files f;

-- Age in whole years on the day of the photo. Year-only birth dates count
-- from 1 July, year-month ones from the 15th.
CREATE VIEW people_in_photos AS
SELECT p.id AS person_id, p.name AS person, p.birth_date, f.id AS file_id, f.path, f.taken_at, f.date_precision,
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
    /// crash never leaves a half-written library. Then its checksum and a
    /// dated snapshot are written next to it.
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
        let file = dest.join(LIBRARY_FILE);
        std::fs::rename(&tmp, &file).with_context(|| {
            format!("could not replace {LIBRARY_FILE} — is it open in another program?")
        })?;
        let _ = std::fs::remove_file(dest.join(OLD_LIBRARY_FILE));
        let sha = crate::hashing::hash_file(&file)?.sha256;
        std::fs::write(
            dest.join(format!("{LIBRARY_FILE}.sha256")),
            format!("{sha}  {LIBRARY_FILE}\n"),
        )?;
        snapshot(&dest, &file)?;
        Ok(n)
    }

    fn fill_library(&self, root_id: i64) -> Result<usize> {
        let media = "f.root_id=?1 AND f.status='active' AND f.kind IN ('image','raw','video')";
        let iso = |c: &str| format!("strftime('%Y-%m-%d %H:%M:%S', {c}, 'unixepoch')");
        let tx = self.conn.unchecked_transaction()?;
        tx.execute_batch(SCHEMA)?;
        let count = |sql: &str| -> Result<i64> { Ok(tx.query_row(sql, [root_id], |r| r.get(0))?) };
        let files = count(&format!("SELECT COUNT(*) FROM files f WHERE {media}"))?;
        let people = count("SELECT COUNT(*) FROM labels WHERE kind='person' AND ?1=?1")?;
        let places = count("SELECT COUNT(*) FROM labels WHERE kind='place' AND ?1=?1")?;
        let events = count("SELECT COUNT(*) FROM labels WHERE kind='event' AND ?1=?1")?;
        let last_scan: Option<String> = tx.query_row(
            &format!("SELECT {} FROM history WHERE action='scan' AND root_id=?1 ORDER BY id DESC LIMIT 1", iso("at")),
            [root_id],
            |r| r.get(0),
        ).ok();
        let fmt_now = chrono::DateTime::from_timestamp(now(), 0)
            .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string());
        let mut ins = tx.prepare("INSERT INTO lib.info(key, value) VALUES (?1, ?2)")?;
        for (k, v) in [
            ("format", Some("drive-organizer-library".to_string())),
            ("version", Some("3".into())),
            ("generated_at", fmt_now),
            ("generator", Some(format!("Drive Organizer {}", env!("CARGO_PKG_VERSION")))),
            ("files", Some(files.to_string())),
            ("people", Some(people.to_string())),
            ("places", Some(places.to_string())),
            ("events", Some(events.to_string())),
            ("last_scan_at", last_scan),
            ("notes", Some("Dates are local camera time without time zone; date_precision says how well a date is known. path is relative to this file's folder. original_* describe the file before compression (the copy kept on Google Drive). See the photos and people_in_photos views. library.sqlite.sha256 holds this file's checksum.".into())),
        ] {
            ins.execute(params![k, v])?;
        }
        drop(ins);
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
        let replaced = "f.orig_size IS NOT NULL AND f.orig_size <> f.size";
        let n = tx.execute(
            &format!(
                "INSERT INTO lib.files(id, path, kind, size, sha256, blake3, original_path, original_name, original_size, original_sha256, original_blake3,
                                       compression, taken_at, date_precision, date_text, date_source, origin, origin_source,
                                       lat, lon, altitude, location_source, camera, make, model, lens, software,
                                       iso, exposure_s, f_number, focal_mm, width, height, duration, video_codec, fps, audio_codec,
                                       notes, added_at, reviewed_at, edited_at)
                 SELECT f.id, f.rel_path, f.kind, f.size, f.sha256, f.hash, f.orig_path,
                        CASE WHEN f.orig_name <> f.file_name THEN f.orig_name END,
                        CASE WHEN {replaced} THEN f.orig_size END,
                        CASE WHEN {replaced} THEN f.orig_sha256 END,
                        CASE WHEN {replaced} THEN f.orig_hash END,
                        CASE WHEN {replaced} THEN f.compress_params END,
                        {}, COALESCE(f.date_prec, CASE WHEN f.taken_src IN ('mtime','scan') THEN 'unknown' WHEN f.taken_at IS NOT NULL THEN 'exact' END),
                        CASE f.date_prec
                          WHEN 'decade' THEN (CAST(strftime('%Y', f.taken_at, 'unixepoch') AS INTEGER) / 10 * 10) || 's'
                          WHEN 'year'   THEN strftime('%Y', f.taken_at, 'unixepoch')
                          WHEN 'month'  THEN strftime('%Y-%m', f.taken_at, 'unixepoch')
                          WHEN 'day'    THEN strftime('%Y-%m-%d', f.taken_at, 'unixepoch')
                          ELSE strftime('%Y-%m-%d %H:%M', f.taken_at, 'unixepoch') END,
                        f.taken_src, f.origin, CASE WHEN f.origin IS NULL THEN NULL WHEN f.origin_src='manual' THEN 'manual' ELSE 'detected' END,
                        f.lat, f.lon, f.alt,
                        CASE WHEN f.lat IS NULL THEN NULL WHEN f.gps_src='manual' THEN 'manual' ELSE 'camera' END,
                        f.camera, f.make, f.model, f.lens, f.software, f.iso, f.exposure, f.fnumber, f.focal,
                        f.width, f.height, f.duration, f.vcodec, f.fps, f.acodec, f.notes,
                        (SELECT {} FROM history h WHERE h.id=f.first_scan), {}, {}
                 FROM files f WHERE {media}",
                iso("f.taken_at"),
                iso("h.at"),
                iso("f.reviewed_at"),
                iso("f.edited_at")
            ),
            [root_id],
        )?;
        tx.execute(
            &format!("INSERT INTO lib.file_labels(file_id, label_id) SELECT fl.file_id, fl.label_id FROM file_labels fl JOIN files f ON f.id=fl.file_id WHERE {media}"),
            [root_id],
        )?;
        tx.execute(
            &format!("INSERT INTO lib.history(id, at, action, details) SELECT id, {}, action, details FROM history WHERE (root_id=?1 OR root_id IS NULL) AND action<>'scan-start'", iso("at")),
            [root_id],
        )?;
        tx.commit()?;
        Ok(n)
    }
}

/// Keep one copy per day of library.sqlite in `.organizer-backups/`, the last
/// `KEEP_SNAPSHOTS` days.
fn snapshot(root: &Path, file: &Path) -> Result<()> {
    let dir = root.join(BACKUPS_DIR);
    std::fs::create_dir_all(&dir)?;
    let day = chrono::DateTime::from_timestamp(now(), 0)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    std::fs::copy(file, dir.join(format!("library-{day}.sqlite")))?;
    let mut snaps: Vec<_> = std::fs::read_dir(&dir)?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with("library-") && n.ends_with(".sqlite"))
        .collect();
    snaps.sort();
    while snaps.len() > KEEP_SNAPSHOTS {
        let _ = std::fs::remove_file(dir.join(snaps.remove(0)));
    }
    Ok(())
}
