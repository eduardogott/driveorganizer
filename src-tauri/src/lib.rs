//! Tauri shell: exposes organizer-core to the web UI as commands.
//! Quick operations share one catalog connection; long jobs (scan, export)
//! run on a worker thread with their own connection and stream progress events.

use organizer_core::cleanup::{CleanupCategory, DupGroup, ForgetReport, GoneCounts, TrashReport};
use organizer_core::cluster::{EventSuggestion, PlaceSuggestion};
use organizer_core::compress::{CompressOptions, OriginalsInfo};
use organizer_core::db::FolderInfo;
use organizer_core::job::{CancelFlag, Progress};
use organizer_core::labels::LabelPatch;
use organizer_core::scan::ScanOptions;
use organizer_core::search::SearchResult;
use organizer_core::{Catalog, FileDetail, FileSummary, FileUpdate, Label, LabelKind, Root, Stats};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, State};

struct AppState {
    cat: Mutex<Catalog>,
    data_dir: PathBuf,
    cancel: CancelFlag,
    job: Mutex<Option<String>>,
}

type Res<T> = Result<T, String>;

fn err<E: std::fmt::Display>(e: E) -> String {
    format!("{e:#}")
}

macro_rules! with_cat {
    ($state:expr, |$c:ident| $body:expr) => {{
        let $c = $state.cat.lock().map_err(err)?;
        #[allow(clippy::redundant_closure_call)]
        (|| -> anyhow::Result<_> { $body })().map_err(err)
    }};
}

fn kind(s: &str) -> Res<LabelKind> {
    LabelKind::parse(s).ok_or_else(|| format!("unknown label kind {s}"))
}

fn allow_dir(app: &AppHandle, p: &str) {
    let _ = app.asset_protocol_scope().allow_directory(p, true);
}

// ---------------- info ----------------

#[derive(Serialize)]
struct AppInfo {
    version: &'static str,
    data_dir: String,
    ffmpeg: bool,
    ffprobe: bool,
    job: Option<String>,
}

#[tauri::command]
fn app_info(state: State<AppState>) -> Res<AppInfo> {
    Ok(AppInfo {
        version: env!("CARGO_PKG_VERSION"),
        data_dir: state.data_dir.to_string_lossy().to_string(),
        ffmpeg: organizer_core::thumbs::has_ffmpeg(),
        ffprobe: organizer_core::meta::has_ffprobe(),
        job: state.job.lock().map_err(err)?.clone(),
    })
}

#[tauri::command]
fn stats(state: State<AppState>) -> Res<Stats> {
    with_cat!(state, |c| c.stats())
}

// ---------------- roots & scanning ----------------

#[tauri::command]
fn roots(state: State<AppState>) -> Res<Vec<Root>> {
    with_cat!(state, |c| c.roots())
}

#[tauri::command]
fn add_root(app: AppHandle, state: State<AppState>, path: String) -> Res<i64> {
    let id = with_cat!(state, |c| c.add_root(&PathBuf::from(&path)))?;
    if let Ok(r) = with_cat!(state, |c| c.root_path(id)) {
        allow_dir(&app, &r.to_string_lossy());
    }
    Ok(id)
}

#[tauri::command]
fn remove_root(state: State<AppState>, id: i64) -> Res<()> {
    with_cat!(state, |c| c.remove_root(id))
}

/// Start a background job; only one at a time.
fn spawn_job<F, R>(app: AppHandle, name: &str, f: F) -> Res<()>
where
    F: FnOnce(&Catalog, &CancelFlag, &(dyn Fn(Progress) + Sync)) -> anyhow::Result<R>
        + Send
        + 'static,
    R: Serialize + Send + 'static,
{
    let state = app.state::<AppState>();
    {
        let mut job = state.job.lock().map_err(err)?;
        if let Some(j) = job.as_ref() {
            return Err(format!("another job is running ({j}) — wait or cancel it"));
        }
        *job = Some(name.to_string());
    }
    state.cancel.reset();
    let cat = with_cat!(state, |c| c.reopen())?;
    let cancel = state.cancel.clone();
    let name = name.to_string();
    std::thread::spawn(move || {
        let emitter = app.clone();
        let last = Mutex::new(std::time::Instant::now() - std::time::Duration::from_secs(1));
        let progress = move |p: Progress| {
            // throttle UI updates to ~10/s, but always deliver the last one
            let mut l = last.lock().unwrap();
            if p.phase == "done" || l.elapsed().as_millis() > 100 {
                *l = std::time::Instant::now();
                let _ = emitter.emit("job-progress", &p);
            }
        };
        let result = f(&cat, &cancel, &progress);
        let state = app.state::<AppState>();
        if let Ok(mut j) = state.job.lock() {
            *j = None;
        }
        let payload = match result {
            Ok(r) => serde_json::json!({ "job": name, "ok": true, "result": r }),
            Err(e) => serde_json::json!({ "job": name, "ok": false, "error": format!("{e:#}") }),
        };
        let _ = app.emit("job-finished", payload);
    });
    Ok(())
}

