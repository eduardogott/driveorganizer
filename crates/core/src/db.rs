use crate::fold::fold;
use crate::model::*;
use anyhow::{Context, Result};
use rusqlite::functions::FunctionFlags;
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::path::{Path, PathBuf};

const SCHEMA_VERSION: i64 = 4;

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
    rating      INTEGER NOT NULL DEFAULT 0,
    favorite    INTEGER NOT NULL DEFAULT 0,
    notes       TEXT,
    thumb       TEXT,
    orig_hash   TEXT,
    orig_size   INTEGER,
    compressed_at INTEGER,
    gps_src     TEXT,        -- 'manual' once the location was set (or removed) by hand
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

    pub const SUMMARY_COLS: &'static str = "f.id, f.root_id, f.rel_path, r.path, f.file_name, f.kind, f.size, f.width, f.height, f.duration, f.taken_at, f.thumb, f.status, f.rating, f.favorite";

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
            rating: r.get(13)?,
            favorite: r.get::<_, i64>(14)? != 0,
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
            "SELECT {}, f.ext, f.mtime, f.hash, f.phash, f.taken_src, f.lat, f.lon, f.camera, f.orientation, f.notes, f.orig_size, f.compressed_at, f.error, f.gps_src
             FROM files f JOIN roots r ON r.id=f.root_id WHERE f.id=?1",
            Self::SUMMARY_COLS
        );
        let mut d = self.conn.query_row(&sql, [id], |r| {
            Ok(FileDetail {
                summary: self.summary_from_row(r)?,
                ext: r.get(15)?,
                mtime: r.get(16)?,
                hash: r.get(17)?,
                phash: r.get(18)?,
                taken_src: r.get(19)?,
                lat: r.get(20)?,
                lon: r.get(21)?,
                camera: r.get(22)?,
                orientation: r.get(23)?,
                notes: r.get(24)?,
                orig_size: r.get(25)?,
                compressed_at: r.get(26)?,
                error: r.get(27)?,
                gps_src: r.get(28)?,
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

    pub fn update_file(&self, id: i64, u: &FileUpdate) -> Result<()> {
        if let Some(r) = u.rating {
            self.conn.execute(
                "UPDATE files SET rating=?1 WHERE id=?2",
                params![r.clamp(0, 5), id],
            )?;
        }
        if let Some(f) = u.favorite {
            self.conn.execute(
                "UPDATE files SET favorite=?1 WHERE id=?2",
                params![f as i64, id],
            )?;
        }
        if let Some(n) = &u.notes {
            let n = if n.trim().is_empty() {
                None
            } else {
                Some(n.as_str())
            };
            self.conn
                .execute("UPDATE files SET notes=?1 WHERE id=?2", params![n, id])?;
        }
        if let Some(t) = u.taken_at {
            self.conn.execute(
                "UPDATE files SET taken_at=?1, taken_src='manual' WHERE id=?2",
                params![t, id],
            )?;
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
