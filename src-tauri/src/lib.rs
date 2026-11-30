//! JBJ desktop shell: settings (saved JSON), native menu bar (IT/EN), settings and guide windows,
//! PDF analysis and the processing job (resample, remove, write the new PDF).

mod menu;
pub mod disk;
pub mod imaging;
pub mod job;
pub mod log;
pub mod memory;
pub mod pdf;
pub mod settings;

use settings::Settings;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;

/// The job in progress (None when idle) and a Stop that arrived before it was registered.
#[derive(Default)]
pub struct JobState(Mutex<JobSlot>);

#[derive(Default)]
pub struct JobSlot {
    /// Id given by the main window, cancel flag, temporary file of the save.
    running: Option<(u64, Arc<AtomicBool>, std::path::PathBuf)>,
    /// `cancel_job` for an id not started yet: the window awaits a listener before invoking
    /// `start_job`, and a Stop in that gap must not be lost.
    early_cancel: Option<u64>,
}

/// Generation counter + cancel flag for the active background PDF analysis.
#[derive(Default)]
pub struct AnalysisState(Mutex<(u64, Option<Arc<AtomicBool>>)>);

/// Enabled/disabled state of dynamic menu bar actions pushed by the main window.
#[derive(Default)]
pub struct MenuState(Mutex<menu::MenuFlags>);

fn cancel_active_analysis(app: &AppHandle) -> (u64, Arc<AtomicBool>) {
    let handle = app.state::<AnalysisState>();
    let mut state = handle.0.lock().unwrap();
    if let Some(prev) = state.1.take() {
        prev.store(true, Ordering::Relaxed);
    }
    state.0 += 1;
    let flag = Arc::new(AtomicBool::new(false));
    state.1 = Some(flag.clone());
    (state.0, flag)
}

fn stop_active_analysis(app: &AppHandle) {
    let handle = app.state::<AnalysisState>();
    let mut state = handle.0.lock().unwrap();
    if let Some(prev) = state.1.take() {
        prev.store(true, Ordering::Relaxed);
    }
}

fn log_dir(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_log_dir().ok()
}

/// Current settings and the file they are saved to.
pub struct AppState {
    settings: Mutex<Settings>,
    /// Held across read → merge → save → store, so two windows saving at once never lose a change.
    write: Mutex<()>,
    path: PathBuf,
    /// What the settings file lost at startup, until the main window has shown it.
    load_issue: Mutex<Option<settings::LoadIssue>>,
}

fn settings_path(app: &AppHandle) -> PathBuf {
    app.path()
        .app_config_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("jbj"))
        .join(settings::FILE_NAME)
}

fn current(app: &AppHandle) -> Settings {
    app.state::<AppState>().settings.lock().unwrap().clone()
}

fn apply_menu(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let handle = app.state::<MenuState>();
    let flags = *handle.0.lock().unwrap();
    let m = menu::build_with_state(app, settings, flags).map_err(|e| e.to_string())?;
    app.set_menu(m).map(|_| ()).map_err(|e| e.to_string())
}

/// Reads the current settings, builds the next ones with `f` and commits them, all under the
/// write lock.
fn update(app: &AppHandle, f: impl FnOnce(&Settings) -> Result<Settings, String>) -> Result<Settings, String> {
    let state = app.state::<AppState>();
    let _w = state.write.lock().unwrap();
    let next = f(&current(app))?;
    commit(app, next)
}

/// Stores, saves to disk, refreshes the menu and tells every window (callers hold the write lock).
fn commit(app: &AppHandle, next: Settings) -> Result<Settings, String> {
    let state = app.state::<AppState>();
    next.save(&state.path).map_err(|e| format!("cannot save settings: {e}"))?;
    *state.settings.lock().unwrap() = next.clone();
    apply_menu(app, &next)?;
    app.emit("settings-changed", &next).map_err(|e| e.to_string())?;
    Ok(next)
}

/// Updates the enabled state of File/Printer menu items when the UI state changes.
#[tauri::command]
fn set_ui_state(app: AppHandle, can_open: bool, can_save_as: bool, can_start: bool, can_stop: bool) -> Result<(), String> {
    let next = menu::MenuFlags { can_open, can_save_as, can_start, can_stop };
    {
        let handle = app.state::<MenuState>();
        let mut cur = handle.0.lock().unwrap();
        if *cur == next {
            return Ok(());
        }
        *cur = next;
    }
    let s = current(&app);
    let m = menu::build_with_state(&app, &s, next).map_err(|e| e.to_string())?;
    app.set_menu(m).map(|_| ()).map_err(|e| e.to_string())
}