#[tauri::command]
fn start_scan(app: AppHandle, root_id: Option<i64>, options: Option<ScanOptions>) -> Res<()> {
    let opts = options.unwrap_or_default();
    spawn_job(app, "scan", move |cat, cancel, progress| {
        let r = match root_id {
            Some(id) => vec![(
                id,
                organizer_core::scan::scan_root(cat, id, &opts, cancel, progress)?,
            )],
            None => organizer_core::scan::scan_all(cat, &opts, cancel, progress)?,
        };
        cat.write_libraries()?;
        Ok(r)
    })
}

#[tauri::command]
fn cancel_job(state: State<AppState>) {
    state.cancel.cancel();
}

// ---------------- library ----------------

#[tauri::command]
fn search(state: State<AppState>, query: String, offset: i64, limit: i64) -> Res<SearchResult> {
    with_cat!(state, |c| c.search(&query, offset, limit))
}

#[tauri::command]
fn search_ids(state: State<AppState>, query: String) -> Res<Vec<i64>> {
    with_cat!(state, |c| c.search_ids(&query))
}

#[tauri::command]
fn file_detail(state: State<AppState>, id: i64) -> Res<FileDetail> {
    with_cat!(state, |c| c.file(id))
}

#[tauri::command]
fn update_files(state: State<AppState>, ids: Vec<i64>, update: FileUpdate) -> Res<()> {
    with_cat!(state, |c| ids
        .iter()
        .try_for_each(|id| c.update_file(*id, &update)))
}

#[tauri::command]
fn folders(state: State<AppState>, root_id: Option<i64>, filter: String) -> Res<Vec<FolderInfo>> {
    with_cat!(state, |c| c.folders(root_id, &filter, 5000))
}

// ---------------- labels ----------------

#[tauri::command]
fn labels(state: State<AppState>, kind: Option<String>) -> Res<Vec<Label>> {
    let k = match kind {
        Some(k) => Some(self::kind(&k)?),
        None => None,
    };
    with_cat!(state, |c| c.labels(k))
}

#[tauri::command]
fn ensure_label(state: State<AppState>, kind: String, name: String) -> Res<Label> {
    let k = self::kind(&kind)?;
    with_cat!(state, |c| c.ensure_label(k, &name))
}

#[tauri::command]
fn update_label(state: State<AppState>, id: i64, patch: LabelPatch) -> Res<Label> {
    with_cat!(state, |c| c.update_label(id, &patch))
}

#[tauri::command]
fn delete_label(state: State<AppState>, id: i64) -> Res<()> {
    with_cat!(state, |c| c.delete_label(id))
}

#[tauri::command]
fn merge_labels(state: State<AppState>, from: i64, into: i64) -> Res<()> {
    with_cat!(state, |c| c.merge_labels(from, into))
}

#[tauri::command]
fn assign(state: State<AppState>, file_ids: Vec<i64>, label_id: i64) -> Res<usize> {
    with_cat!(state, |c| c.assign(&file_ids, label_id, "manual"))
}

#[tauri::command]
fn unassign(state: State<AppState>, file_ids: Vec<i64>, label_id: i64) -> Res<usize> {
    with_cat!(state, |c| c.unassign(&file_ids, label_id))
}

/// Create the label if needed, then attach it to the files.
#[tauri::command]
fn assign_new(
    state: State<AppState>,
    file_ids: Vec<i64>,
    kind: String,
    name: String,
) -> Res<Label> {
    let k = self::kind(&kind)?;
    with_cat!(state, |c| {
        let l = c.ensure_label(k, &name)?;
        c.assign(&file_ids, l.id, "manual")?;
        c.label(l.id)
    })
}

#[tauri::command]
fn assign_query(state: State<AppState>, query: String, kind: String, name: String) -> Res<usize> {
    let k = self::kind(&kind)?;
    with_cat!(state, |c| {
        let l = c.ensure_label(k, &name)?;
        c.assign_query(&query, l.id)
    })
}

#[tauri::command]
fn assign_folder(
    state: State<AppState>,
    root_id: i64,
    dir: String,
    recursive: bool,
    kind: String,
    name: String,
) -> Res<usize> {
    let k = self::kind(&kind)?;
    with_cat!(state, |c| {
        let l = c.ensure_label(k, &name)?;
        c.assign_folder(root_id, &dir, recursive, l.id)
    })
}

// ---------------- cleanup ----------------

#[tauri::command]
fn cleanup_summary(state: State<AppState>) -> Res<Vec<CleanupCategory>> {
    with_cat!(state, |c| c.cleanup_summary())
}

