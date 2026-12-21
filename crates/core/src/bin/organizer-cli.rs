//! Headless companion to the app: same catalog, handy for long batch jobs
//! (e.g. the very first scan of 200 GB) or scripting.

use anyhow::{bail, Result};
use organizer_core::export::ExportOptions;
use organizer_core::job::{CancelFlag, Progress};
use organizer_core::scan::ScanOptions;
use organizer_core::{Catalog, LabelKind};
use std::path::PathBuf;

pub const APP_ID: &str = "com.driveorganizer.app";

fn default_data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("ORGANIZER_DATA") {
        return d.into();
    }
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_else(|_| ".".into());
    if cfg!(target_os = "windows") {
        PathBuf::from(std::env::var("APPDATA").unwrap_or(home)).join(APP_ID)
    } else if cfg!(target_os = "macos") {
        PathBuf::from(home).join("Library/Application Support").join(APP_ID)
    } else {
        std::env::var("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(home).join(".local/share")).join(APP_ID)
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
    t.and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|d| d.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_else(|| "—".into())
}

const HELP: &str = "organizer-cli — Drive Organizer from the terminal

USAGE: organizer-cli [--data DIR] <command> [args]

  scan <folder>...            add folders and (re)scan them (incremental)
  rescan                      rescan every known folder
  stats                       catalog overview
  search <query>              e.g. search 'person:mom year:2008 has:gps'
  cleanup                     junk / duplicate summary
  trash-category <key>        move a whole cleanup category to trash (e.g. system, exact_dupes)
  trash-list <file.csv>       write trashed/deleted paths (to delete them on Drive too)
  events [gap_hours] [min]    suggested events from time clusters
  places [cell_km] [min]      suggested places from GPS clusters
  label <kind> <name> <query> label every result of a query (kind: person|place|event|tag)
  labels                      list labels
  export <dest> [query]       build the compact organised copy
  xmp <file-id>               print the XMP sidecar for a file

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
                let r = organizer_core::scan::scan_root(&cat, id, &ScanOptions::default(), &cancel, &progress)?;
                println!("{f}: {r:#?}");
            }
        }
        "rescan" => {
            for (id, r) in organizer_core::scan::scan_all(&cat, &ScanOptions::default(), &cancel, &progress)? {
                println!("root {id}: {r:#?}");
            }
        }
        "stats" => {
            let s = cat.stats()?;
            println!("{} files, {}", s.total_files, human(s.total_size));
            for k in &s.by_kind {
                println!("  {:<9} {:>8}  {:>10}", k.kind, k.count, human(k.size));
            }
            println!("media: {}  dated: {}  gps: {}  labelled: {}  exported: {}", s.media_files, s.with_date, s.with_gps, s.labelled, s.exported);
            println!("trash: {} files, {}", s.trashed_files, human(s.trashed_size));
        }
        "search" => {
            let q = rest.join(" ");
            let r = cat.search(&q, 0, 200)?;
            println!("{} results ({})", r.total, human(r.total_size));
            for f in r.items {
                println!("{:>7}  {}  {:<6} {}", f.id, date(f.taken_at), f.kind, f.rel_path);
            }
        }
        "cleanup" => {
            for c in cat.cleanup_summary()? {
                println!("{:<12} {:>7} files {:>10}   {}", c.key, c.count, human(c.size), c.title);
            }
            let sim = cat.similar_groups(6, 0, 10000)?;
            println!("{:<12} {:>7} groups of visually similar photos", "similar", sim.len());
        }
        "trash-category" => {
            let key = rest.first().map(String::as_str).unwrap_or("");
            let ids = cat.cleanup_ids(key)?;
            let r = cat.trash(&ids)?;
            println!("moved {} files ({}) to trash; {} errors", r.moved, human(r.bytes), r.errors.len());
        }
        "trash-list" => {
            let out = rest.first().map(PathBuf::from).unwrap_or_else(|| "trash-list.csv".into());
            println!("wrote {} rows to {}", cat.write_trash_list(&out)?, out.display());
        }
        "events" => {
            let gap = rest.first().and_then(|s| s.parse().ok()).unwrap_or(6.0);
            let min = rest.get(1).and_then(|s| s.parse().ok()).unwrap_or(10);
            for e in cat.event_suggestions(gap, min, false)? {
                println!("{} → {}  {:>5} files  {}  {}", date(Some(e.start_at)), date(Some(e.end_at)), e.count, e.folder_hint.unwrap_or_default(), e.existing_event.map(|x| format!("[{x}]")).unwrap_or_default());
            }
        }
        "places" => {
            let km = rest.first().and_then(|s| s.parse().ok()).unwrap_or(2.0);
            let min = rest.get(1).and_then(|s| s.parse().ok()).unwrap_or(5);
            for p in cat.place_suggestions(km, min, false)? {
                println!("{:>9.4},{:>9.4}  {:>5} files  {} → {} {}", p.lat, p.lon, p.count, date(p.first_at), date(p.last_at), p.existing_place.unwrap_or_default());
            }
        }
        "label" => {
            if rest.len() < 3 {
                bail!("label <kind> <name> <query>");
            }
            let kind = LabelKind::parse(&rest[0]).ok_or_else(|| anyhow::anyhow!("kind must be person, place, event or tag"))?;
            let l = cat.ensure_label(kind, &rest[1])?;
            let n = cat.assign_query(&rest[2..].join(" "), l.id)?;
            println!("labelled {n} files as {} \"{}\"", kind.as_str(), l.name);
        }
        "labels" => {
            for l in cat.labels(None)? {
                println!("{:>5} {:<7} {:<30} {:>6}", l.id, l.kind.as_str(), l.name, l.count);
            }
        }
        "export" => {
            let dest = rest.first().cloned().unwrap_or_default();
            let mut o = ExportOptions { dest, ..Default::default() };
            if rest.len() > 1 {
                o.query = rest[1..].join(" ");
            }
            let r = cat.export(&o, &cancel, &progress)?;
            println!(
                "{} files: {} compressed, {} copied, {} skipped, {} errors — {} → {}",
                r.files, r.compressed, r.copied, r.skipped, r.errors.len(), human(r.bytes_in as i64), human(r.bytes_out as i64)
            );
            for e in r.errors.iter().take(20) {
                println!("  ! {e}");
            }
        }
        "xmp" => {
            let id: i64 = rest.first().and_then(|s| s.parse().ok()).unwrap_or(0);
            println!("{}", cat.xmp_for(id)?);
        }
        "help" | "--help" | "-h" => println!("{HELP}"),
        other => bail!("unknown command {other}\n\n{HELP}"),
    }
    Ok(())
}
