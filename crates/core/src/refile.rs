//! Re-file: move every file of a library folder into one predictable layout
//! built from the catalog, so the folder tree makes sense without the app:
//!
//! ```text
//! 2008/2008-07/IMG_0001.jpg            dated, no event
//! 2008/2008-12 Natal 2008/DSC00042.JPG with an event (all its photos together)
//! 1985/scan_0003.jpg                   year only known
//! 1980s/scan_0007.jpg                  decade only known
//! Unknown date/<old folder>/IMG_42.jpg only the file's own date (or a scanner's);
//!                                      kept with its old folder-mates until dated
//! Other files/<old folder>/…           documents, design work… (kept together)
//! ```
//!
//! Labels, notes and everything else follow the files (the catalog row is
//! updated as each file moves). The first path a file had is kept in
//! `orig_path` (= its place on Google Drive). Every move is logged in
//! `refile_moves`, so the last re-file can be undone. Folders left empty are
//! removed; Google Takeout `.json` files left behind go to
//! `Other files/Google Takeout data/`. Running it again only moves what changed.

use crate::db::{now, Catalog};
use crate::job::{CancelFlag, Progress, ProgressFn};
use crate::kind::is_takeout_sidecar;
use crate::scan::{ORIGINALS_DIR, TMP_MARK, TRASH_DIR};
use anyhow::{bail, Result};
use rusqlite::params;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const OTHER_DIR: &str = "Other files";
pub const UNKNOWN_DIR: &str = "Unknown date";
pub const TAKEOUT_DATA_DIR: &str = "Google Takeout data";

#[derive(Debug, Clone, Serialize)]
pub struct RefileMove {
    pub id: i64,
    pub root_id: i64,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Default, Serialize)]
pub struct RefilePlan {
    /// Active files looked at.
    pub total: u64,
    pub moves: Vec<RefileMove>,
    /// Already in the right place.
    pub unchanged: u64,
    /// Moves that need a " (2)" style suffix because the name is taken.
    pub renamed: u64,
    /// Photos/videos that will go to "Unknown date".
    pub unknown_date: u64,
    /// Dated photos/videos without an event (they go to plain month folders).
    pub without_event: u64,
    /// Destination folders with how many files will be in them (by name).
    pub folders: Vec<(String, u64)>,
    /// Old folders with a name that seems to mean something, whose photos have
    /// no event — their name will only survive as the recorded old path.
    /// (folder, photos without an event). Label them as events first?
    pub unlabelled_folders: Vec<(String, u64)>,
}

/// Folder names that carry no meaning: years, Google's "Photos from 2008",
/// camera folders (DCIM, 100CANON…), Takeout's own.
fn generic_folder(name: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?ix)^(
            \d{4}(-\d{2}(-\d{2})?)? | \d{4}s
          | (photos|fotos|fotografias|imagens|images|pictures|videos|vídeos)(\s+(from|de|of|do|da)\s+\d{4})?
          | google\s*(photos|fotos) | takeout | drive | my\s*drive | meu\s*drive | dcim | camera | câmera | \d{3}[a-z_]{0,8}
          | new\s*folder | nova\s*pasta | unknown\s*date | other\s*files | misc | backup.* | upload.* | download.*
        )$").unwrap()
    })
    .is_match(name.trim())
}

#[derive(Debug, Default, Serialize)]
pub struct RefileReport {
    pub moved: u64,
    pub takeout_files_moved: u64,
    pub folders_removed: u64,
    pub errors: Vec<String>,
    pub cancelled: bool,
}

/// How well a date is known, best first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Prec {
    Month, // exact, day or month: good enough for a month folder
    Year,
    Decade,
}

fn prec_of(taken_src: Option<&str>, date_prec: Option<&str>) -> Option<Prec> {
    // the file's own time or a scanner's date say nothing about the photo
    if matches!(taken_src, None | Some("mtime") | Some("scan")) {
        return None;
    }
    Some(match date_prec {
        Some("year") => Prec::Year,
        Some("decade") => Prec::Decade,
        _ => Prec::Month,
    })
}

fn ym(t: i64) -> (String, String) {
    let d = chrono::DateTime::from_timestamp(t, 0).unwrap_or_default();
    (d.format("%Y").to_string(), d.format("%Y-%m").to_string())
}