/// Opens the Settings window (or focuses it), showing `pane` if given.
fn show_settings(app: &AppHandle, pane: Option<String>) -> tauri::Result<()> {
    if let Some(win) = app.get_webview_window("settings") {
        if let Some(p) = pane {
            app.emit_to("settings", "settings-pane", p)?;
        }
        win.unminimize()?;
        win.set_focus()?;
        return Ok(());
    }
    let url = match pane {
        Some(p) => format!("settings.html?pane={p}"),
        None => "settings.html".to_string(),
    };
    let lang = current(app).effective_language();
    WebviewWindowBuilder::new(app, "settings", WebviewUrl::App(url.into()))
        .title(menu::tr(lang, "settings_title"))
        .inner_size(660.0, 470.0)
        .resizable(false)
        .minimizable(false)
        .maximizable(false)
        .center()
        .build()?;
    Ok(())
}

/// Opens the guide window (or focuses it), at `section` (a heading anchor) if given.
fn show_guide(app: &AppHandle, section: Option<String>) -> tauri::Result<()> {
    // anchors are letters, digits and hyphens: anything else is ignored
    let section = section.filter(|s| s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    if let Some(win) = app.get_webview_window("guide") {
        if let Some(s) = section {
            app.emit_to("guide", "guide-section", s)?;
        }
        win.unminimize()?;
        win.set_focus()?;
        return Ok(());
    }
    let url = match section {
        Some(s) => format!("guide.html?section={s}"),
        None => "guide.html".to_string(),
    };
    let lang = current(app).effective_language();
    WebviewWindowBuilder::new(app, "guide", WebviewUrl::App(url.into()))
        .title(menu::tr(lang, "guide_title"))
        .inner_size(1000.0, 720.0)
        .min_inner_size(640.0, 420.0)
        .center()
        .build()?;
    Ok(())
}

#[tauri::command]
async fn open_guide(app: AppHandle, section: Option<String>) -> Result<(), String> {
    show_guide(&app, section).map_err(|e| e.to_string())
}

#[tauri::command]
async fn open_settings(app: AppHandle, pane: Option<String>) -> Result<(), String> {
    show_settings(&app, pane).map_err(|e| e.to_string())
}

#[tauri::command]
fn get_settings(app: AppHandle) -> Settings {
    current(&app)
}

/// Saves only the keys present in `patch`; returns the saved (validated) settings.
#[tauri::command]
async fn save_settings(app: AppHandle, patch: serde_json::Value) -> Result<Settings, String> {
    update(&app, |cur| {
        let next = cur.merged(&patch)?;
        if job_running(&app) && cur.changes_processing(&next) {
            return Err("jobRunning".into());
        }
        Ok(next)
    })
}

fn job_running(app: &AppHandle) -> bool {
    app.state::<JobState>().0.lock().unwrap().running.is_some()
}

/// Whether a job is running (the Settings window asks when it opens; later it follows `job-running`).
#[tauri::command]
fn is_job_running(app: AppHandle) -> bool {
    job_running(&app)
}

/// Restores the default processing options and printers (keeps language and last folder).
#[tauri::command]
async fn reset_settings(app: AppHandle) -> Result<Settings, String> {
    update(&app, |cur| {
        let next = cur.reset();
        if job_running(&app) && cur.changes_processing(&next) {
            return Err("jobRunning".into());
        }
        Ok(next)
    })
}

/// The language the UI should use ("it" | "en"), resolving "follow the system".
#[tauri::command]
fn effective_language(app: AppHandle) -> &'static str {
    current(&app).effective_language()
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Analysis {
    path: String,
    file_size: u64,
    printer: settings::Printer,
    scan: pdf::scan::ScanResult,
}

#[derive(Clone, serde::Serialize)]
struct ScanProgress {
    page: u32,
    total: u32,
}

/// Reads the PDF and decides what to do with each image (nothing is written).
/// Errors are short codes the UI translates: "encrypted", "noPages", "cancelled", "unreadablePage: …", "tooLarge: …", "open: …".
#[tauri::command]
async fn analyze_pdf(app: AppHandle, path: String) -> Result<Analysis, String> {
    let (gen_id, cancel) = cancel_active_analysis(&app);
    let s = current(&app);
    let opts = pdf::scan::ScanOptions::from_settings(&s);
    let printer = s.printers[s.selected_printer].clone();
    let progress_app = app.clone();
    let cancel_bg = cancel.clone();
    let res = tauri::async_runtime::spawn_blocking(move || {
        if cancel_bg.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let file_size = std::fs::metadata(&path).map(|m| m.len()).map_err(|e| format!("open: {e}"))?;
        let doc = pdf::scan::load(std::path::Path::new(&path)).map_err(|e| e.to_string())?;
        if cancel_bg.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let mut last_emit = std::time::Instant::now();
        let scan = pdf::scan::scan_cancellable(&doc, &opts, &cancel_bg, |page, total| {
            if !cancel_bg.load(Ordering::Relaxed) && (page == total || last_emit.elapsed().as_millis() > 80) {
                last_emit = std::time::Instant::now();
                let _ = progress_app.emit_to("main", "scan-progress", ScanProgress { page, total });
            }
        })
        .map_err(|e| e.to_string())?;
        Ok(Analysis { path, file_size, printer, scan })
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r);
    let handle = app.state::<AnalysisState>();
    let mut state = handle.0.lock().unwrap();
    if state.0 == gen_id {
        state.1 = None;
    }
    res
}

/// Processes the PDF and writes `output`. Resolves with the summary; errors are
/// "cancelled", "busy" or "<code>: <detail>" (codes: encrypted, noPages, open, unreadablePage, image, tooLarge, rewrite, write, sameFile, noSpace).
#[tauri::command]
async fn start_job(app: AppHandle, path: String, output: String, job_id: u64) -> Result<job::Summary, String> {
    let cancel = Arc::new(AtomicBool::new(false));
    let tmp = job::temp_path(std::path::Path::new(&output));
    // registered and its settings taken under the settings write lock: a processing change
    // saved at the same moment lands either before (used) or after (refused as jobRunning)
    let s = {
        let app_state = app.state::<AppState>();
        let _w = app_state.write.lock().unwrap();
        let state = app.state::<JobState>();
        let mut slot = state.0.lock().unwrap();
        if slot.running.is_some() {
            return Err("busy".into());
        }
        if slot.early_cancel.take() == Some(job_id) {
            cancel.store(true, Ordering::Relaxed);
        }
        slot.running = Some((job_id, cancel.clone(), tmp.clone()));
        current(&app)
    };
    // if JBJ quits or crashes while saving, the next start removes the temporary file
    mark_temp(&app, Some(&tmp));
    let _ = app.emit("job-running", true);
    stop_active_analysis(&app);
    let dir = log_dir(&app);
    let emitter = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let log = log::Log::open(dir.as_deref(), s.debug);
        let last = Mutex::new((std::time::Instant::now(), ""));
        let progress = move |p: job::Progress| {
            let mut l = last.lock().unwrap();
            // throttle, but never skip a phase change or the end of a phase
            if l.1 != p.phase || p.done == p.total || l.0.elapsed().as_millis() > 60 {
                *l = (std::time::Instant::now(), p.phase);
                let _ = emitter.emit_to("main", "job-progress", &p);
            }
        };
        let r = job::run(job::JobInput { input: path.into(), output: output.into(), settings: &s }, &cancel, &log, &progress);
        if let Err(e) = &r {
            log.line(&format!("JOB stopped: {e}"));
        }
        r.map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r);
    app.state::<JobState>().0.lock().unwrap().running = None;
    mark_temp(&app, None);
    let _ = app.emit("job-running", false);
    result
}

/// File naming the temporary PDF of the job in progress (removed when the job ends).
fn temp_marker(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path().app_config_dir().ok().map(|d| d.join("pending-save.txt"))
}

fn mark_temp(app: &AppHandle, tmp: Option<&std::path::Path>) {
    let Some(marker) = temp_marker(app) else { return };
    match tmp {
        Some(t) => {
            if let Some(dir) = marker.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&marker, t.to_string_lossy().as_bytes());
        }
        None => {
            let _ = std::fs::remove_file(&marker);
        }
    }
}

