//! Finding junk and duplicates, and a reversible trash.
//!
//! Nothing is ever deleted directly: "trash" moves the file to
//! `<root>/.organizer-trash/<same path>` and marks it in the catalog. Restore
//! moves it back. "Empty trash" deletes for real but keeps the catalog row
//! (status `deleted`) as a record of what was removed.

use crate::db::Catalog;
use crate::model::FileSummary;
use crate::phash;
use crate::scan::TRASH_DIR;
use anyhow::{bail, Result};
use rusqlite::params;
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Serialize)]
pub struct CleanupCategory {
    pub key: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub count: i64,
    pub size: i64,
    /// Safe to trash in one click? (otherwise review individually)
    pub bulk_safe: bool,
}

#[derive(Debug, Serialize)]
pub struct DupGroup {
    pub files: Vec<FileSummary>,
    /// Suggested file to keep.
    pub keep_id: i64,
    pub wasted: i64,
    /// Similar photos only: copies that are probably worse than the one to keep
    /// (file id, why). Only a suggestion — they are pre-marked, never removed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub worse: Vec<(i64, String)>,
}

struct Cat {
    key: &'static str,
    title: &'static str,
    description: &'static str,
    where_sql: &'static str,
    bulk_safe: bool,
}

const EXTRA_COPY: &str =
    "f.id IN (SELECT id FROM (SELECT g.id, ROW_NUMBER() OVER (PARTITION BY g.hash ORDER BY
        (g.id IN (SELECT file_id FROM file_labels)) DESC,
        (g.taken_src IN ('exif','sidecar','video')) DESC, length(g.rel_path), g.id) AS rn
     FROM files g WHERE g.status='active' AND g.hash IS NOT NULL AND g.size>0) WHERE rn>1)";

const CATEGORIES: &[Cat] = &[
    Cat { key: "system", title: "System & junk files", description: "Thumbs.db, desktop.ini, .DS_Store, ._ AppleDouble files, temp files, shortcuts, executables.", where_sql: "f.kind='system'", bulk_safe: true },
    Cat { key: "empty", title: "Empty files", description: "Zero-byte files.", where_sql: "f.size=0", bulk_safe: true },
    Cat { key: "exact_dupes", title: "Exact duplicate copies", description: "Byte-for-byte identical extra copies. One copy of each is always kept (labelled/better-dated/shortest path wins).", where_sql: EXTRA_COPY, bulk_safe: true },
    Cat { key: "design", title: "Design & Photoshop work", description: "PSD, AI, EPS, CDR, SVG, fonts, brushes, patterns… old design projects.", where_sql: "f.kind='design'", bulk_safe: false },
    Cat { key: "tiny", title: "Tiny images", description: "Images smaller than 300 px — icons, web graphics, cached thumbnails.", where_sql: "f.kind='image' AND f.width IS NOT NULL AND MAX(f.width, f.height)<300", bulk_safe: false },
    Cat { key: "cache", title: "Cache / thumbnail folders", description: "Files inside folders called cache, thumbnails, .thumbnails, Temporary Internet Files…", where_sql: "(fold(f.rel_path) LIKE '%cache%/%' OR fold(f.rel_path) LIKE '%thumbnails/%' OR fold(f.rel_path) LIKE '%temporary internet files%' OR fold(f.rel_path) LIKE '%/.thumb%')", bulk_safe: false },
    Cat { key: "broken", title: "Unreadable media", description: "Images/videos that could not be decoded — often truncated or corrupt copies.", where_sql: "f.kind IN ('image','raw','video') AND f.error IS NOT NULL", bulk_safe: false },
    Cat { key: "archives", title: "Archives (zip, rar…)", description: "Compressed archives. They may contain photos: extract them into the folder and re-scan before trashing!", where_sql: "f.kind='archive'", bulk_safe: false },
    Cat { key: "documents", title: "Documents", description: "PDFs, Office files, text… not photos, but maybe worth keeping elsewhere.", where_sql: "f.kind='document'", bulk_safe: false },
    Cat { key: "audio", title: "Audio", description: "Music and recordings.", where_sql: "f.kind='audio'", bulk_safe: false },
    Cat { key: "other", title: "Unknown file types", description: "Anything not recognised.", where_sql: "f.kind='other'", bulk_safe: false },
];