fn decade(t: i64) -> String {
    let y: i32 = ym(t).0.parse().unwrap_or(0);
    format!("{}s", y / 10 * 10)
}

/// A label name made safe as a Windows folder name.
pub fn safe_name(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| {
            if "<>:\"/\\|?*".contains(c) || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = out.chars().take(80).collect();
    while out.ends_with(['.', ' ']) {
        out.pop();
    }
    let upper = out.to_ascii_uppercase();
    let base = upper.split('.').next().unwrap_or("");
    let reserved = matches!(base, "CON" | "PRN" | "AUX" | "NUL")
        || ((base.starts_with("COM") || base.starts_with("LPT"))
            && base.len() == 4
            && base.as_bytes()[3].is_ascii_digit());
    if reserved {
        out.push('_');
    }
    if out.is_empty() {
        out = "Unnamed".into();
    }
    out
}

/// "IMG_0001.jpg" → "IMG_0001 (2).jpg"
fn with_suffix(name: &str, n: u32) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => format!("{} ({n}){}", &name[..i], &name[i..]),
        _ => format!("{name} ({n})"),
    }
}

fn dir_of(rel: &str) -> &str {
    rel.rfind('/').map(|i| &rel[..i]).unwrap_or("")
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

struct Event {
    name: String,
    depth: u32,
    files: u64,
    /// best-known date of the event and how well it is known
    date: Option<(i64, Prec)>,
}

impl Catalog {
    /// Where every file would go. Nothing is changed.
    pub fn refile_plan(&self) -> Result<RefilePlan> {
        // ---- events: name, depth in the hierarchy, size, best date ----
        let mut parents: HashMap<i64, Option<i64>> = HashMap::new();
        let mut events: HashMap<i64, Event> = HashMap::new();
        {
            let mut st = self
                .conn
                .prepare("SELECT id, kind, name, parent_id, start_at FROM labels")?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                ))
            })?;
            for r in rows {
                let (id, kind, name, parent, start) = r?;
                parents.insert(id, parent);
                if kind == "event" {
                    events.insert(
                        id,
                        Event {
                            name,
                            depth: 0,
                            files: 0,
                            date: start.map(|t| (t, Prec::Month)),
                        },
                    );
                }
            }
        }
        for (id, e) in events.iter_mut() {
            let (mut p, mut d) = (parents.get(id).copied().flatten(), 0);
            while let Some(x) = p {
                d += 1;
                if d > 50 {
                    break;
                }
                p = parents.get(&x).copied().flatten();
            }
            e.depth = d;
        }
        let mut file_events: HashMap<i64, Vec<i64>> = HashMap::new();
        {
            let mut st = self.conn.prepare(
                "SELECT fl.label_id, f.id, f.taken_at, f.taken_src, f.date_prec FROM file_labels fl
                 JOIN labels l ON l.id=fl.label_id AND l.kind='event'
                 JOIN files f ON f.id=fl.file_id AND f.status='active'",
            )?;
            let rows = st.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            })?;
            let has_start: HashSet<i64> = events
                .iter()
                .filter(|(_, e)| e.date.is_some())
                .map(|(id, _)| *id)
                .collect();
            for r in rows {
                let (ev, file, t, src, prec) = r?;
                file_events.entry(file).or_default().push(ev);
                let Some(e) = events.get_mut(&ev) else {
                    continue;
                };
                e.files += 1;
                if has_start.contains(&ev) {
                    continue;
                }
                if let (Some(t), Some(p)) = (t, prec_of(src.as_deref(), prec.as_deref())) {
                    // best precision wins; within it, the earliest date
                    e.date = match e.date {
                        Some((bt, bp)) if bp < p || (bp == p && bt <= t) => Some((bt, bp)),
                        _ => Some((t, p)),
                    };
                }
            }
        }

        // ---- every file of every root ----
        let mut plan = RefilePlan::default();
        let mut folders: HashMap<String, u64> = HashMap::new();
        let mut unlabelled: HashMap<String, u64> = HashMap::new();
        for root in self.roots()? {
            // Every path the catalog knows in this root is taken (trashed files
            // come back to their path when restored). Windows ignores case.
            let mut taken: HashSet<String> = HashSet::new();
            struct F {
                id: i64,
                rel: String,
                orig: Option<String>,
                name: String,
                kind: String,
                t: Option<i64>,
                prec: Option<Prec>,
                active: bool,
            }
            let mut files = vec![];
            {
                let mut st = self.conn.prepare(
                    "SELECT id, rel_path, file_name, kind, taken_at, taken_src, date_prec, status, orig_path FROM files WHERE root_id=?1
                     ORDER BY taken_at IS NULL, taken_at, rel_path",
                )?;
                let rows = st.query_map([root.id], |r| {
                    let src: Option<String> = r.get(5)?;
                    let dp: Option<String> = r.get(6)?;
                    Ok(F {
                        id: r.get(0)?,
                        rel: r.get(1)?,
                        orig: r.get(8)?,
                        name: r.get(2)?,
                        kind: r.get(3)?,
                        t: r.get(4)?,
                        prec: prec_of(src.as_deref(), dp.as_deref()),
                        active: r.get::<_, String>(7)? == "active",
                    })
                })?;
                for f in rows {
                    let f = f?;
                    taken.insert(f.rel.to_lowercase());
                    files.push(f);
                }
            }
            for f in files.iter().filter(|f| f.active) {
                plan.total += 1;
                let media = matches!(f.kind.as_str(), "image" | "raw" | "video");
                // the folder it came from (stable across re-files)
                let old_dir = dir_of(f.orig.as_deref().unwrap_or(&f.rel)).to_string();
                let has_event = file_events.contains_key(&f.id);
                if media && !has_event && !old_dir.is_empty() && dir_of(&f.rel) == old_dir {
                    let leaf = old_dir.rsplit('/').next().unwrap_or(&old_dir);
                    if !generic_folder(leaf) {
                        *unlabelled.entry(old_dir.clone()).or_default() += 1;
                    }
                }
                let dir = if !media {
                    join(OTHER_DIR, &old_dir)
                } else {
                    let ev = file_events.get(&f.id).and_then(|evs| {
                        // the most specific event: deepest in the hierarchy, then the smallest
                        evs.iter().filter_map(|id| events.get(id)).min_by(|a, b| {
                            b.depth
                                .cmp(&a.depth)
                                .then(a.files.cmp(&b.files))
                                .then(a.name.cmp(&b.name))
                        })
                    });
                    match ev {
                        Some(e) => {
                            let n = safe_name(&e.name);
                            match e.date {
                                Some((t, Prec::Month)) => {
                                    let (y, m) = ym(t);
                                    format!("{y}/{m} {n}")
                                }
                                Some((t, Prec::Year)) => {
                                    let (y, _) = ym(t);
                                    format!("{y}/{y} {n}")
                                }
                                Some((t, Prec::Decade)) => format!("{}/{n}", decade(t)),
                                None => format!("{UNKNOWN_DIR}/{n}"),
                            }
                        }
                        None => match (f.t, f.prec) {
                            (Some(t), Some(Prec::Month)) => {
                                plan.without_event += 1;
                                let (y, m) = ym(t);
                                format!("{y}/{m}")
                            }
                            (Some(t), Some(Prec::Year)) => {
                                plan.without_event += 1;
                                ym(t).0
                            }
                            (Some(t), Some(Prec::Decade)) => {
                                plan.without_event += 1;
                                decade(t)
                            }
                            _ => {
                                plan.unknown_date += 1;
                                join(UNKNOWN_DIR, &old_dir)
                            }
                        },
                    }
                };
                if dir_of(&f.rel).to_lowercase() == dir.to_lowercase() {
                    plan.unchanged += 1;
                    *folders.entry(dir).or_default() += 1;
                    continue;
                }
                let mut name = f.name.clone();
                let mut n = 1;
                while taken.contains(&join(&dir, &name).to_lowercase()) {
                    n += 1;
                    name = with_suffix(&f.name, n);
                }
                if n > 1 {
                    plan.renamed += 1;
                }
                let to = join(&dir, &name);
                taken.insert(to.to_lowercase());
                *folders.entry(dir).or_default() += 1;
                plan.moves.push(RefileMove {
                    id: f.id,
                    root_id: root.id,
                    from: f.rel.clone(),
                    to,
                });
            }
        }
        let mut folders: Vec<(String, u64)> = folders.into_iter().collect();
        folders.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        plan.folders = folders;
        let mut unlabelled: Vec<(String, u64)> = unlabelled.into_iter().collect();
        unlabelled.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        plan.unlabelled_folders = unlabelled;
        Ok(plan)
    }

    /// Re-file everything (the plan is worked out again, so it is current).
    pub fn refile(&self, cancel: &CancelFlag, progress: ProgressFn) -> Result<RefileReport> {
        let plan = self.refile_plan()?;
        let mut rep = RefileReport::default();
        let total = plan.moves.len() as u64;
        let hist = self.log(
            "refile",
            None,
            &serde_json::json!({ "planned": total, "started": now() }),
        )?;
        let roots: HashMap<i64, String> =
            self.roots()?.into_iter().map(|r| (r.id, r.path)).collect();
        let mut left_dirs: HashSet<(i64, String)> = HashSet::new();
        let mut upd = self.conn.prepare(
            "UPDATE files SET orig_path=COALESCE(orig_path, CASE WHEN dir='' THEN '' ELSE dir || '/' END || COALESCE(orig_name, file_name)),
                    rel_path=?1, dir=?2, file_name=?3, ext=?4 WHERE id=?5 AND rel_path=?6",
        )?;
        let mut logm = self.conn.prepare("INSERT INTO refile_moves(history_id, file_id, root_id, from_path, to_path) VALUES (?1,?2,?3,?4,?5)")?;
        for (i, m) in plan.moves.iter().enumerate() {
            if cancel.is_cancelled() {
                rep.cancelled = true;
                break;
            }
            if i % 200 == 0 {
                progress(Progress {
                    job: "refile".into(),
                    phase: "moving".into(),
                    done: i as u64,
                    total,
                    current: Some(m.to.clone()),
                    message: None,
                });
            }
            let root = Path::new(&roots[&m.root_id]);
            let src = root.join(&m.from);
            // the disk may hold files the catalog doesn't know (yet)
            let mut to = m.to.clone();
            let (dir, base) = (
                dir_of(&m.to).to_string(),
                m.to.rsplit('/').next().unwrap_or(&m.to).to_string(),
            );
            let mut n = 1;
            while root.join(&to).exists() {
                n += 1;
                to = join(&dir, &with_suffix(&base, n));
            }
            let dst = root.join(&to);
            let res = (|| -> std::io::Result<()> {
                if let Some(p) = dst.parent() {
                    std::fs::create_dir_all(p)?;
                }
                std::fs::rename(&src, &dst)
            })();
            match res {
                Ok(()) => {
                    let name = to.rsplit('/').next().unwrap_or(&to).to_string();
                    let ext = crate::kind::extension_of(&name);
                    upd.execute(params![to, dir, name, ext, m.id, m.from])?;
                    logm.execute(params![hist, m.id, m.root_id, m.from, to])?;
                    left_dirs.insert((m.root_id, dir_of(&m.from).to_string()));
                    rep.moved += 1;
                }
                Err(e) => rep.errors.push(format!("{}: {e}", m.from)),
            }
        }
        drop((upd, logm));
        // ---- folders left behind: Takeout .json files out, empty folders away ----
        progress(Progress {
            job: "refile".into(),
            phase: "tidying".into(),
            done: total,
            total,
            current: None,
            message: None,
        });
        for (root_id, dir) in sorted_deepest_first(left_dirs) {
            let root = Path::new(&roots[&root_id]);
            let mut d = dir;
            loop {
                if d.is_empty() || is_protected(&d) {
                    break;
                }
                match self.tidy_dir(hist, root_id, root, &d, &mut rep) {
                    Ok(true) => rep.folders_removed += 1,
                    Ok(false) => break,
                    Err(e) => {
                        rep.errors.push(format!("{d}: {e}"));
                        break;
                    }
                }
                d = dir_of(&d).to_string();
            }
        }
        self.conn.execute(
            "UPDATE history SET details=?1 WHERE id=?2",
            params![serde_json::to_string(&serde_json::json!({
                "planned": total, "moved": rep.moved, "takeout_files_moved": rep.takeout_files_moved,
                "folders_removed": rep.folders_removed, "errors": rep.errors.len(), "cancelled": rep.cancelled,
                "app": env!("CARGO_PKG_VERSION"), "finished": now()
            }))?, hist],
        )?;
        progress(Progress {
            job: "refile".into(),
            phase: "done".into(),
            done: total,
            total,
            current: None,
            message: None,
        });
        Ok(rep)
    }

    /// A folder left behind: if only Google Takeout .json files remain, move
    /// them to Other files/Google Takeout data; remove the folder if it is now
    /// empty. Returns whether it was removed.
    fn tidy_dir(
        &self,
        hist: i64,
        root_id: i64,
        root: &Path,
        dir: &str,
        rep: &mut RefileReport,
    ) -> Result<bool> {
        let abs = root.join(dir);
        let Ok(rd) = std::fs::read_dir(&abs) else {
            return Ok(false);
        };
        let mut sidecars = vec![];
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let ft = e.file_type()?;
            if ft.is_file() && is_takeout_sidecar(&name) && !name.contains(TMP_MARK) {
                sidecars.push(name);
            } else {
                return Ok(false); // something else lives here: leave it
            }
        }
        for name in sidecars {
            let from = join(dir, &name);
            let to_dir = join(&format!("{OTHER_DIR}/{TAKEOUT_DATA_DIR}"), dir);
            let mut to = join(&to_dir, &name);
            let mut n = 1;
            while root.join(&to).exists() {
                n += 1;
                to = join(&to_dir, &with_suffix(&name, n));
            }
            std::fs::create_dir_all(root.join(&to_dir))?;
            std::fs::rename(root.join(&from), root.join(&to))?;
            self.conn.execute(
                "INSERT INTO refile_moves(history_id, file_id, root_id, from_path, to_path) VALUES (?1, NULL, ?2, ?3, ?4)",
                params![hist, root_id, from, to],
            )?;
            rep.takeout_files_moved += 1;
        }
        std::fs::remove_dir(&abs)?;
        Ok(true)
    }

    /// The most recent re-file that can still be undone: (history id, when, files).
    pub fn last_refile(&self) -> Result<Option<(i64, i64, i64)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT h.id, h.at, (SELECT COUNT(m.file_id) FROM refile_moves m WHERE m.history_id=h.id) FROM history h
                 WHERE h.action='refile' ORDER BY h.id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok()
            .filter(|x: &(i64, i64, i64)| x.2 > 0))
    }

    /// Put everything moved by the most recent re-file back where it was.
    /// Files changed or moved since are left alone (and reported).
    pub fn undo_refile(&self, cancel: &CancelFlag, progress: ProgressFn) -> Result<RefileReport> {
        let Some((hist, _, n)) = self.last_refile()? else {
            bail!("there is no re-file to undo")
        };
        let roots: HashMap<i64, String> =
            self.roots()?.into_iter().map(|r| (r.id, r.path)).collect();
        let mut rep = RefileReport::default();
        let moves: Vec<(Option<i64>, i64, String, String)> = {
            let mut st = self.conn.prepare("SELECT file_id, root_id, from_path, to_path FROM refile_moves WHERE history_id=?1 ORDER BY rowid DESC")?;
            let rows =
                st.query_map([hist], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        let mut left_dirs = HashSet::new();
        for (i, (file_id, root_id, from, to)) in moves.into_iter().enumerate() {
            if cancel.is_cancelled() {
                rep.cancelled = true;
                break;
            }
            if i % 200 == 0 {
                progress(Progress {
                    job: "refile".into(),
                    phase: "undoing".into(),
                    done: i as u64,
                    total: n as u64,
                    current: Some(from.clone()),
                    message: None,
                });
            }
            let Some(root) = roots.get(&root_id).map(Path::new) else {
                continue;
            };
            if let Some(id) = file_id {
                let cur: Option<String> = self
                    .conn
                    .query_row(
                        "SELECT rel_path FROM files WHERE id=?1 AND status='active'",
                        [id],
                        |r| r.get(0),
                    )
                    .ok();
                if cur.as_deref() != Some(to.as_str()) {
                    rep.errors
                        .push(format!("{to}: moved or changed since — left where it is"));
                    continue;
                }
            }
            if root.join(&from).exists() {
                rep.errors.push(format!(
                    "{from}: something else is there now — left {to} where it is"
                ));
                continue;
            }
            let res = (|| -> std::io::Result<()> {
                if let Some(p) = root.join(&from).parent() {
                    std::fs::create_dir_all(p)?;
                }
                std::fs::rename(root.join(&to), root.join(&from))
            })();
            match res {
                Ok(()) => {
                    if let Some(id) = file_id {
                        let name = from.rsplit('/').next().unwrap_or(&from).to_string();
                        self.conn.execute(
                            "UPDATE files SET rel_path=?1, dir=?2, file_name=?3, ext=?4 WHERE id=?5",
                            params![from, dir_of(&from), name, crate::kind::extension_of(&name), id],
                        )?;
                        rep.moved += 1;
                    } else {
                        rep.takeout_files_moved += 1;
                    }
                    left_dirs.insert((root_id, dir_of(&to).to_string()));
                }
                Err(e) => rep.errors.push(format!("{to}: {e}")),
            }
        }
        if !rep.cancelled {
            self.conn.execute(
                "UPDATE history SET action='refile-undone' WHERE id=?1",
                [hist],
            )?;
        }
        for (root_id, dir) in sorted_deepest_first(left_dirs) {
            let root = Path::new(&roots[&root_id]);
            let mut d = dir;
            while !d.is_empty() && !is_protected(&d) && std::fs::remove_dir(root.join(&d)).is_ok() {
                rep.folders_removed += 1;
                d = dir_of(&d).to_string();
            }
        }
        self.log("refile-undo", None, &rep)?;
        progress(Progress {
            job: "refile".into(),
            phase: "done".into(),
            done: n as u64,
            total: n as u64,
            current: None,
            message: None,
        });
        Ok(rep)
    }
}

fn is_protected(dir: &str) -> bool {
    let top = dir.split('/').next().unwrap_or("");
    top == TRASH_DIR || top == ORIGINALS_DIR || top == crate::library::BACKUPS_DIR
}

fn sorted_deepest_first(s: HashSet<(i64, String)>) -> Vec<(i64, String)> {
    let mut v: Vec<_> = s.into_iter().collect();
    v.sort_by(|a, b| {
        b.1.matches('/')
            .count()
            .cmp(&a.1.matches('/').count())
            .then(b.1.cmp(&a.1))
    });
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::LabelKind;

    fn tree(root: &Path) -> Vec<String> {
        let mut v: Vec<String> = walkdir::WalkDir::new(root)
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file())
            .map(|e| {
                e.path()
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .filter(|p| !p.starts_with("library.") && !p.starts_with(".organizer"))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn refiles_and_undoes() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("lib");
        let put = |rel: &str, bytes: &[u8]| {
            let p = lib.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        };
        let png = |seed: u8| {
            let img = image::RgbImage::from_fn(64, 48, |x, y| {
                image::Rgb([x as u8 ^ seed, y as u8, seed])
            });
            let mut b = std::io::Cursor::new(Vec::new());
            img.write_to(&mut b, image::ImageFormat::Png).unwrap();
            b.into_inner()
        };
        // two different photos with the same name from the same day
        put("Natal 2008/IMG_20081224_100000.png", &png(1));
        put("Pen drive/IMG_20081224_100000.png", &png(2));
        put("Pen drive 2/IMG_20081224_100000.png", &png(5));
        // dated only by Google's .json next to it, with a person
        put("Google Fotos/Photos from 2010/beach.png", &png(3));
        put(
            "Google Fotos/Photos from 2010/beach.png.json",
            br#"{"photoTakenTime":{"timestamp":"1278000000"},"people":[{"name":"Ana"}]}"#,
        );
        // no date at all, a document
        put("Velhas/sem data.png", &png(4));
        put("Docs/receita.pdf", b"%PDF-1.4 hello");
        let before = tree(&lib);

        let cat = Catalog::open_dir(&dir.path().join("data")).unwrap();
        let root = cat.add_root(&lib).unwrap();
        let none = |_p: Progress| {};
        crate::scan::scan_root(&cat, root, &Default::default(), &CancelFlag::new(), &none).unwrap();
        let ev = cat.ensure_label(LabelKind::Event, "Natal: 2008").unwrap();
        cat.assign_query("path:\"Natal 2008/\"", ev.id).unwrap();

        let plan = cat.refile_plan().unwrap();
        assert_eq!(plan.moves.len(), 6);
        assert_eq!(plan.renamed, 1);
        assert_eq!(
            plan.unlabelled_folders,
            vec![
                ("Pen drive".to_string(), 1),
                ("Pen drive 2".to_string(), 1),
                ("Velhas".to_string(), 1)
            ]
        );

        let r = cat.refile(&CancelFlag::new(), &none).unwrap();
        assert_eq!(
            (r.moved, r.takeout_files_moved, r.errors.len()),
            (6, 1, 0),
            "{r:?}"
        );
        assert_eq!(
            tree(&lib),
            [
                "2008/2008-12 Natal 2008/IMG_20081224_100000.png",
                "2008/2008-12/IMG_20081224_100000 (2).png",
                "2008/2008-12/IMG_20081224_100000.png",
                "2010/2010-07/beach.png",
                "Other files/Docs/receita.pdf",
                "Other files/Google Takeout data/Google Fotos/Photos from 2010/beach.png.json",
                "Unknown date/Velhas/sem data.png",
            ]
            .map(String::from)
        );
        // old folders are gone; the old path is kept and searchable
        assert!(!lib.join("Google Fotos").exists() && !lib.join("Natal 2008").exists());
        assert_eq!(cat.search("was:velhas", 0, 10).unwrap().total, 1);
        let beach = cat.search("person:ana", 0, 1).unwrap().items[0].id;
        assert_eq!(
            cat.file(beach).unwrap().orig_path.as_deref(),
            Some("Google Fotos/Photos from 2010/beach.png")
        );

        // a forced rescan without the .json next to it keeps Google's date and the person
        let force = crate::scan::ScanOptions {
            force: true,
            ..Default::default()
        };
        let s = crate::scan::scan_root(&cat, root, &force, &CancelFlag::new(), &none).unwrap();
        assert_eq!(s.missing, 0);
        let d = cat.file(beach).unwrap();
        assert_eq!(
            (d.taken_src.as_deref(), d.labels.len()),
            (Some("sidecar"), 1)
        );
        // nothing left to do
        assert!(cat.refile_plan().unwrap().moves.is_empty());

        // a date set later moves the undated photo on the next re-file
        let undated = cat.search("was:velhas", 0, 1).unwrap().items[0].id;
        cat.update_file(
            undated,
            &crate::FileUpdate {
                date: Some("1985".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let p = cat.refile_plan().unwrap();
        assert_eq!(
            p.moves.iter().map(|m| m.to.as_str()).collect::<Vec<_>>(),
            ["1985/sem data.png"]
        );

        // undo puts everything back exactly
        let u = cat.undo_refile(&CancelFlag::new(), &none).unwrap();
        assert_eq!(u.errors, Vec::<String>::new());
        assert_eq!(tree(&lib), before);
        assert!(!lib.join("2008").exists() && !lib.join("Other files").exists());
        let s = crate::scan::scan_root(&cat, root, &Default::default(), &CancelFlag::new(), &none)
            .unwrap();
        assert_eq!((s.new_or_changed, s.missing), (0, 0));
        assert!(cat.undo_refile(&CancelFlag::new(), &none).is_err());
    }
    #[test]
    fn names() {
        assert_eq!(safe_name("Natal: 2008/09?"), "Natal 2008 09");
        assert_eq!(safe_name("Viagem..."), "Viagem");
        assert_eq!(safe_name("con"), "con_");
        assert_eq!(safe_name("  "), "Unnamed");
        assert_eq!(with_suffix("IMG_0001.jpg", 2), "IMG_0001 (2).jpg");
        assert_eq!(with_suffix("README", 3), "README (3)");
        for g in [
            "2008",
            "Photos from 2008",
            "Fotos de 2015",
            "Google Fotos",
            "DCIM",
            "100CANON",
            "Takeout",
            "Nova pasta",
        ] {
            assert!(generic_folder(g), "{g}");
        }
        for m in ["Natal 2008", "Viagem Bahia", "Casamento Ana", "Mae"] {
            assert!(!generic_folder(m), "{m}");
        }
    }
}