#[tauri::command]
fn cleanup_list(
    state: State<AppState>,
    key: String,
    offset: i64,
    limit: i64,
) -> Res<Vec<FileSummary>> {
    with_cat!(state, |c| c.cleanup_list(&key, offset, limit))
}

#[tauri::command]
fn trash_category(state: State<AppState>, key: String) -> Res<TrashReport> {
    with_cat!(state, |c| {
        let ids = c.cleanup_ids(&key)?;
        c.trash(&ids)
    })
}

#[tauri::command]
fn exact_dupes(state: State<AppState>, offset: i64, limit: i64) -> Res<Vec<DupGroup>> {
    with_cat!(state, |c| c.exact_duplicate_groups(offset, limit))
}

#[tauri::command]
fn similar_groups(
    state: State<AppState>,
    max_distance: u32,
    offset: usize,
    limit: usize,
) -> Res<Vec<DupGroup>> {
    with_cat!(state, |c| c.similar_groups(max_distance, offset, limit))
}

#[tauri::command]
fn trash(state: State<AppState>, ids: Vec<i64>) -> Res<TrashReport> {
    with_cat!(state, |c| c.trash(&ids))
}

#[tauri::command]
fn restore(state: State<AppState>, ids: Vec<i64>) -> Res<TrashReport> {
    with_cat!(state, |c| c.restore(&ids))
}

#[tauri::command]
fn empty_trash(state: State<AppState>) -> Res<TrashReport> {
    with_cat!(state, |c| c.empty_trash())
}

#[tauri::command]
fn gone_counts(state: State<AppState>) -> Res<GoneCounts> {
    with_cat!(state, |c| c.gone_counts())
}

#[tauri::command]
fn forget_gone(state: State<AppState>) -> Res<ForgetReport> {
    with_cat!(state, |c| c.forget_gone())
}

// ---------------- suggestions ----------------

#[tauri::command]
fn event_suggestions(
    state: State<AppState>,
    gap_hours: f64,
    min_files: usize,
    only_unlabelled: bool,
) -> Res<Vec<EventSuggestion>> {
    with_cat!(state, |c| c.event_suggestions(
        gap_hours,
        min_files,
        only_unlabelled
    ))
}

#[tauri::command]
fn name_event(state: State<AppState>, start_at: i64, end_at: i64, name: String) -> Res<usize> {
    with_cat!(state, |c| {
        let l = c.ensure_label(LabelKind::Event, &name)?;
        c.assign_time_range(start_at, end_at, l.id)
    })
}

#[tauri::command]
fn place_suggestions(
    state: State<AppState>,
    cell_km: f64,
    min_files: usize,
    only_unlabelled: bool,
) -> Res<Vec<PlaceSuggestion>> {
    with_cat!(state, |c| c.place_suggestions(
        cell_km,
        min_files,
        only_unlabelled
    ))
}

#[tauri::command]
fn name_place(
    state: State<AppState>,
    min_lat: f64,
    max_lat: f64,
    min_lon: f64,
    max_lon: f64,
    name: String,
) -> Res<usize> {
    with_cat!(state, |c| {
        let l = c.ensure_label(LabelKind::Place, &name)?;
        c.assign_gps_box(min_lat, max_lat, min_lon, max_lon, l.id)
    })
}

#[tauri::command]
fn apply_places(state: State<AppState>, radius_km: f64) -> Res<usize> {
    with_cat!(state, |c| c.apply_places_by_gps(radius_km))
}

// ---------------- compression ----------------

#[tauri::command]
fn compress_options(state: State<AppState>) -> Res<CompressOptions> {
    let saved = with_cat!(state, |c| c.setting("compress_options"))?;
    Ok(saved
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default())
}

/// (files, bytes) that a compression run with this query would look at.
#[tauri::command]
fn compress_preview(state: State<AppState>, query: String) -> Res<(i64, i64)> {
    with_cat!(state, |c| c.compress_preview(&query))
}

#[tauri::command]
fn start_compress(app: AppHandle, state: State<AppState>, options: CompressOptions) -> Res<()> {
    with_cat!(state, |c| c.set_setting(
        "compress_options",
        &serde_json::to_string(&options).unwrap_or_default()
    ))?;
    spawn_job(app, "compress", move |cat, cancel, progress| {
        let r = cat.compress(&options, cancel, progress)?;
        cat.write_libraries()?;
        Ok(r)
    })
}

#[tauri::command]
fn originals_info(state: State<AppState>) -> Res<OriginalsInfo> {
    with_cat!(state, |c| c.originals_info())
}

#[tauri::command]
fn delete_originals(state: State<AppState>) -> Res<OriginalsInfo> {
    with_cat!(state, |c| c.delete_originals())
}

/// Rewrite library.sqlite at the top of every library folder.
#[tauri::command]
fn write_library(state: State<AppState>) -> Res<usize> {
    with_cat!(state, |c| c.write_libraries())
}