fn category(key: &str) -> Result<&'static Cat> {
    match CATEGORIES.iter().find(|c| c.key == key) {
        Some(c) => Ok(c),
        None => bail!("unknown cleanup category {key}"),
    }
}

impl Catalog {
    pub fn cleanup_summary(&self) -> Result<Vec<CleanupCategory>> {
        let mut out = vec![];
        for c in CATEGORIES {
            let (count, size): (i64, i64) = self.conn.query_row(
                &format!("SELECT COUNT(*), COALESCE(SUM(f.size),0) FROM files f WHERE f.status='active' AND {}", c.where_sql),
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            out.push(CleanupCategory {
                key: c.key,
                title: c.title,
                description: c.description,
                count,
                size,
                bulk_safe: c.bulk_safe,
            });
        }
        Ok(out)
    }

    pub fn cleanup_list(&self, key: &str, offset: i64, limit: i64) -> Result<Vec<FileSummary>> {
        let c = category(key)?;
        self.summaries_where(
            &format!(
                "f.status='active' AND {} ORDER BY f.size DESC LIMIT {} OFFSET {}",
                c.where_sql,
                limit.clamp(1, 5000),
                offset.max(0)
            ),
            &[],
        )
    }

    pub fn cleanup_ids(&self, key: &str) -> Result<Vec<i64>> {
        let c = category(key)?;
        let mut st = self.conn.prepare(&format!(
            "SELECT f.id FROM files f WHERE f.status='active' AND {}",
            c.where_sql
        ))?;
        let ids = st
            .query_map([], |r| r.get(0))?
            .collect::<Result<Vec<i64>, _>>()?;
        Ok(ids)
    }

    /// Exact duplicates (same bytes) grouped, biggest waste first.
    pub fn exact_duplicate_groups(&self, offset: i64, limit: i64) -> Result<Vec<DupGroup>> {
        let mut st = self.conn.prepare(
            "SELECT hash, SUM(size)-MAX(size) w FROM files WHERE status='active' AND hash IS NOT NULL AND size>0
             GROUP BY hash HAVING COUNT(*)>1 ORDER BY w DESC LIMIT ?1 OFFSET ?2",
        )?;
        let hashes = st
            .query_map(params![limit, offset], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = vec![];
        for (h, wasted) in hashes {
            let files = self.summaries_where(
                "f.status='active' AND f.hash=?1 ORDER BY length(f.rel_path), f.id",
                &[&h],
            )?;
            let keep: Option<i64> = self.conn.query_row(
                &format!("SELECT f.id FROM files f WHERE f.hash=?1 AND f.status='active' AND NOT ({EXTRA_COPY}) LIMIT 1"),
                [&h],
                |r| r.get(0),
            ).ok();
            let keep_id = keep.unwrap_or(files[0].id);
            out.push(DupGroup {
                files,
                keep_id,
                wasted,
                worse: vec![],
            });
        }
        Ok(out)
    }

    /// Visually similar images (resized, re-saved, slightly edited, bursts).
    pub fn similar_groups(
        &self,
        max_distance: u32,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<DupGroup>> {
        let mut st = self.conn.prepare(
            "SELECT f.id, f.phash FROM files f WHERE f.status='active' AND f.phash IS NOT NULL
 ORDER BY f.id",
        )?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        // Skip near-flat images (all-black/white frames hash to ~0 and match everything).
        let rows: Vec<(i64, i64)> = rows
            .into_iter()
            .filter(|(_, h)| {
                let c = (*h as u64).count_ones();
                (6..=58).contains(&c)
            })
            .collect();
        let hashes: Vec<i64> = rows.iter().map(|r| r.1).collect();
        let mut groups = phash::group(&hashes, max_distance);
        // only groups that aren't purely exact duplicates
        let mut out = vec![];
        groups.sort_by_key(|g| std::cmp::Reverse(g.len()));
        for g in groups.into_iter() {
            let ids: Vec<i64> = g.iter().map(|i| rows[*i].0).collect();
            let list = ids
                .iter()
                .map(|i| i.to_string())
                .collect::<Vec<_>>()
                .join(",");
            let files = self.summaries_where(
                &format!(
                    "f.id IN ({list}) ORDER BY COALESCE(f.width*f.height,0) DESC, f.size DESC"
                ),
                &[],
            )?;
            let distinct: std::collections::HashSet<_> = self
                .conn
                .prepare(&format!("SELECT hash FROM files WHERE id IN ({list})"))?
                .query_map([], |r| r.get::<_, Option<String>>(0))?
                .filter_map(|x| x.ok())
                .collect();
            if distinct.len() < 2 {
                continue;
            }
            let (keep_id, worse) = self.judge_similar(&list)?;
            let wasted = files
                .iter()
                .filter(|f| f.id != keep_id)
                .map(|f| f.size)
                .sum();
            out.push(DupGroup {
                keep_id,
                files,
                wasted,
                worse,
            });
        }
        Ok(out.into_iter().skip(offset).take(limit).collect())
    }

    /// Pick the copy to keep among similar photos and say which others are
    /// probably worse. The best copy has the original camera data (not a
    /// WhatsApp/screenshot copy), then the most pixels, then labels.
    fn judge_similar(&self, list: &str) -> Result<(i64, Vec<(i64, String)>)> {
        struct C {
            id: i64,
            origin: String,
            camera: bool,
            px: i64,
            size: i64,
            labels: i64,
        }
        let mut st = self.conn.prepare(&format!(
            "SELECT f.id, COALESCE(f.origin,'unknown'), f.make IS NOT NULL OR f.model IS NOT NULL OR f.camera IS NOT NULL,
                    COALESCE(f.width*f.height,0), f.size, (SELECT COUNT(*) FROM file_labels WHERE file_id=f.id)
             FROM files f WHERE f.id IN ({list})"
        ))?;
        let mut c: Vec<C> = st
            .query_map([], |r| {
                Ok(C {
                    id: r.get(0)?,
                    origin: r.get(1)?,
                    camera: r.get(2)?,
                    px: r.get(3)?,
                    size: r.get(4)?,
                    labels: r.get(5)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        let copy_like = |o: &str| matches!(o, "whatsapp" | "screenshot" | "download");
        c.sort_by_key(|x| {
            (
                copy_like(&x.origin),
                !x.camera,
                std::cmp::Reverse(x.px),
                std::cmp::Reverse(x.labels),
                std::cmp::Reverse(x.size),
            )
        });
        let best = &c[0];
        let mut worse = vec![];
        for x in &c[1..] {
            let mut why = vec![];
            if copy_like(&x.origin) && !copy_like(&best.origin) {
                why.push(format!("{} copy", x.origin));
            }
            if !x.camera && best.camera {
                why.push("no camera data".to_string());
            }
            if x.px > 0 && best.px > 0 && x.px * 10 < best.px * 7 {
                why.push(format!("{}% of the pixels", x.px * 100 / best.px));
            }
            // a smaller copy without anything else wrong is only "worse" if also lower resolution
            if !why.is_empty() && (x.px < best.px || copy_like(&x.origin)) {
                worse.push((x.id, why.join(", ")));
            }
        }
        Ok((best.id, worse))
    }

    /// Move files into the root's trash folder (reversible).
    pub fn trash(&self, ids: &[i64]) -> Result<TrashReport> {
        let mut rep = TrashReport::default();
        for id in ids {
            let (root, rel, status, size): (String, String, String, i64) = self.conn.query_row(
                "SELECT r.path, f.rel_path, f.status, f.size FROM files f JOIN roots r ON r.id=f.root_id WHERE f.id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            if status != "active" {
                continue;
            }
            let src = Path::new(&root).join(&rel);
            let dst = Path::new(&root).join(TRASH_DIR).join(&rel);
            let res = (|| -> std::io::Result<()> {
                if let Some(p) = dst.parent() {
                    std::fs::create_dir_all(p)?;
                }
                if src.exists() {
                    std::fs::rename(&src, &dst)?;
                }
                Ok(())
            })();
            match res {
                Ok(()) => {
                    self.conn
                        .execute("UPDATE files SET status='trashed' WHERE id=?1", [id])?;
                    rep.moved += 1;
                    rep.bytes += size;
                }
                Err(e) => rep.errors.push(format!("{rel}: {e}")),
            }
        }
        if rep.moved > 0 {
            self.log("trash", None, &rep)?;
        }
        Ok(rep)
    }

    pub fn restore(&self, ids: &[i64]) -> Result<TrashReport> {
        let mut rep = TrashReport::default();
        for id in ids {
            let (root, rel, status, size): (String, String, String, i64) = self.conn.query_row(
                "SELECT r.path, f.rel_path, f.status, f.size FROM files f JOIN roots r ON r.id=f.root_id WHERE f.id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            if status != "trashed" {
                continue;
            }
            let src = Path::new(&root).join(TRASH_DIR).join(&rel);
            let dst = Path::new(&root).join(&rel);
            let res = (|| -> std::io::Result<()> {
                if let Some(p) = dst.parent() {
                    std::fs::create_dir_all(p)?;
                }
                if src.exists() {
                    std::fs::rename(&src, &dst)?;
                }
                Ok(())
            })();
            match res {
                Ok(()) => {
                    self.conn
                        .execute("UPDATE files SET status='active' WHERE id=?1", [id])?;
                    rep.moved += 1;
                    rep.bytes += size;
                }
                Err(e) => rep.errors.push(format!("{rel}: {e}")),
            }
        }
        if rep.moved > 0 {
            self.log("restore", None, &rep)?;
        }
        Ok(rep)
    }

    /// Permanently delete trashed files from disk. Rows stay as `deleted`.
    pub fn empty_trash(&self) -> Result<TrashReport> {
        let mut rep = TrashReport::default();
        let mut st = self.conn.prepare("SELECT f.id, r.path, f.rel_path, f.size FROM files f JOIN roots r ON r.id=f.root_id WHERE f.status='trashed'")?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for (id, root, rel, size) in rows {
            let p = Path::new(&root).join(TRASH_DIR).join(&rel);
            match std::fs::remove_file(&p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    rep.errors.push(format!("{rel}: {e}"));
                    continue;
                }
            }
            self.conn
                .execute("UPDATE files SET status='deleted' WHERE id=?1", [id])?;
            self.conn
                .execute("DELETE FROM file_labels WHERE file_id=?1", [id])?;
            rep.moved += 1;
            rep.bytes += size;
        }
        // tidy empty folders left in the trash
        for r in self.roots()? {
            let t = Path::new(&r.path).join(TRASH_DIR);
            if t.exists() {
                remove_empty_dirs(&t);
            }
        }
        if rep.moved > 0 {
            self.log("empty-trash", None, &rep)?;
        }
        Ok(rep)
    }
}

fn remove_empty_dirs(p: &Path) -> bool {
    let Ok(rd) = std::fs::read_dir(p) else {
        return false;
    };
    let mut empty = true;
    for e in rd.flatten() {
        let path = e.path();
        if path.is_dir() {
            if !remove_empty_dirs(&path) {
                empty = false;
            }
        } else {
            empty = false;
        }
    }
    if empty {
        let _ = std::fs::remove_dir(p);
    }
    empty
}

#[derive(Debug, Default, Serialize)]
pub struct TrashReport {
    pub moved: u64,
    pub bytes: i64,
    pub errors: Vec<String>,
}
