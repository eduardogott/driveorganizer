//! Walk a root folder and bring the catalog up to date.
//!
//! Incremental: files whose (size, mtime) did not change are skipped, so
//! re-scanning 200 GB after the first pass takes seconds. Heavy work (hashing,
//! decoding, thumbnails) runs in parallel with rayon; database writes are
//! batched in transactions on the calling thread.

use crate::db::{now, Catalog};
use crate::job::{CancelFlag, Progress, ProgressFn};
use crate::kind::{classify, extension_of, is_takeout_sidecar, Kind};
use crate::meta::{self, MediaMeta, SidecarIndex};
use crate::thumbs;
use anyhow::Result;
use rayon::prelude::*;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const TRASH_DIR: &str = ".organizer-trash";
/// Originals replaced by compression wait here until you delete them.
pub const ORIGINALS_DIR: &str = ".organizer-originals";
/// Marker in the names of half-written compression outputs.
pub const TMP_MARK: &str = ".organizer-tmp";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanOptions {
    /// Generate thumbnails during the scan (recommended).
    pub thumbnails: bool,
    /// Compute perceptual hashes for near-duplicate detection.
    pub perceptual: bool,
    /// Re-process files even if unchanged.
    pub force: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        ScanOptions {
            thumbnails: true,
            perceptual: true,
            force: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ScanReport {
    pub seen: u64,
    pub new_or_changed: u64,
    pub unchanged: u64,
    pub missing: u64,
    pub errors: u64,
    pub sidecars: u64,
    pub people_imported: u64,
    pub cancelled: bool,
}

struct Pending {
    rel: String,
    dir: String,
    name: String,
    abs: PathBuf,
    size: i64,
    mtime: i64,
    sidecar: Option<PathBuf>,
}

struct Processed {
    p: Pending,
    kind: Kind,
    ext: String,
    hash: Option<String>,
    sha256: Option<String>,
    phash: Option<i64>,
    meta: MediaMeta,
    thumb: Option<String>,
    error: Option<String>,
}

fn rel_string(p: &Path) -> String {
    // Always store forward slashes so catalogs move between OSes.
    p.to_string_lossy().replace('\\', "/")
}

pub fn scan_root(
    cat: &Catalog,
    root_id: i64,
    opts: &ScanOptions,
    cancel: &CancelFlag,
    progress: ProgressFn,
) -> Result<ScanReport> {
    let root = cat.root_path(root_id)?;
    let mut report = ScanReport::default();
    let started = now();
    let scan_id = cat.log(
        "scan-start",
        Some(root_id),
        &serde_json::json!({ "path": root.to_string_lossy(), "app": env!("CARGO_PKG_VERSION") }),
    )?;

    // ---- 1. walk ----
    let mut existing: HashMap<String, (i64, i64, bool)> = HashMap::new(); // rel -> (size, mtime, has_thumb)
    {
        let mut st = cat.conn.prepare("SELECT rel_path, size, mtime, sha256 IS NOT NULL AND (thumb IS NOT NULL OR kind NOT IN ('image','raw','video') OR error IS NOT NULL OR size=0) FROM files WHERE root_id=?1 AND status<>'trashed'")?;
        let rows = st.query_map([root_id], |r| {
            Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
        })?;
        for r in rows {
            let (k, v) = r?;
            existing.insert(k, v);
        }
    }

    let mut pending = Vec::new();
    let mut sidecars: HashMap<String, SidecarIndex> = HashMap::new();
    let mut unchanged: Vec<String> = Vec::new();
    let walker = walkdir::WalkDir::new(&root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            let n = e.file_name().to_string_lossy();
            !(e.file_type().is_dir()
                && (n == TRASH_DIR
                    || n == ORIGINALS_DIR
                    || n == crate::library::BACKUPS_DIR
                    || n == ".git"
                    || n == "$RECYCLE.BIN"
                    || n == "System Volume Information"))
        });
    for entry in walker {
        if cancel.is_cancelled() {
            report.cancelled = true;
            return Ok(report);
        }
        let Ok(entry) = entry else {
            report.errors += 1;
            continue;
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let abs = entry.path().to_path_buf();
        let Ok(relp) = abs.strip_prefix(&root) else {
            continue;
        };
        let rel = rel_string(relp);
        let name = entry.file_name().to_string_lossy().to_string();
        let dir = relp.parent().map(rel_string).unwrap_or_default();
        if name.contains(TMP_MARK) || (dir.is_empty() && name.starts_with("library.")) {
            continue;
        }
        if is_takeout_sidecar(&name) {
            sidecars.entry(dir).or_default().add(&name, abs);
            report.sidecars += 1;
            continue;
        }
        // Ask the file system directly: on Windows the directory listing's
        // size/time can be stale for files written moments ago.
        let Ok(md) = std::fs::metadata(&abs) else {
            report.errors += 1;
            continue;
        };
        let size = md.len() as i64;
        let mtime = md
            .modified()
            .ok()
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        report.seen += 1;
        if report.seen % 500 == 0 {
            progress(Progress {
                job: "scan".into(),
                phase: "listing".into(),
                done: report.seen,
                total: 0,
                current: Some(rel.clone()),
                message: None,
            });
        }
        if !opts.force {
            if let Some((s, m, has_thumb)) = existing.get(&rel) {
                if *s == size && *m == mtime && (*has_thumb || !opts.thumbnails) {
                    unchanged.push(rel);
                    continue;
                }
            }
        }
        pending.push(Pending {
            rel,
            dir,
            name,
            abs,
            size,
            mtime,
            sidecar: None,
        });
    }
    for p in pending.iter_mut() {
        if let Some(idx) = sidecars.get(&p.dir) {
            p.sidecar = idx.find(&p.name).cloned();
        }
    }
    report.unchanged = unchanged.len() as u64;

    // mark unchanged as seen
    {
        let tx = cat.conn.unchecked_transaction()?;
        {
            let mut st =
                tx.prepare("UPDATE files SET seen_scan=?1 WHERE root_id=?2 AND rel_path=?3")?;
            for rel in &unchanged {
                st.execute(params![scan_id, root_id, rel])?;
            }
        }
        tx.commit()?;
    }

    // ---- 2. process in parallel, write in batches ----
    let total = pending.len() as u64;
    let thumbs_dir = cat.thumbs_dir.clone();
    let mut done = 0u64;
    let mut queue = pending.into_iter();
    loop {
        let items: Vec<Pending> = queue.by_ref().take(256).collect();
        if items.is_empty() {
            break;
        }
        if cancel.is_cancelled() {
            report.cancelled = true;
            break;
        }
        let processed: Vec<Processed> = items
            .into_par_iter()
            .map(|p| process(p, opts, &thumbs_dir))
            .collect();
        let tx = cat.conn.unchecked_transaction()?;
        for pr in &processed {
            if pr.error.is_some() {
                report.errors += 1;
            }
            report.people_imported += write_file(&tx, root_id, scan_id, pr)?;
        }
        tx.commit()?;
        done += processed.len() as u64;
        report.new_or_changed += processed.len() as u64;
        progress(Progress {
            job: "scan".into(),
            phase: "processing".into(),
            done,
            total,
            current: processed.last().map(|p| p.p.rel.clone()),
            message: None,
        });
    }

    // ---- 3. files that disappeared ----
    if !report.cancelled {
        report.missing = cat.conn.execute(
            "UPDATE files SET status='missing' WHERE root_id=?1 AND status='active' AND seen_scan<>?2",
            params![root_id, scan_id],
        )? as u64;
        cat.conn.execute("UPDATE files SET status='active' WHERE root_id=?1 AND status='missing' AND seen_scan=?2", params![root_id, scan_id])?;
    }
    cat.conn.execute(
        "UPDATE history SET action='scan', details=?1 WHERE id=?2",
        params![
            serde_json::to_string(&serde_json::json!({
                "path": root.to_string_lossy(), "app": env!("CARGO_PKG_VERSION"), "started": started, "finished": now(),
                "report": &report
            }))?,
            scan_id
        ],
    )?;
    progress(Progress {
        job: "scan".into(),
        phase: "done".into(),
        done,
        total,
        current: None,
        message: Some(format!("{report:?}")),
    });
    Ok(report)
}

fn process(p: Pending, opts: &ScanOptions, thumbs_dir: &Path) -> Processed {
    let kind = classify(&p.name);
    let ext = extension_of(&p.name);
    let mut out = Processed {
        kind,
        ext,
        hash: None,
        sha256: None,
        phash: None,
        meta: MediaMeta::default(),
        thumb: None,
        error: None,
        p,
    };
    if let Err(e) = process_inner(&mut out, opts, thumbs_dir) {
        out.error = Some(e.to_string());
    }
    // date fallbacks
    if out.kind.is_media() {
        if let Some(sc) = out.p.sidecar.as_ref().and_then(|s| meta::parse_sidecar(s)) {
            meta::apply_sidecar(&sc, &mut out.meta);
        }
        if out.meta.taken_at.is_none() {
            if let Some(t) = meta::date_from_name(&out.p.name) {
                out.meta.taken_at = Some(t);
                out.meta.taken_src = Some("filename");
            } else if out.p.mtime > 0 {
                out.meta.taken_at = Some(out.p.mtime);
                out.meta.taken_src = Some("mtime");
            }
        }
    }
    out
}

fn process_inner(out: &mut Processed, opts: &ScanOptions, thumbs_dir: &Path) -> Result<()> {
    // Hash everything (needed for exact duplicates); stream large non-media files.
    let is_still = matches!(out.kind, Kind::Image | Kind::Raw);
    let bytes = if is_still && out.p.size < 512 * 1024 * 1024 {
        Some(std::fs::read(&out.p.abs)?)
    } else {
        None
    };
    let hashes = match &bytes {
        Some(b) => crate::hashing::hash_bytes(b),
        None => crate::hashing::hash_file(&out.p.abs)?,
    };
    let hash = hashes.blake3.clone();
    out.hash = Some(hashes.blake3);
    out.sha256 = Some(hashes.sha256);

    match out.kind {
        Kind::Image | Kind::Raw => {
            let bytes = bytes.unwrap_or_default();
            meta::read_exif(&bytes, &mut out.meta);
            let decoded = if out.kind == Kind::Raw {
                thumbs::decode_raw_preview(&bytes)
            } else {
                thumbs::decode(&bytes)
            };
            match decoded {
                Ok(img) => {
                    if out.kind == Kind::Image || out.meta.width.is_none() {
                        out.meta.width = Some(img.width());
                        out.meta.height = Some(img.height());
                    }
                    if opts.perceptual {
                        out.phash = Some(crate::phash::dhash(&thumbs::orient(
                            img.thumbnail(64, 64),
                            out.meta.orientation,
                        )));
                    }
                    if opts.thumbnails {
                        let rel = thumbs::thumb_rel(&hash);
                        let path = thumbs_dir.join(&rel);
                        if path.exists()
                            || thumbs::save_thumb(&img, out.meta.orientation, &path).is_ok()
                        {
                            out.thumb = Some(rel);
                        }
                    }
                }
                Err(e) => {
                    // HEIC & friends: let ffmpeg try.
                    if opts.thumbnails {
                        let rel = thumbs::thumb_rel(&hash);
                        let path = thumbs_dir.join(&rel);
                        if path.exists()
                            || thumbs::ffmpeg_thumb(&out.p.abs, &path, false, None).is_ok()
                        {
                            out.thumb = Some(rel);
                            if opts.perceptual {
                                if let Ok(t) = image::open(&path) {
                                    out.phash = Some(crate::phash::dhash(&t));
                                }
                            }
                        } else {
                            out.error = Some(format!("cannot decode: {e}"));
                        }
                    }
                }
            }
        }
        Kind::Video => {
            meta::probe_video(&out.p.abs, &mut out.meta);
            if opts.thumbnails {
                let rel = thumbs::thumb_rel(&hash);
                let path = thumbs_dir.join(&rel);
                if path.exists()
                    || thumbs::ffmpeg_thumb(&out.p.abs, &path, true, out.meta.duration).is_ok()
                {
                    out.thumb = Some(rel);
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Insert/update one file. Returns how many person labels were imported from sidecars.
fn write_file(
    tx: &rusqlite::Transaction,
    root_id: i64,
    scan_id: i64,
    pr: &Processed,
) -> Result<u64> {
    let m = &pr.meta;
    let origin = if pr.kind.is_media() {
        Some(meta::detect_origin(&pr.p.name, m))
    } else {
        None
    };
    // A scanner writes the date of the scan, not of the photo.
    let taken_src = if origin == Some("scanner") && m.taken_src == Some("exif") {
        Some("scan")
    } else {
        m.taken_src
    };
    tx.execute(
        "INSERT INTO files(root_id, rel_path, dir, file_name, ext, kind, size, mtime, hash, phash, width, height, duration,
                           taken_at, taken_src, lat, lon, camera, orientation, thumb, error, scanned_at, seen_scan, notes,
                           sha256, origin, make, model, lens, software, iso, exposure, fnumber, focal, alt, vcodec, fps, acodec, first_scan)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,
                 ?25,?26,?27,?28,?29,?30,?31,?32,?33,?34,?35,?36,?37,?38,?23)
         ON CONFLICT(root_id, rel_path) DO UPDATE SET
            dir=excluded.dir, file_name=excluded.file_name, ext=excluded.ext, kind=excluded.kind, size=excluded.size,
            mtime=excluded.mtime, hash=excluded.hash, phash=excluded.phash, width=excluded.width, height=excluded.height,
            duration=excluded.duration,
            taken_at=CASE WHEN files.taken_src='manual' OR (files.taken_src='sidecar' AND excluded.taken_src IN ('filename','mtime'))
                          THEN files.taken_at ELSE excluded.taken_at END,
            taken_src=CASE WHEN files.taken_src='manual' OR (files.taken_src='sidecar' AND excluded.taken_src IN ('filename','mtime'))
                          THEN files.taken_src ELSE excluded.taken_src END,
            lat=CASE WHEN files.gps_src='manual' THEN files.lat ELSE COALESCE(excluded.lat, files.lat) END,
            lon=CASE WHEN files.gps_src='manual' THEN files.lon ELSE COALESCE(excluded.lon, files.lon) END, camera=excluded.camera,
            orientation=excluded.orientation, thumb=COALESCE(excluded.thumb, files.thumb), error=excluded.error,
            scanned_at=excluded.scanned_at, seen_scan=excluded.seen_scan,
            status=CASE WHEN files.status='missing' THEN 'active' ELSE files.status END,
            notes=COALESCE(files.notes, excluded.notes),
            sha256=excluded.sha256,
            origin=CASE WHEN files.origin_src='manual' THEN files.origin ELSE excluded.origin END,
            make=excluded.make, model=excluded.model, lens=excluded.lens, software=excluded.software, iso=excluded.iso,
            exposure=excluded.exposure, fnumber=excluded.fnumber, focal=excluded.focal,
            alt=CASE WHEN files.gps_src='manual' THEN files.alt ELSE excluded.alt END,
            vcodec=excluded.vcodec, fps=excluded.fps, acodec=excluded.acodec,
            first_scan=COALESCE(files.first_scan, excluded.first_scan)",
        rusqlite::params![
            root_id, pr.p.rel, pr.p.dir, pr.p.name, pr.ext, pr.kind.as_str(), pr.p.size, pr.p.mtime, pr.hash, pr.phash,
            m.width, m.height, m.duration, m.taken_at, taken_src, m.lat, m.lon, m.camera, m.orientation, pr.thumb,
            pr.error, now(), scan_id, m.description,
            pr.sha256, origin, m.make, m.model, m.lens, m.software, m.iso, m.exposure, m.fnumber, m.focal, m.alt,
            m.vcodec, m.fps, m.acodec
        ],
    )?;
    if m.people.is_empty() {
        return Ok(0);
    }
    let file_id: i64 = tx.query_row(
        "SELECT id FROM files WHERE root_id=?1 AND rel_path=?2",
        params![root_id, pr.p.rel],
        |r| r.get(0),
    )?;
    let mut n = 0;
    for person in &m.people {
        let label_id = crate::labels::ensure_label_tx(tx, crate::LabelKind::Person, person)?;
        n += tx.execute(
            "INSERT OR IGNORE INTO file_labels(file_id, label_id, source) VALUES (?1,?2,'sidecar')",
            params![file_id, label_id],
        )? as u64;
    }
    Ok(n)
}

pub fn scan_all(
    cat: &Catalog,
    opts: &ScanOptions,
    cancel: &CancelFlag,
    progress: ProgressFn,
) -> Result<Vec<(i64, ScanReport)>> {
    let mut out = vec![];
    for r in cat.roots()? {
        let rep = scan_root(cat, r.id, opts, cancel, progress)?;
        let stop = rep.cancelled;
        out.push((r.id, rep));
        if stop {
            break;
        }
    }
    Ok(out)
}
