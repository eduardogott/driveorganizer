//! Headless companion to the app: same catalog, handy for long batch jobs
//! (e.g. the very first scan of 200 GB) or scripting.

use anyhow::{bail, Result};
use organizer_core::compress::CompressOptions;
use organizer_core::job::{CancelFlag, Progress};
use organizer_core::scan::ScanOptions;
use organizer_core::{Catalog, LabelKind};
use std::path::PathBuf;

pub const APP_ID: &str = "com.driveorganizer.app";

fn default_data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("ORGANIZER_DATA") {
        return d.into();
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".into());
    if cfg!(target_os = "windows") {
        PathBuf::from(std::env::var("APPDATA").unwrap_or(home)).join(APP_ID)
    } else if cfg!(target_os = "macos") {
        PathBuf::from(home)
            .join("Library/Application Support")
            .join(APP_ID)
    } else {
        std::env::var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(home).join(".local/share"))
            .join(APP_ID)
    }
}

fn human(n: i64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", units[i])
}

fn date(t: Option<i64>) -> String {
    t.and_then(|t| chrono::DateTime::from_timestamp(t, 0))
        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "—".into())
}

const HELP: &str = "organizer-cli — Drive Organizer from the terminal

USAGE: organizer-cli [--data DIR] <command> [args]

  scan <folder>...            add folders and (re)scan them (incremental)
  rescan                      rescan every known folder
  stats                       catalog overview
  search <query>              e.g. search 'person:mom year:2008 has:gps'
  cleanup                     junk / duplicate summary
  trash-category <key>        move a whole cleanup category to trash (e.g. system, exact_dupes)
  events [gap_hours] [min]    suggested events from time clusters
  places [cell_km] [min]      suggested places from GPS clusters
  label <kind> <name> <query> label every result of a query (kind: person|place|event)
  labels                      list labels
  born <person> <date>        set a birth date (1950, 1950-03 or 1950-03-21; empty clears)
  compress [query]            shrink photos/videos in place (default: all not yet compressed)
  originals                   size of replaced originals waiting in .organizer-originals
  delete-originals            delete them for good (the originals stay on Google Drive)
  library                     rewrite library.sqlite at the top of every library folder
  show <id>                   everything known about one file (JSON)
  date <id> <date>            set a date, possibly partial: 1985, 1985-06, 1985-06-12, 1980s
  history                     what was done, when (scans, compressions, trash…)
  refile-plan                 show where re-filing would move files (changes nothing)
  refile                      move files into Year/Month (Event) folders, Other files/…
  undo-refile                 put back everything the last re-file moved
  forget-gone                 remove files deleted from disk (scan first) from the catalog

