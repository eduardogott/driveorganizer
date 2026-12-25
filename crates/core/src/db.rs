use crate::fold::fold;
use crate::model::*;
use anyhow::{Context, Result};
use rusqlite::functions::FunctionFlags;
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::path::{Path, PathBuf};

const SCHEMA_VERSION: i64 = 6;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS roots (
    id        INTEGER PRIMARY KEY,
    path      TEXT NOT NULL UNIQUE,
    added_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS files (
    id          INTEGER PRIMARY KEY,
    root_id     INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
    rel_path    TEXT NOT NULL,
    dir         TEXT NOT NULL,
    file_name   TEXT NOT NULL,
    ext         TEXT NOT NULL,
    kind        TEXT NOT NULL,
    size        INTEGER NOT NULL,
    mtime       INTEGER NOT NULL,
    hash        TEXT,
    phash       INTEGER,
    width       INTEGER,
    height      INTEGER,
    duration    REAL,
    taken_at    INTEGER,
    taken_src   TEXT,
    lat         REAL,
    lon         REAL,
    camera      TEXT,
    orientation INTEGER,
    status      TEXT NOT NULL DEFAULT 'active',
    notes       TEXT,
    thumb       TEXT,
    orig_hash   TEXT,
    orig_size   INTEGER,
    compressed_at INTEGER,
    gps_src     TEXT,        -- 'manual' once the location was set (or removed) by hand
    sha256      TEXT,
    orig_sha256 TEXT,        -- SHA-256 before compression (= the copy on Google Drive)
    origin      TEXT,        -- camera | phone | whatsapp | scanner | screenshot | edited | download | unknown
    origin_src  TEXT,        -- NULL = detected, 'manual' = set by hand
    date_prec   TEXT,        -- NULL = as recorded; day | month | year | decade (set by hand)
    make        TEXT,
    model       TEXT,
    lens        TEXT,
    software    TEXT,
    iso         INTEGER,
    exposure    REAL,        -- seconds
    fnumber     REAL,
    focal       REAL,        -- mm
    alt         REAL,        -- GPS altitude, m
    vcodec      TEXT,
    fps         REAL,
    acodec      TEXT,
    orig_name   TEXT,        -- file name before compression renamed it
    orig_path   TEXT,        -- path before the first re-file (= where it is on Google Drive)
    compress_params TEXT,    -- how it was compressed, e.g. "JPEG quality 82, max 3840 px, …"
    first_scan  INTEGER,     -- history.id of the scan that first saw it
    reviewed_at INTEGER,     -- marked done in Review
    edited_at   INTEGER,     -- last change made by hand
    error       TEXT,
    scanned_at  INTEGER NOT NULL,
    seen_scan   INTEGER NOT NULL DEFAULT 0,
    UNIQUE(root_id, rel_path)
);
CREATE INDEX IF NOT EXISTS files_hash   ON files(hash);
CREATE INDEX IF NOT EXISTS files_taken  ON files(taken_at);
CREATE INDEX IF NOT EXISTS files_kind   ON files(kind, status);
CREATE INDEX IF NOT EXISTS files_dir    ON files(root_id, dir);
CREATE INDEX IF NOT EXISTS files_status ON files(status);

CREATE TABLE IF NOT EXISTS labels (
    id         INTEGER PRIMARY KEY,
    kind       TEXT NOT NULL,
    name       TEXT NOT NULL,
    name_fold  TEXT NOT NULL,
    parent_id  INTEGER REFERENCES labels(id) ON DELETE SET NULL,
    lat        REAL,
    lon        REAL,
    start_at   INTEGER,
    end_at     INTEGER,
    notes      TEXT,
    birth_date TEXT,
    created_at INTEGER NOT NULL,
    UNIQUE(kind, name_fold)
);

CREATE TABLE IF NOT EXISTS file_labels (
    file_id  INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    label_id INTEGER NOT NULL REFERENCES labels(id) ON DELETE CASCADE,
    source   TEXT NOT NULL DEFAULT 'manual',
    PRIMARY KEY (file_id, label_id)
);
CREATE INDEX IF NOT EXISTS file_labels_label ON file_labels(label_id);

-- What was done, when: scans, compressions, trash… (provenance)
CREATE TABLE IF NOT EXISTS history (
    id       INTEGER PRIMARY KEY,
    at       INTEGER NOT NULL,
    action   TEXT NOT NULL,
    root_id  INTEGER,
    details  TEXT
);

-- Every file moved by a re-file, so the last one can be undone.
CREATE TABLE IF NOT EXISTS refile_moves (
    history_id INTEGER NOT NULL,
    file_id    INTEGER,          -- NULL for Google Takeout .json files moved along
    root_id    INTEGER NOT NULL,
    from_path  TEXT NOT NULL,
    to_path    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS refile_moves_hist ON refile_moves(history_id);

CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#;

/// The catalog: one SQLite database plus a thumbnail cache directory.
pub struct Catalog {
    pub conn: Connection,
    pub db_path: PathBuf,
    pub thumbs_dir: PathBuf,
}

/// Parse a birth date written as "1950", "1950-03" or "1950-03-21".
/// Returns (year, month, day); unknown month/day are taken as mid-year / mid-month.
pub fn parse_birth(s: &str) -> Option<(i32, u32, u32)> {
    let parts: Vec<&str> = s.trim().split(['-', '/', '.']).collect();
    let y: i32 = parts.first()?.parse().ok()?;
    if !(1800..=2200).contains(&y) {
        return None;
    }
    let (m, d) = match parts.len() {
        1 => (7, 1),
        2 => (parts[1].parse().ok()?, 15),
        3 => (parts[1].parse().ok()?, parts[2].parse().ok()?),
        _ => return None,
    };
    chrono::NaiveDate::from_ymd_opt(y, m, d)?;
    Some((y, m, d))
}

/// Canonical form of a birth date: "1950", "1950-03" or "1950-03-21".
pub fn normalize_birth(s: &str) -> Option<String> {
    let (y, m, d) = parse_birth(s)?;
    Some(match s.trim().split(['-', '/', '.']).count() {
        1 => format!("{y:04}"),
        2 => format!("{y:04}-{m:02}"),
        _ => format!("{y:04}-{m:02}-{d:02}"),
    })
}

/// Age in whole years on the (naive local) date `taken`. Negative when the
/// photo is dated before the birth — usually a wrong date.
pub fn age_at(birth: &str, taken: i64) -> Option<i64> {
    use chrono::Datelike;
    let (by, bm, bd) = parse_birth(birth)?;
    let t = chrono::DateTime::from_timestamp(taken, 0)?
        .naive_utc()
        .date();
    let mut age = t.year() as i64 - by as i64;
    if (t.month(), t.day()) < (bm, bd) {
        age -= 1;
    }
    Some(age)
}

/// A date that may be only partly known. Returns (naive unix seconds at the
/// middle of the period, precision): "1985" → 1 July 1985, year; "1985-06" →
/// 15 June, month; "1985-06-12" → noon, day; "1985-06-12 14:30" → exact (None);
/// "1980s" → 1 Jan 1985, decade.
pub fn parse_partial_date(s: &str) -> Option<(i64, Option<&'static str>)> {
    let s = s
        .trim()
        .trim_start_matches(['~', 'c'])
        .trim_start_matches('.')
        .trim();
    let at = |y: i32, m: u32, d: u32, h: u32, mi: u32| -> Option<i64> {
        Some(
            chrono::NaiveDate::from_ymd_opt(y, m, d)?
                .and_hms_opt(h, mi, 0)?
                .and_utc()
                .timestamp(),
        )
    };
    let ok_year = |y: i32| (1826..=2100).contains(&y);
    if let Some(dec) = s.strip_suffix("s").or_else(|| s.strip_suffix("'s")) {
        let y: i32 = dec.parse().ok()?;
        if y % 10 != 0 || !ok_year(y) {
            return None;
        }
        return Some((at(y + 5, 1, 1, 12, 0)?, Some("decade")));
    }
    let (date, time) = match s.split_once([' ', 'T']) {
        Some((d, t)) => (d, Some(t.trim())),
        None => (s, None),
    };
    let p: Vec<&str> = date.split(['-', '/', '.']).collect();
    let y: i32 = p.first()?.parse().ok()?;
    if !ok_year(y) {
        return None;
    }
    match (p.len(), time) {
        (1, None) => Some((at(y, 7, 1, 12, 0)?, Some("year"))),
        (2, None) => Some((at(y, p[1].parse().ok()?, 15, 12, 0)?, Some("month"))),
        (3, None) => Some((
            at(y, p[1].parse().ok()?, p[2].parse().ok()?, 12, 0)?,
            Some("day"),
        )),
        (3, Some(t)) => {
            let (h, mi) = t.split_once(':')?;
            Some((
                at(
                    y,
                    p[1].parse().ok()?,
                    p[2].parse().ok()?,
                    h.parse().ok()?,
                    mi.get(..2).unwrap_or(mi).parse().ok()?,
                )?,
                None,
            ))
        }
        _ => None,
    }
}

/// "2011-01-01 10:00", or "~1985-06", "~1985", "1980s" for partial dates.
/// `at` is UTC-encoded naive time, so it is formatted in UTC.
pub fn format_date(at: Option<i64>, prec: Option<&str>) -> String {
    let Some(d) = at.and_then(|t| chrono::DateTime::from_timestamp(t, 0)) else {
        return "no date".into();
    };
    use chrono::Datelike;
    match prec {
        Some("decade") => format!("{}s", d.year() / 10 * 10),
        Some("year") => format!("~{}", d.format("%Y")),
        Some("month") => format!("~{}", d.format("%Y-%m")),
        Some("day") => d.format("%Y-%m-%d").to_string(),
        _ => d.format("%Y-%m-%d %H:%M").to_string(),
    }
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Catalog {
    /// Open (or create) a catalog in `data_dir` (catalog.sqlite + thumbs/).
    pub fn open_dir(data_dir: &Path) -> Result<Catalog> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("creating {}", data_dir.display()))?;
        Self::open(&data_dir.join("catalog.sqlite"), &data_dir.join("thumbs"))
    }

    pub fn open(db_path: &Path, thumbs_dir: &Path) -> Result<Catalog> {
        std::fs::create_dir_all(thumbs_dir)?;
        let conn =
            Connection::open(db_path).with_context(|| format!("opening {}", db_path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(30))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY;",
        )?;
        conn.create_scalar_function(
            "fold",
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| {
                let s: Option<String> = ctx.get(0)?;
                Ok(s.map(|s| fold(&s)))
            },
        )?;
        // age_at(birth_date, taken_at) → whole years, e.g. for `age:5`
        conn.create_scalar_function(
            "age_at",
            2,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| {
                let b: Option<String> = ctx.get(0)?;
                let t: Option<i64> = ctx.get(1)?;
                Ok(match (b, t) {
                    (Some(b), Some(t)) => age_at(&b, t),
                    _ => None,
                })
            },
        )?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version == 0 {
            conn.execute_batch(SCHEMA)?;
        } else {
            if version < 2 {
                // v2: in-place compression replaced the separate export
                conn.execute_batch(
                    "ALTER TABLE files ADD COLUMN orig_hash TEXT;
                     ALTER TABLE files ADD COLUMN orig_size INTEGER;
                     ALTER TABLE files ADD COLUMN compressed_at INTEGER;",
                )?;
            }
            if version < 3 {
                // v3: people's birth dates (for age search)
                conn.execute_batch("ALTER TABLE labels ADD COLUMN birth_date TEXT;")?;
            }
            if version < 4 {
                // v4: locations set by hand on the map
                conn.execute_batch("ALTER TABLE files ADD COLUMN gps_src TEXT;")?;
            }
            if version < 6 && version >= 5 {
                conn.execute_batch(
                    "ALTER TABLE files ADD COLUMN orig_path TEXT;
                     CREATE TABLE IF NOT EXISTS refile_moves (history_id INTEGER NOT NULL, file_id INTEGER, root_id INTEGER NOT NULL, from_path TEXT NOT NULL, to_path TEXT NOT NULL);
                     CREATE INDEX IF NOT EXISTS refile_moves_hist ON refile_moves(history_id);",
                )?;
            }
            if version < 5 {
                // v5: tags, ratings and favourites removed (the archive keeps
                // facts only); automatic facts, provenance and review state added.
                conn.execute_batch(
                    "DELETE FROM labels WHERE kind='tag';
                     ALTER TABLE files DROP COLUMN rating;
                     ALTER TABLE files DROP COLUMN favorite;
                     ALTER TABLE files ADD COLUMN sha256 TEXT;
                     ALTER TABLE files ADD COLUMN orig_sha256 TEXT;
                     ALTER TABLE files ADD COLUMN orig_path TEXT;
                     CREATE TABLE IF NOT EXISTS refile_moves (history_id INTEGER NOT NULL, file_id INTEGER, root_id INTEGER NOT NULL, from_path TEXT NOT NULL, to_path TEXT NOT NULL);
                     CREATE INDEX IF NOT EXISTS refile_moves_hist ON refile_moves(history_id);
                     ALTER TABLE files ADD COLUMN origin TEXT;
                     ALTER TABLE files ADD COLUMN origin_src TEXT;
                     ALTER TABLE files ADD COLUMN date_prec TEXT;
                     ALTER TABLE files ADD COLUMN make TEXT;
                     ALTER TABLE files ADD COLUMN model TEXT;
                     ALTER TABLE files ADD COLUMN lens TEXT;
                     ALTER TABLE files ADD COLUMN software TEXT;
                     ALTER TABLE files ADD COLUMN iso INTEGER;
                     ALTER TABLE files ADD COLUMN exposure REAL;
                     ALTER TABLE files ADD COLUMN fnumber REAL;
                     ALTER TABLE files ADD COLUMN focal REAL;
                     ALTER TABLE files ADD COLUMN alt REAL;
                     ALTER TABLE files ADD COLUMN vcodec TEXT;
                     ALTER TABLE files ADD COLUMN fps REAL;
                     ALTER TABLE files ADD COLUMN acodec TEXT;
                     ALTER TABLE files ADD COLUMN orig_name TEXT;
                     ALTER TABLE files ADD COLUMN compress_params TEXT;
                     ALTER TABLE files ADD COLUMN first_scan INTEGER;
                     ALTER TABLE files ADD COLUMN reviewed_at INTEGER;
                     ALTER TABLE files ADD COLUMN edited_at INTEGER;
                     CREATE TABLE IF NOT EXISTS history (id INTEGER PRIMARY KEY, at INTEGER NOT NULL, action TEXT NOT NULL, root_id INTEGER, details TEXT);",
                )?;
            }
        }
        if version < SCHEMA_VERSION {
            conn.execute_batch(&format!("PRAGMA user_version={SCHEMA_VERSION}"))?;
        }
        Ok(Catalog {
            conn,
            db_path: db_path.to_path_buf(),
            thumbs_dir: thumbs_dir.to_path_buf(),
        })
    }

    /// A second connection to the same catalog (for worker threads).
    pub fn reopen(&self) -> Result<Catalog> {
        Catalog::open(&self.db_path, &self.thumbs_dir)
    }

    // ---------- roots ----------

    pub fn add_root(&self, path: &Path) -> Result<i64> {
        let canon = dunce::canonicalize(path)
            .with_context(|| format!("folder not found: {}", path.display()))?;
        anyhow::ensure!(canon.is_dir(), "{} is not a folder", canon.display());
        let p = canon.to_string_lossy().to_string();
        self.conn.execute(
            "INSERT OR IGNORE INTO roots(path, added_at) VALUES (?1, ?2)",
            params![p, now()],
        )?;
        Ok(self
            .conn
            .query_row("SELECT id FROM roots WHERE path=?1", [p], |r| r.get(0))?)
    }

    pub fn remove_root(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM roots WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn roots(&self) -> Result<Vec<Root>> {
        let mut st = self.conn.prepare(
            "SELECT r.id, r.path, r.added_at, COUNT(f.id), COALESCE(SUM(f.size),0)
             FROM roots r LEFT JOIN files f ON f.root_id=r.id AND f.status='active'
             GROUP BY r.id ORDER BY r.id",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Root {
                id: r.get(0)?,
                path: r.get(1)?,
                added_at: r.get(2)?,
                file_count: r.get(3)?,
                total_size: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn root_path(&self, id: i64) -> Result<PathBuf> {
        let p: String = self
            .conn
            .query_row("SELECT path FROM roots WHERE id=?1", [id], |r| r.get(0))?;
        Ok(PathBuf::from(p))
    }

    // ---------- settings ----------

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    // ---------- files ----------

    pub const SUMMARY_COLS: &'static str = "f.id, f.root_id, f.rel_path, r.path, f.file_name, f.kind, f.size, f.width, f.height, f.duration, f.taken_at, f.thumb, f.status, f.date_prec";

    pub fn summary_from_row(&self, r: &Row) -> rusqlite::Result<FileSummary> {
        let root: String = r.get(3)?;
        let rel: String = r.get(2)?;
        let thumb: Option<String> = r.get(11)?;
        Ok(FileSummary {
            id: r.get(0)?,
            root_id: r.get(1)?,
            abs_path: Path::new(&root).join(&rel).to_string_lossy().to_string(),
            rel_path: rel,
            file_name: r.get(4)?,
            kind: r.get(5)?,
            size: r.get(6)?,
            width: r.get(7)?,
            height: r.get(8)?,
            duration: r.get(9)?,
            taken_at: r.get(10)?,
            thumb: thumb.map(|t| self.thumbs_dir.join(t).to_string_lossy().to_string()),
            status: r.get(12)?,
            date_prec: r.get(13)?,
        })
    }

    pub fn summaries_where(
        &self,
        where_sql: &str,
        params: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<FileSummary>> {
        let sql = format!(
            "SELECT {} FROM files f JOIN roots r ON r.id=f.root_id WHERE {}",
            Self::SUMMARY_COLS,
            where_sql
        );
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(params, |r| self.summary_from_row(r))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn file(&self, id: i64) -> Result<FileDetail> {
        let sql = format!(
            "SELECT {}, f.ext, f.mtime, f.hash, f.phash, f.taken_src, f.lat, f.lon, f.camera, f.orientation, f.notes, f.orig_size, f.compressed_at, f.error, f.gps_src, f.sha256, f.origin, f.origin_src, f.make, f.model, f.lens, f.software, f.iso, f.exposure, f.fnumber, f.focal, f.alt, f.vcodec, f.fps, f.acodec, f.orig_name, f.compress_params, (SELECT at FROM history WHERE id=f.first_scan), f.reviewed_at, f.edited_at, f.orig_sha256, f.orig_path
             FROM files f JOIN roots r ON r.id=f.root_id WHERE f.id=?1",
            Self::SUMMARY_COLS
        );
        let mut d = self.conn.query_row(&sql, [id], |r| {
            Ok(FileDetail {
                summary: self.summary_from_row(r)?,
                ext: r.get(14)?,
                mtime: r.get(15)?,
                hash: r.get(16)?,
                phash: r.get(17)?,
                taken_src: r.get(18)?,
                lat: r.get(19)?,
                lon: r.get(20)?,
                camera: r.get(21)?,
                orientation: r.get(22)?,
                notes: r.get(23)?,
                orig_size: r.get(24)?,
                compressed_at: r.get(25)?,
                error: r.get(26)?,
                gps_src: r.get(27)?,
                sha256: r.get(28)?,
                origin: r.get(29)?,
                origin_src: r.get(30)?,
                make: r.get(31)?,
                model: r.get(32)?,
                lens: r.get(33)?,
                software: r.get(34)?,
                iso: r.get(35)?,
                exposure: r.get(36)?,
                fnumber: r.get(37)?,
                focal: r.get(38)?,
                alt: r.get(39)?,
                vcodec: r.get(40)?,
                fps: r.get(41)?,
                acodec: r.get(42)?,
                orig_name: r.get(43)?,
                compress_params: r.get(44)?,
                first_seen: r.get(45)?,
                reviewed_at: r.get(46)?,
                edited_at: r.get(47)?,
                orig_sha256: r.get(48)?,
                orig_path: r.get(49)?,
                labels: vec![],
                duplicates: vec![],
            })
        })?;
        d.labels = self.labels_of_file(id)?;
        if let Some(h) = &d.hash {
            d.duplicates = self.summaries_where("f.hash=?1 AND f.id<>?2", &[h, &id])?;
        }
        Ok(d)
    }

    /// Record that files were changed by hand (and when).
    pub fn touch(&self, ids: &[i64]) -> Result<()> {
        let t = now();
        let mut st = self
            .conn
            .prepare_cached("UPDATE files SET edited_at=?1 WHERE id=?2")?;
        for id in ids {
            st.execute(params![t, id])?;
        }
        Ok(())
    }

    /// Most recent history entries first.
    pub fn history(&self, limit: i64) -> Result<Vec<HistoryEntry>> {
        let mut st = self.conn.prepare(
            "SELECT h.id, h.at, h.action, r.path, h.details FROM history h LEFT JOIN roots r ON r.id=h.root_id
             WHERE h.action<>'scan-start' ORDER BY h.id DESC LIMIT ?1",
        )?;
        let rows = st.query_map([limit], |r| {
            Ok(HistoryEntry {
                id: r.get(0)?,
                at: r.get(1)?,
                action: r.get(2)?,
                root: r.get(3)?,
                details: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Append to the history (provenance) log. Returns the entry id.
    pub fn log(
        &self,
        action: &str,
        root_id: Option<i64>,
        details: &impl serde::Serialize,
    ) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO history(at, action, root_id, details) VALUES (?1, ?2, ?3, ?4)",
            params![now(), action, root_id, serde_json::to_string(details)?],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn update_file(&self, id: i64, u: &FileUpdate) -> Result<()> {
        if let Some(n) = &u.notes {
            let n = if n.trim().is_empty() {
                None
            } else {
                Some(n.trim())
            };
            self.conn
                .execute("UPDATE files SET notes=?1 WHERE id=?2", params![n, id])?;
        }
        if let Some(t) = u.taken_at {
            self.conn.execute(
                "UPDATE files SET taken_at=?1, taken_src='manual', date_prec=NULL WHERE id=?2",
                params![t, id],
            )?;
        }
        if let Some(text) = &u.date {
            let Some((t, prec)) = parse_partial_date(text) else {
                anyhow::bail!("date \"{text}\" not understood — use 1985, 1985-06, 1985-06-12, 1985-06-12 14:30 or 1980s");
            };
            self.conn.execute(
                "UPDATE files SET taken_at=?1, taken_src='manual', date_prec=?2 WHERE id=?3",
                params![t, prec, id],
            )?;
        }
        if let Some(o) = &u.origin {
            if !ORIGINS.contains(&o.as_str()) {
                anyhow::bail!("unknown origin \"{o}\"");
            }
            self.conn.execute(
                "UPDATE files SET origin=?1, origin_src='manual' WHERE id=?2",
                params![o, id],
            )?;
        }
        if let Some(r) = u.reviewed {
            self.conn.execute(
                "UPDATE files SET reviewed_at=CASE WHEN ?1 THEN COALESCE(reviewed_at, ?2) END WHERE id=?3",
                params![r, now(), id],
            )?;
        }
        if u.notes.is_some() || u.taken_at.is_some() || u.date.is_some() || u.origin.is_some() {
            self.touch(&[id])?;
        }
        Ok(())
    }

    /// Move capture dates by a fixed amount — for cameras whose clock was
    /// wrong (never set, wrong year, not switched to summer time…).
    pub fn shift_dates(&self, ids: &[i64], seconds: i64) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        let mut n = 0;
        {
            let mut st = tx.prepare("UPDATE files SET taken_at=taken_at+?1, taken_src='manual' WHERE id=?2 AND taken_at IS NOT NULL")?;
            for id in ids {
                n += st.execute(params![seconds, id])?;
            }
        }
        tx.commit()?;
        self.touch(ids)?;
        Ok(n)
    }

    pub fn stats(&self) -> Result<Stats> {
        let c = &self.conn;
        let (total_files, total_size): (i64, i64) = c.query_row(
            "SELECT COUNT(*), COALESCE(SUM(size),0) FROM files WHERE status='active'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let (trashed_files, trashed_size): (i64, i64) = c.query_row(
            "SELECT COUNT(*), COALESCE(SUM(size),0) FROM files WHERE status='trashed'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut st = c.prepare("SELECT kind, COUNT(*), SUM(size) FROM files WHERE status='active' GROUP BY kind ORDER BY SUM(size) DESC")?;
        let by_kind = st
            .query_map([], |r| {
                Ok(KindStat {
                    kind: r.get(0)?,
                    count: r.get(1)?,
                    size: r.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let one = |sql: &str| -> Result<i64> { Ok(c.query_row(sql, [], |r| r.get(0))?) };
        let media = "status='active' AND kind IN ('image','raw','video')";
        let mut st = c.prepare("SELECT kind, COUNT(*) FROM labels GROUP BY kind")?;
        let labels = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Stats {
            total_files,
            total_size,
            by_kind,
            trashed_files,
            trashed_size,
            with_date: one(&format!("SELECT COUNT(*) FROM files WHERE {media} AND taken_at IS NOT NULL"))?,
            with_gps: one(&format!("SELECT COUNT(*) FROM files WHERE {media} AND lat IS NOT NULL"))?,
            labelled: one(&format!("SELECT COUNT(*) FROM files WHERE {media} AND id IN (SELECT file_id FROM file_labels)"))?,
            media_files: one(&format!("SELECT COUNT(*) FROM files WHERE {media}"))?,
            compressed: one(&format!("SELECT COUNT(*) FROM files WHERE {media} AND compressed_at IS NOT NULL"))?,
            saved_bytes: one(&format!("SELECT COALESCE(SUM(orig_size - size),0) FROM files WHERE {media} AND compressed_at IS NOT NULL"))?,
            labels,
        })
    }

    /// Folders (relative to their root) with file counts — great for bulk labelling,
    /// since old backups are often already grouped as "Natal 2008", "Viagem Bahia", ...
    pub fn folders(
        &self,
        root_id: Option<i64>,
        filter: &str,
        limit: i64,
    ) -> Result<Vec<FolderInfo>> {
        let like = format!("%{}%", fold(filter));
        let mut st = self.conn.prepare(
            "SELECT f.root_id, f.dir, COUNT(*), SUM(f.size),
                    SUM(CASE WHEN f.kind IN ('image','raw','video') THEN 1 ELSE 0 END),
                    MIN(f.taken_at), MAX(f.taken_at),
                    SUM(CASE WHEN f.id IN (SELECT file_id FROM file_labels) THEN 1 ELSE 0 END),
                    (SELECT g.thumb FROM files g WHERE g.root_id=f.root_id AND g.dir=f.dir AND g.thumb IS NOT NULL AND g.status='active' LIMIT 1)
             FROM files f WHERE f.status='active' AND (?1 IS NULL OR f.root_id=?1) AND fold(f.dir) LIKE ?2
             GROUP BY f.root_id, f.dir ORDER BY f.dir LIMIT ?3",
        )?;
        let rows = st.query_map(params![root_id, like, limit], |r| {
            let thumb: Option<String> = r.get(8)?;
            Ok(FolderInfo {
                root_id: r.get(0)?,
                dir: r.get(1)?,
                files: r.get(2)?,
                size: r.get(3)?,
                media: r.get(4)?,
                first_taken: r.get(5)?,
                last_taken: r.get(6)?,
                labelled: r.get(7)?,
                cover: thumb.map(|t| self.thumbs_dir.join(t).to_string_lossy().to_string()),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct FolderInfo {
    pub root_id: i64,
    pub dir: String,
    pub files: i64,
    pub size: i64,
    pub media: i64,
    pub first_taken: Option<i64>,
    pub last_taken: Option<i64>,
    pub labelled: i64,
    pub cover: Option<String>,
}

#[cfg(test)]
mod date_tests {
    use super::*;
    #[test]
    fn partial_dates() {
        let p = |s: &str| parse_partial_date(s).map(|(t, prec)| format_date(Some(t), prec));
        assert_eq!(p("1985").as_deref(), Some("~1985"));
        assert_eq!(p("1985-06").as_deref(), Some("~1985-06"));
        assert_eq!(p("1985/6/3").as_deref(), Some("1985-06-03"));
        assert_eq!(p("1985-06-12 14:30").as_deref(), Some("1985-06-12 14:30"));
        assert_eq!(p("1980s").as_deref(), Some("1980s"));
        assert_eq!(p("~1985").as_deref(), Some("~1985"));
        for bad in ["1985s", "85", "1985-13", "1985-02-30", "", "soon", "2200"] {
            assert!(parse_partial_date(bad).is_none(), "{bad}");
        }
        // the middle of the period, so age searches are right on average
        let (t, _) = parse_partial_date("1985").unwrap();
        assert_eq!(format_date(Some(t), None), "1985-07-01 12:00");
    }
}