/// At startup: the temporary PDF of a job that never ended (JBJ quit or crashed while saving).
fn clean_stale_temp(app: &AppHandle) {
    let Some(marker) = temp_marker(app) else { return };
    if let Ok(text) = std::fs::read_to_string(&marker) {
        let tmp = std::path::PathBuf::from(text.trim());
        // only a file JBJ names (`<output>.jbjtmp`)
        if tmp.extension().is_some_and(|e| e == "jbjtmp") && tmp.is_file() {
            let _ = std::fs::remove_file(&tmp);
            log::Log::open(log_dir(app).as_deref(), false).line(&format!("removed the temporary file of an unfinished job: {}", tmp.display()));
        }
        let _ = std::fs::remove_file(&marker);
    }
}

/// Asks the running job to stop (it stops before writing anything).
#[tauri::command]
fn cancel_job(app: AppHandle, job_id: u64) {
    let state = app.state::<JobState>();
    let mut slot = state.0.lock().unwrap();
    match slot.running.as_ref() {
        Some((id, flag, _)) if *id == job_id => flag.store(true, Ordering::Relaxed),
        // not registered yet: `start_job` with this id starts already cancelled
        None => slot.early_cancel = Some(job_id),
        Some(_) => {}
    }
}

/// What the settings file lost at startup (shown once: later calls get None).
#[tauri::command]
fn take_settings_issue(app: AppHandle) -> Option<settings::LoadIssue> {
    app.state::<AppState>().load_issue.lock().unwrap().take()
}