Data dir defaults to the app's (override with --data or ORGANIZER_DATA).";

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut data = default_data_dir();
    if let Some(i) = args.iter().position(|a| a == "--data") {
        if i + 1 < args.len() {
            data = args[i + 1].clone().into();
            args.drain(i..=i + 1);
        }
    }
    let Some(cmd) = args.first().cloned() else {
        println!("{HELP}");
        return Ok(());
    };
    let rest = &args[1..];
    let cat = Catalog::open_dir(&data)?;
    let cancel = CancelFlag::new();
    let progress = |p: Progress| {
        if p.total > 0 {
            eprint!("\r{} {}: {}/{}   ", p.job, p.phase, p.done, p.total);
        } else {
            eprint!("\r{} {}: {}   ", p.job, p.phase, p.done);
        }
        if p.phase == "done" {
            eprintln!();
        }
    };
    match cmd.as_str() {
        "scan" => {
            if rest.is_empty() {
                bail!("scan needs at least one folder");
            }
            for f in rest {
                let id = cat.add_root(&PathBuf::from(f))?;
                let r = organizer_core::scan::scan_root(
                    &cat,
                    id,
                    &ScanOptions::default(),
                    &cancel,
                    &progress,
                )?;
                println!("{f}: {r:#?}");
                cat.write_library(id)?;
            }
        }
        "rescan" => {
            for (id, r) in
                organizer_core::scan::scan_all(&cat, &ScanOptions::default(), &cancel, &progress)?
            {
                println!("root {id}: {r:#?}");
            }
        }
        "stats" => {
            let s = cat.stats()?;
            println!("{} files, {}", s.total_files, human(s.total_size));
            for k in &s.by_kind {
                println!("  {:<9} {:>8}  {:>10}", k.kind, k.count, human(k.size));
            }
            println!(
                "media: {}  dated: {}  gps: {}  labelled: {}  compressed: {} (saved {})",
                s.media_files,
                s.with_date,
                s.with_gps,
                s.labelled,
                s.compressed,
                human(s.saved_bytes)
            );
            println!(
                "trash: {} files, {}",
                s.trashed_files,
                human(s.trashed_size)
            );
        }
        "search" => {
            let q = rest.join(" ");
            let r = cat.search(&q, 0, 200)?;
            println!("{} results ({})", r.total, human(r.total_size));
            for f in r.items {
                println!(
                    "{:>7}  {}  {:<6} {}",
                    f.id,
                    date(f.taken_at),
                    f.kind,
                    f.rel_path
                );
            }
        }
        "cleanup" => {
            for c in cat.cleanup_summary()? {
                println!(
                    "{:<12} {:>7} files {:>10}   {}",
                    c.key,
                    c.count,
                    human(c.size),
                    c.title
                );
            }
            let sim = cat.similar_groups(6, 0, 10000)?;
            println!(
                "{:<12} {:>7} groups of visually similar photos",
                "similar",
                sim.len()
            );
        }
        "trash-category" => {
            let key = rest.first().map(String::as_str).unwrap_or("");
            let ids = cat.cleanup_ids(key)?;
            let r = cat.trash(&ids)?;
            println!(
                "moved {} files ({}) to trash; {} errors",
                r.moved,
                human(r.bytes),
                r.errors.len()
            );
        }
        "events" => {
            let gap = rest.first().and_then(|s| s.parse().ok()).unwrap_or(6.0);
            let min = rest.get(1).and_then(|s| s.parse().ok()).unwrap_or(10);
            for e in cat.event_suggestions(gap, min, false)? {
                println!(
                    "{} → {}  {:>5} files  {}  {}",
                    date(Some(e.start_at)),
                    date(Some(e.end_at)),
                    e.count,
                    e.folder_hint.unwrap_or_default(),
                    e.existing_event
                        .map(|x| format!("[{x}]"))
                        .unwrap_or_default()
                );
            }
        }
        "places" => {
            let km = rest.first().and_then(|s| s.parse().ok()).unwrap_or(2.0);
            let min = rest.get(1).and_then(|s| s.parse().ok()).unwrap_or(5);
            for p in cat.place_suggestions(km, min, false)? {
                println!(
                    "{:>9.4},{:>9.4}  {:>5} files  {} → {} {}",
                    p.lat,
                    p.lon,
                    p.count,
                    date(p.first_at),
                    date(p.last_at),
                    p.existing_place.unwrap_or_default()
                );
            }
        }
        "label" => {
            if rest.len() < 3 {
                bail!("label <kind> <name> <query>");
            }
            let kind = LabelKind::parse(&rest[0])
                .ok_or_else(|| anyhow::anyhow!("kind must be person, place or event"))?;
            let l = cat.ensure_label(kind, &rest[1])?;
            let n = cat.assign_query(&rest[2..].join(" "), l.id)?;
            println!("labelled {n} files as {} \"{}\"", kind.as_str(), l.name);
        }
        "labels" => {
            for l in cat.labels(None)? {
                let born = l
                    .birth_date
                    .map(|b| format!("  born {b}"))
                    .unwrap_or_default();
                println!(
                    "{:>5} {:<7} {:<30} {:>6}{born}",
                    l.id,
                    l.kind.as_str(),
                    l.name,
                    l.count
                );
            }
        }
        "born" => {
            if rest.len() != 2 {
                bail!("born <person> <date>");
            }
            let l = cat.ensure_label(LabelKind::Person, &rest[0])?;
            let patch = organizer_core::labels::LabelPatch {
                birth_date: Some(rest[1].clone()),
                ..Default::default()
            };
            cat.update_label(l.id, &patch)?;
            println!(
                "{}: born {}",
                l.name,
                cat.label(l.id)?
                    .birth_date
                    .unwrap_or_else(|| "(cleared)".into())
            );
        }
        "compress" => {
            let mut o = CompressOptions::default();
            if !rest.is_empty() {
                o.query = rest.join(" ");
            }
            let r = cat.compress(&o, &cancel, &progress)?;
            println!(
                "{} files: {} replaced, {} left as they were, {} skipped, {} errors — {} → {}",
                r.processed,
                r.replaced,
                r.kept,
                r.skipped,
                r.errors.len(),
                human(r.bytes_before as i64),
                human(r.bytes_after as i64)
            );
            for e in r.errors.iter().take(20) {
                println!("  ! {e}");
            }
            cat.write_libraries()?;
        }
        "originals" => {
            let i = cat.originals_info()?;
            println!("{} replaced originals, {}", i.files, human(i.bytes as i64));
        }
        "delete-originals" => {
            let i = cat.delete_originals()?;
            println!(
                "deleted {} originals, freed {}",
                i.files,
                human(i.bytes as i64)
            );
        }
        "library" => {
            println!("library.sqlite: {} files", cat.write_libraries()?);
        }
        "show" => {
            let id: i64 = rest
                .first()
                .ok_or_else(|| anyhow::anyhow!("show <id>"))?
                .parse()?;
            println!("{}", serde_json::to_string_pretty(&cat.file(id)?)?);
        }
        "date" => {
            let (Some(id), Some(d)) = (rest.first(), rest.get(1)) else {
                bail!("date <id> <date>")
            };
            cat.update_file(
                id.parse()?,
                &organizer_core::FileUpdate {
                    date: Some(d.clone()),
                    ..Default::default()
                },
            )?;
            let f = cat.file(id.parse()?)?;
            println!(
                "{} → {}",
                f.summary.file_name,
                organizer_core::db::format_date(f.summary.taken_at, f.summary.date_prec.as_deref())
            );
        }
        "history" => {
            for h in cat.history(200)? {
                println!(
                    "{}  {:<12} {}",
                    organizer_core::db::format_date(Some(h.at), None),
                    h.action,
                    h.details.unwrap_or_default()
                );
            }
        }
        "refile-plan" => {
            let p = cat.refile_plan()?;
            println!(
                "{} files: {} to move ({} renamed), {} already in place · {} without a date, {} dated without an event",
                p.total, p.moves.len(), p.renamed, p.unchanged, p.unknown_date, p.without_event
            );
            if !p.unlabelled_folders.is_empty() {
                println!("folders whose name will only be kept as the old path (no event yet):");
                for (d, n) in &p.unlabelled_folders {
                    println!("  {n:>6}  {d}");
                }
                println!("destination folders:");
            }
            for (d, n) in &p.folders {
                println!("  {n:>6}  {d}/");
            }
            for m in p.moves.iter().take(40) {
                println!("  {}  →  {}", m.from, m.to);
            }
        }
        "refile" => {
            let r = cat.refile(&cancel, &progress)?;
            println!("{r:#?}");
            cat.write_libraries()?;
        }
        "undo-refile" => {
            let r = cat.undo_refile(&cancel, &progress)?;
            println!("{r:#?}");
            cat.write_libraries()?;
        }
        "forget-gone" => {
            let g = cat.gone_counts()?;
            println!(
                "{} deleted outside the app, {} from emptied trash, {} with labels/notes",
                g.missing, g.deleted, g.with_labels
            );
            let r = cat.forget_gone()?;
            println!("{r:#?}");
            cat.write_libraries()?;
        }
        "help" | "--help" | "-h" => println!("{HELP}"),
        other => bail!("unknown command {other}\n\n{HELP}"),
    }
    Ok(())
}