#[tauri::command]
fn map_points(state: State<AppState>, query: String) -> Res<organizer_core::map::MapData> {
    with_cat!(state, |c| c.map_points(&query))
}

/// `lat`/`lon` both null removes the location.
#[tauri::command]
fn set_location(
    state: State<AppState>,
    ids: Vec<i64>,
    lat: Option<f64>,
    lon: Option<f64>,
) -> Res<usize> {
    with_cat!(state, |c| c.set_location(&ids, lat.zip(lon)))
}

/// Where re-filing would move files. Only a summary and a sample of moves
/// are sent (the full list can be tens of thousands of rows).
#[tauri::command]
fn refile_plan(state: State<AppState>) -> Res<serde_json::Value> {
    let p = with_cat!(state, |c| c.refile_plan())?;
    let last = with_cat!(state, |c| c.last_refile())?;
    Ok(serde_json::json!({
        "total": p.total, "moving": p.moves.len(), "unchanged": p.unchanged, "renamed": p.renamed,
        "unknown_date": p.unknown_date, "without_event": p.without_event,
        "folders": p.folders, "unlabelled_folders": p.unlabelled_folders,
        "sample": p.moves.iter().take(300).collect::<Vec<_>>(),
        "last": last,
    }))
}

#[tauri::command]
fn start_refile(app: AppHandle) -> Res<()> {
    spawn_job(app, "refile", move |cat, cancel, progress| {
        let r = cat.refile(cancel, progress)?;
        cat.write_libraries()?;
        Ok(r)
    })
}

#[tauri::command]
fn undo_refile(app: AppHandle) -> Res<()> {
    spawn_job(app, "refile-undo", move |cat, cancel, progress| {
        let r = cat.undo_refile(cancel, progress)?;
        cat.write_libraries()?;
        Ok(r)
    })
}

#[tauri::command]
fn recent_labels(state: State<AppState>, kind: String, limit: i64) -> Res<Vec<Label>> {
    let k = LabelKind::parse(&kind).ok_or_else(|| format!("unknown kind {kind}"))?;
    with_cat!(state, |c| c.recent_labels(k, limit))
}

#[tauri::command]
fn history(state: State<AppState>, limit: i64) -> Res<Vec<organizer_core::HistoryEntry>> {
    with_cat!(state, |c| c.history(limit))
}

#[tauri::command]
fn shift_dates(state: State<AppState>, ids: Vec<i64>, seconds: i64) -> Res<usize> {
    with_cat!(state, |c| c.shift_dates(&ids, seconds))
}

// ---------------- OS ----------------

#[tauri::command]
fn reveal(path: String) -> Res<()> {
    tauri_plugin_opener::reveal_item_in_dir(path).map_err(err)
}

#[tauri::command]
fn open_path(path: String) -> Res<()> {
    tauri_plugin_opener::open_path(path, None::<&str>).map_err(err)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let data_dir = match std::env::var("ORGANIZER_DATA") {
                Ok(d) => PathBuf::from(d),
                Err(_) => app.path().app_data_dir()?,
            };
            let cat = Catalog::open_dir(&data_dir)?;
            // let the webview load thumbnails and originals
            let scope = app.asset_protocol_scope();
            let _ = scope.allow_directory(&cat.thumbs_dir, true);
            for r in cat.roots()? {
                let _ = scope.allow_directory(&r.path, true);
            }
            app.manage(AppState {
                cat: Mutex::new(cat),
                data_dir,
                cancel: CancelFlag::new(),
                job: Mutex::new(None),
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            // keep library.sqlite in step with the labels when the app is closed
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                if let Some(state) = window.try_state::<AppState>() {
                    if let Ok(c) = state.cat.lock() {
                        let _ = c.write_libraries();
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            stats,
            roots,
            add_root,
            remove_root,
            start_scan,
            cancel_job,
            search,
            search_ids,
            file_detail,
            update_files,
            shift_dates,
            folders,
            labels,
            ensure_label,
            update_label,
            delete_label,
            merge_labels,
            assign,
            unassign,
            assign_new,
            assign_query,
            assign_folder,
            cleanup_summary,
            cleanup_list,
            trash_category,
            exact_dupes,
            similar_groups,
            recent_labels,
            gone_counts,
            forget_gone,
            refile_plan,
            start_refile,
            undo_refile,
            history,
            trash,
            restore,
            empty_trash,
            event_suggestions,
            name_event,
            place_suggestions,
            name_place,
            apply_places,
            compress_options,
            compress_preview,
            start_compress,
            originals_info,
            delete_originals,
            write_library,
            reveal,
            open_path,
            map_points,
            set_location
        ])
        .run(tauri::generate_context!())
        .expect("error while running Drive Organizer");
}