/// True if something already exists at `path` (the automatic output name).
#[tauri::command]
fn output_exists(path: String) -> bool {
    std::path::Path::new(&path).exists()
}

/// `path`, or the first free `name (2).pdf`, `name (3).pdf`… next to it.
#[tauri::command]
fn free_output_path(path: String) -> String {
    disk::free_output_path(std::path::Path::new(&path)).display().to_string()
}

/// Shows a file or folder in the Finder / Explorer.
#[tauri::command]
fn reveal(app: AppHandle, path: String) -> Result<(), String> {
    app.opener().reveal_item_in_dir(&path).map_err(|e| e.to_string())
}

/// Shows the job log in the Finder (creating an empty one if needed).
#[tauri::command]
fn reveal_log(app: AppHandle) -> Result<(), String> {
    let dir = log_dir(&app).ok_or("no log folder")?;
    let lg = log::Log::open(Some(&dir), false);
    let path = lg.path.clone().ok_or("the log folder cannot be written")?;
    drop(lg);
    app.opener().reveal_item_in_dir(&path).map_err(|e| e.to_string())
}

fn select_printer(app: &AppHandle, index: usize) -> Result<Settings, String> {
    update(app, |cur| cur.merged(&serde_json::json!({ "selectedPrinter": index })))
}

fn clear_recent(app: &AppHandle) -> Result<(), String> {
    update(app, |cur| cur.merged(&serde_json::json!({ "recentFiles": [] }))).map(|_| ())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(JobState::default())
        .manage(AnalysisState::default())
        .manage(MenuState::default())
        .setup(|app| {
            let path = settings_path(app.handle());
            let (loaded, load_issue) = Settings::load_checked(&path);
            if let Some(issue) = &load_issue {
                log::Log::open(log_dir(app.handle()).as_deref(), false).line(&format!("settings file {}: {issue:?}", path.display()));
            }
            apply_menu(app.handle(), &loaded).map_err(std::io::Error::other)?;
            clean_stale_temp(app.handle());
            app.manage(AppState { settings: Mutex::new(loaded), write: Mutex::new(()), path, load_issue: Mutex::new(load_issue) });
            Ok(())
        })
        .on_menu_event(|app, event| {
            let id = event.id().as_ref();
            let result: Result<(), String> = match id {
                "help" => show_guide(app, None).map_err(|e| e.to_string()),
                "settings" => show_settings(app, None).map_err(|e| e.to_string()),
                "manage_printers" => show_settings(app, Some("printers".into())).map_err(|e| e.to_string()),
                "clear_recent" => clear_recent(app),
                r if r.starts_with("recent:") => match r[7..].parse::<usize>() {
                    Ok(i) => match current(app).recent_files.get(i).cloned() {
                        Some(path) => app.emit_to("main", "open-recent", path).map_err(|e| e.to_string()),
                        None => Ok(()),
                    },
                    Err(_) => Ok(()),
                },
                p if p.starts_with("printer:") => match p[8..].parse::<usize>() {
                    Ok(i) => select_printer(app, i).map(|_| ()),
                    Err(_) => Ok(()),
                },
                other => app.emit_to("main", "menu", other.to_string()).map_err(|e| e.to_string()),
            };
            if let Err(e) = result {
                eprintln!("menu action {id} failed: {e}");
            }
        })
        .invoke_handler(tauri::generate_handler![
            open_guide,
            open_settings,
            get_settings,
            save_settings,
            reset_settings,
            is_job_running,
            effective_language,
            set_ui_state,
            analyze_pdf,
            start_job,
            cancel_job,
            reveal,
            reveal_log,
            take_settings_issue,
            output_exists,
            free_output_path
        ])
        .run(tauri::generate_context!())
        .expect("error while running JBJ");
}
