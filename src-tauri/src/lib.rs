//! JBJ desktop shell: settings (saved JSON), native menu bar (IT/EN), settings and guide windows,
//! PDF analysis and the processing job (resample, remove, write the new PDF).

mod menu;
pub mod eula;
pub mod licence;
mod licence_keys;
mod tray;
pub mod disk;
pub mod hotfolder;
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

/// Locks a mutex even if a thread panicked while holding it: the data behind these locks
/// (settings, job slot, menu flags, log file, tile cache) stays usable, so one failed job
/// never makes every later command panic on a poisoned lock.
pub(crate) trait LockExt<T> {
    fn locked(&self) -> std::sync::MutexGuard<'_, T>;
}

impl<T> LockExt<T> for Mutex<T> {
    fn locked(&self) -> std::sync::MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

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

/// The hot folder engine and whether the user asked to quit (Quit menu, ⌘Q, Dock / taskbar):
/// without it, closing the main window with hot folders active only hides JBJ.
pub struct HotState {
    engine: hotfolder::HotEngine,
    explicit_quit: AtomicBool,
}

/// True when at least one hot folder is switched on and points somewhere: JBJ keeps running.
/// Never before the licence agreement is accepted.
fn hot_folders_active(app: &AppHandle) -> bool {
    eula_ok(app) && app.try_state::<AppState>().is_some_and(|s| s.settings.locked().hot_folders.iter().any(|h| h.enabled && !h.path.trim().is_empty()))
}

/// Whether the current licence agreement is accepted (see [`eula`]).
pub struct EulaState(AtomicBool);

fn eula_ok(app: &AppHandle) -> bool {
    app.try_state::<EulaState>().is_some_and(|e| e.0.load(Ordering::Relaxed))
}

fn eula_path(app: &AppHandle) -> PathBuf {
    settings_path(app).with_file_name(eula::FILE_NAME)
}

/// The installed licences and the gate of every PDF job (see [`licence`]).
pub struct LicenceState(Arc<licence::LicenceStore>);

fn licence_store(app: &AppHandle) -> Arc<licence::LicenceStore> {
    app.state::<LicenceState>().0.clone()
}

#[tauri::command]
fn get_licence_status(app: AppHandle) -> licence::LicenceStatus {
    licence_store(&app).status()
}

/// This computer's code (Settings › Licence), read off the main thread: it asks the system.
#[tauri::command]
async fn get_machine_code(app: AppHandle) -> Option<String> {
    let store = licence_store(&app);
    tauri::async_runtime::spawn_blocking(move || store.machine_code()).await.ok().flatten()
}

/// After a licence is installed: the hot folders look again at once, every window and the
/// status icon follow.
fn licence_changed(app: &AppHandle) -> licence::LicenceStatus {
    let status = licence_store(app).status();
    if let Some(hot) = app.try_state::<HotState>() {
        hot.engine.wake();
    }
    let _ = app.emit("licence-changed", &status);
    status
}

/// Installs a licence pasted as text. Errors: "malformed" | "signature" | "newer" |
/// "inconsistent" | "write: …".
#[tauri::command]
async fn install_licence_text(app: AppHandle, text: String) -> Result<licence::LicenceStatus, String> {
    let info = licence_store(&app).install(&text)?;
    log::Log::open(log_dir(&app).as_deref(), false).line(&format!(
        "licence {} ({}) installed: {} {}, from {} to {}",
        info.id,
        info.kind,
        info.licensee.name,
        info.licensee.vat,
        info.valid_from,
        info.valid_until.as_deref().unwrap_or("no end")
    ));
    Ok(licence_changed(&app))
}

/// Installs a licence from a `.jbjlic` file (chosen in a dialog or dropped on the window).
#[tauri::command]
async fn install_licence_file(app: AppHandle, path: String) -> Result<licence::LicenceStatus, String> {
    let meta = std::fs::metadata(&path).map_err(|e| format!("read: {e}"))?;
    if meta.len() > jbj_licence::MAX_LEN as u64 {
        return Err("malformed".into());
    }
    let text = std::fs::read_to_string(&path).map_err(|_| "malformed".to_string())?;
    install_licence_text(app, text).await
}

/// The hot folders the engine may watch: none until the licence agreement is accepted.
fn hot_folders_for<'a>(app: &AppHandle, s: &'a Settings) -> &'a [settings::HotFolder] {
    if eula_ok(app) { &s.hot_folders } else { &[] }
}

/// Opens the licence agreement window (or focuses it). Before acceptance it asks to accept or
/// decline; afterwards it only shows the text.
fn show_eula(app: &AppHandle) -> tauri::Result<()> {
    if let Some(win) = app.get_webview_window("eula") {
        win.show()?;
        win.unminimize()?;
        win.set_focus()?;
        return Ok(());
    }
    let lang = current(app).effective_language();
    WebviewWindowBuilder::new(app, "eula", WebviewUrl::App("eula.html".into()))
        .title(menu::tr(lang, "eula_title"))
        .inner_size(760.0, 640.0)
        .min_inner_size(560.0, 440.0)
        .minimizable(!eula_ok(app))
        .center()
        .focused(true)
        .build()?;
    Ok(())
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct EulaStatus {
    version: &'static str,
    accepted: bool,
    acceptance: Option<eula::Acceptance>,
}

#[tauri::command]
fn get_eula_status(app: AppHandle) -> EulaStatus {
    let acceptance = eula::read(&eula_path(&app));
    EulaStatus { version: eula::VERSION, accepted: eula_ok(&app), acceptance }
}

/// The user accepted the agreement and approved the listed clauses: recorded, then JBJ starts
/// (hot folders included) and the main window appears.
#[tauri::command]
async fn accept_eula(app: AppHandle, language: String, clauses_approved: bool) -> Result<(), String> {
    if !clauses_approved {
        return Err("clauses".into());
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    eula::record(&eula_path(&app), &language, now).map_err(|e| format!("cannot save the acceptance: {e}"))?;
    app.state::<EulaState>().0.store(true, Ordering::Relaxed);
    log::Log::open(log_dir(&app).as_deref(), false).line(&format!("licence agreement {} accepted ({language})", eula::VERSION));
    let s = current(&app);
    if let Some(hot) = app.try_state::<HotState>() {
        hot.engine.configure(&s.hot_folders, s.effective_language());
    }
    let handle = app.clone();
    app.run_on_main_thread(move || {
        update_tray(&handle);
        show_main(&handle);
        if let Some(w) = handle.get_webview_window("eula") {
            let _ = w.destroy();
        }
    })
    .map_err(|e| e.to_string())
}

/// The user declined the agreement: JBJ quits without processing anything.
#[tauri::command]
fn decline_eula(app: AppHandle) {
    log::Log::open(log_dir(&app).as_deref(), false).line(&format!("licence agreement {} declined: quit", eula::VERSION));
    app.exit(0);
}

#[tauri::command]
async fn open_eula(app: AppHandle) -> Result<(), String> {
    show_eula(&app).map_err(|e| e.to_string())
}

/// Copyright shown in the About panel, the startup window and Settings › General.
pub const COPYRIGHT: &str = "© 2026 Alberto Galloni. All rights reserved.";

/// When the startup window appeared: it stays at least [`SPLASH_MIN`] (to be read) and at
/// most [`SPLASH_MAX`] (if the main window never reports ready, it is shown anyway).
pub struct Splash(std::time::Instant);
const SPLASH_MIN: std::time::Duration = std::time::Duration::from_millis(1800);
const SPLASH_MAX: std::time::Duration = std::time::Duration::from_secs(12);

/// Main thread: shows the main window and closes the startup window. Only while the startup
/// window exists, so a late call never brings back a window the user has closed.
fn finish_splash(app: &AppHandle) {
    let Some(splash) = app.get_webview_window("splash") else { return };
    show_main(app);
    let _ = splash.destroy();
}

fn finish_splash_after(app: &AppHandle, wait: std::time::Duration) {
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(wait);
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || finish_splash(&handle));
    });
}

/// The main window has drawn its first frame: the startup window closes (after its minimum time).
#[tauri::command]
fn app_ready(app: AppHandle) {
    let shown = app.try_state::<Splash>().map(|s| s.0.elapsed()).unwrap_or(SPLASH_MIN);
    finish_splash_after(&app, SPLASH_MIN.saturating_sub(shown));
}

/// Shows the main window again (hidden or minimized while hot folders work). Before the
/// licence agreement is accepted it shows the agreement instead.
fn show_main(app: &AppHandle) {
    if !eula_ok(app) {
        let _ = show_eula(app);
        return;
    }
    // macOS: back in the Dock and the app switcher (it left them when the window was closed)
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

/// The status icon while at least one hot folder is on (see [`tray`]): built again only when
/// it appears, disappears or the language changes; its menu follows the engine state.
fn update_tray(app: &AppHandle) {
    let want = hot_folders_active(app).then(|| current(app).effective_language());
    if let Err(e) = tray::set_visible(app, want) {
        log::Log::open(log_dir(app).as_deref(), false).line(&format!("status icon not available: {e}"));
    }
}

/// Quit: the hot folder PDF in progress is cancelled (its source back in IN, temporary files
/// removed) and the watcher stops. Safe to call more than once.
fn quit_cleanup(app: &AppHandle) {
    if let Some(hot) = app.try_state::<HotState>() {
        hot.explicit_quit.store(true, Ordering::Relaxed);
        if !hot.engine.shutdown(std::time::Duration::from_secs(20)) {
            log::Log::open(log_dir(app).as_deref(), false).line("hot folder: the job did not stop in time at quit");
        }
    }
}

/// Generation counter + cancel flag for the active background PDF analysis.
#[derive(Default)]
pub struct AnalysisState(Mutex<(u64, Option<Arc<AtomicBool>>)>);

/// Enabled/disabled state of dynamic menu bar actions pushed by the main window.
#[derive(Default)]
pub struct MenuState(Mutex<menu::MenuFlags>);

fn cancel_active_analysis(app: &AppHandle) -> (u64, Arc<AtomicBool>) {
    let handle = app.state::<AnalysisState>();
    let mut state = handle.0.locked();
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
    let mut state = handle.0.locked();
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
    app.state::<AppState>().settings.locked().clone()
}

fn apply_menu(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let handle = app.state::<MenuState>();
    let flags = *handle.0.locked();
    let m = menu::build_with_state(app, settings, flags).map_err(|e| e.to_string())?;
    app.set_menu(m).map(|_| ()).map_err(|e| e.to_string())
}

/// Reads the current settings, builds the next ones with `f` and commits them, all under the
/// write lock.
fn update(app: &AppHandle, f: impl FnOnce(&Settings) -> Result<Settings, String>) -> Result<Settings, String> {
    let state = app.state::<AppState>();
    let _w = state.write.locked();
    let next = f(&current(app))?;
    commit(app, next)
}

/// Stores, saves to disk, refreshes the menu and tells every window (callers hold the write lock).
fn commit(app: &AppHandle, next: Settings) -> Result<Settings, String> {
    let state = app.state::<AppState>();
    next.save(&state.path).map_err(|e| format!("cannot save settings: {e}"))?;
    *state.settings.locked() = next.clone();
    if let Some(hot) = app.try_state::<HotState>() {
        hot.engine.configure(hot_folders_for(app, &next), next.effective_language());
    }
    update_tray(app);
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
        let mut cur = handle.0.locked();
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
    app.state::<JobState>().0.locked().running.is_some()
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
    let mut state = handle.0.locked();
    if state.0 == gen_id {
        state.1 = None;
    }
    res
}

/// Processes the PDF and writes `output`. Resolves with the summary; errors are
/// "cancelled", "busy" or "<code>: <detail>" (codes: encrypted, noPages, open, unreadablePage, image, tooLarge, rewrite, write, sameFile, noSpace).
#[tauri::command]
async fn start_job(app: AppHandle, path: String, output: String, job_id: u64) -> Result<job::Summary, String> {
    if !eula_ok(&app) {
        return Err("eula".into());
    }
    // the licence gate: checked once, when the job starts (a started job always finishes)
    let permit = licence_store(&app).authorize().map_err(|r| r.code().to_string())?;
    let cancel = Arc::new(AtomicBool::new(false));
    let tmp = job::temp_path(std::path::Path::new(&output));
    // registered and its settings taken under the settings write lock: a processing change
    // saved at the same moment lands either before (used) or after (refused as jobRunning)
    let s = {
        let app_state = app.state::<AppState>();
        let _w = app_state.write.locked();
        let state = app.state::<JobState>();
        let mut slot = state.0.locked();
        if slot.running.is_some() {
            return Err("busy".into());
        }
        // one PDF at a time in the whole app: a hot folder job holds the slot
        app.state::<HotState>().engine.begin_manual().map_err(String::from)?;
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
        if let Some(l) = permit.log_line() {
            log.line(l);
        }
        let last = Mutex::new((std::time::Instant::now(), ""));
        let progress = move |p: job::Progress| {
            let mut l = last.locked();
            // throttle, but never skip a phase change or the end of a phase
            if l.1 != p.phase || p.done == p.total || l.0.elapsed().as_millis() > 60 {
                *l = (std::time::Instant::now(), p.phase);
                let _ = emitter.emit_to("main", "job-progress", &p);
            }
        };
        let r = job::run(job::JobInput { input: path.into(), output: output.into(), settings: &s, copy_if_unchanged: false }, &cancel, &log, &progress);
        if let Err(e) = &r {
            log.line(&format!("JOB stopped: {e}"));
        }
        r.map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r);
    app.state::<JobState>().0.locked().running = None;
    app.state::<HotState>().engine.end_manual();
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
    let mut slot = state.0.locked();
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
    app.state::<AppState>().load_issue.locked().take()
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

/// Opens a folder or a file (a hot folder `.log`) with the system app.
#[tauri::command]
fn open_path(app: AppHandle, path: String) -> Result<(), String> {
    app.opener().open_path(path, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn get_hotfolder_snapshot(app: AppHandle) -> hotfolder::HotFolderSnapshot {
    app.state::<HotState>().engine.snapshot()
}

/// Pause: the PDF in progress completes, the queue waits.
#[tauri::command]
fn set_hotfolders_paused(app: AppHandle, paused: bool) -> hotfolder::HotFolderSnapshot {
    app.state::<HotState>().engine.set_paused(paused)
}

/// Cancels the hot folder PDF in progress (back to IN) and pauses the queue.
#[tauri::command]
fn stop_hotfolder_job(app: AppHandle) -> hotfolder::HotFolderSnapshot {
    app.state::<HotState>().engine.stop_job()
}

#[tauri::command]
fn clear_hotfolder_history(app: AppHandle) -> hotfolder::HotFolderSnapshot {
    app.state::<HotState>().engine.clear_history()
}

/// Creates IN, OUT, DONE, WARNING, ERROR in the chosen root and checks it can be written.
/// Errors: "missing: <detail>", "notWritable: <detail>".
#[tauri::command]
async fn ensure_hotfolder_dirs(app: AppHandle, path: String) -> Result<(), String> {
    let r = tauri::async_runtime::spawn_blocking(move || hotfolder::ensure_dirs(std::path::Path::new(path.trim()))).await.map_err(|e| e.to_string())?;
    if let Some(hot) = app.try_state::<HotState>() {
        hot.engine.wake();
    }
    r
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
        .manage(Splash(std::time::Instant::now()))
        .setup(|app| {
            finish_splash_after(app.handle(), SPLASH_MAX);
            let path = settings_path(app.handle());
            let (loaded, load_issue) = Settings::load_checked(&path);
            if let Some(issue) = &load_issue {
                log::Log::open(log_dir(app.handle()).as_deref(), false).line(&format!("settings file {}: {issue:?}", path.display()));
            }
            apply_menu(app.handle(), &loaded).map_err(std::io::Error::other)?;
            clean_stale_temp(app.handle());
            let state_app = app.handle().clone();
            let progress_app = app.handle().clone();
            let progress_posted: Mutex<Option<std::time::Instant>> = Mutex::new(None);
            let config_dir = settings_path(app.handle()).parent().map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
            let store = Arc::new(licence::LicenceStore::open(&config_dir));
            app.manage(LicenceState(store.clone()));
            let gate = hotfolder::Authorizer(Arc::new(move || store.authorize()));
            let engine = hotfolder::HotEngine::new(
                hotfolder::HotOptions { log_dir: log_dir(app.handle()), ..hotfolder::HotOptions::new(gate) },
                hotfolder::HotEvents {
                    // the status icon menu is updated on the main thread without waiting for
                    // it: the engine thread never blocks on the UI (quit waits for that thread)
                    on_state: Box::new(move |snap| {
                        let _ = state_app.emit("hotfolder-state", snap);
                        let (app, snap) = (state_app.clone(), snap.clone());
                        let _ = state_app.run_on_main_thread(move || tray::on_state(&app, &snap));
                    }),
                    on_progress: Box::new(move |p| {
                        let _ = progress_app.emit("hotfolder-progress", p);
                        let now = std::time::Instant::now();
                        let mut last = progress_posted.lock().unwrap_or_else(|e| e.into_inner());
                        if last.is_none_or(|t| now.duration_since(t) >= tray::PROGRESS_EVERY) {
                            *last = Some(now);
                            let (app, p) = (progress_app.clone(), p.clone());
                            let _ = progress_app.run_on_main_thread(move || tray::on_progress(&app, &p));
                        }
                    }),
                },
            );
            app.manage(EulaState(AtomicBool::new(eula::accepted(&eula_path(app.handle())))));
            engine.configure(hot_folders_for(app.handle(), &loaded), loaded.effective_language());
            app.manage(AppState { settings: Mutex::new(loaded), write: Mutex::new(()), path, load_issue: Mutex::new(load_issue) });
            engine.start();
            app.manage(HotState { engine, explicit_quit: AtomicBool::new(false) });
            app.manage(tray::TrayState::default());
            update_tray(app.handle());
            Ok(())
        })
        .on_menu_event(|app, event| {
            let id = event.id().as_ref();
            let result: Result<(), String> = match id {
                "help" => show_guide(app, None).map_err(|e| e.to_string()),
                "eula" => show_eula(app).map_err(|e| e.to_string()),
                "licence" => show_settings(app, Some("licence".into())).map_err(|e| e.to_string()),
                "settings" => show_settings(app, None).map_err(|e| e.to_string()),
                "manage_printers" => show_settings(app, Some("printers".into())).map_err(|e| e.to_string()),
                "clear_recent" => clear_recent(app),
                "quit" => {
                    quit_cleanup(app);
                    app.exit(0);
                    Ok(())
                }
                "show_main" => {
                    show_main(app);
                    Ok(())
                }
                tray::PAUSE | tray::RESUME => {
                    app.state::<HotState>().engine.set_paused(id == tray::PAUSE);
                    Ok(())
                }
                tray::STOP => {
                    app.state::<HotState>().engine.stop_job();
                    Ok(())
                }
                o if o.starts_with(tray::OPEN_PREFIX) => tray::open_folder(app, o),
                v if v == "view_hotfolders" || v.starts_with(tray::VIEW_PREFIX) => {
                    show_main(app);
                    app.emit_to("main", "menu", "view_hotfolders").map_err(|e| e.to_string())
                }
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
        .on_window_event(|window, event| {
            // closing the main window with hot folders active keeps JBJ working in the Dock /
            // taskbar; the other windows (settings, guide) close normally
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                // closing the agreement before accepting it means declining it
                if window.label() == "eula" && !eula_ok(app) {
                    api.prevent_close();
                    log::Log::open(log_dir(app).as_deref(), false).line("licence agreement window closed without accepting: quit");
                    app.exit(0);
                    return;
                }
                let quitting = app.try_state::<HotState>().is_some_and(|h| h.explicit_quit.load(Ordering::Relaxed));
                if window.label() == "main" && !quitting && hot_folders_active(app) {
                    api.prevent_close();
                    let tray_shown = app.try_state::<tray::TrayState>().is_some_and(|t| t.is_shown());
                    if cfg!(target_os = "linux") || !tray_shown {
                        // Linux: not every desktop shows status icons, so the window stays reachable
                        // in the taskbar; same anywhere the icon could not be created
                        let _ = window.minimize();
                    } else {
                        // macOS and Windows: the status icon holds JBJ; macOS also leaves the Dock
                        let _ = window.hide();
                        #[cfg(target_os = "macos")]
                        let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
                    }
                    log::Log::open(log_dir(app).as_deref(), false).line("main window closed: JBJ keeps watching the hot folders until Quit");
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            app_ready,
            get_eula_status,
            get_licence_status,
            get_machine_code,
            install_licence_text,
            install_licence_file,
            accept_eula,
            decline_eula,
            open_eula,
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
            free_output_path,
            open_path,
            get_hotfolder_snapshot,
            set_hotfolders_paused,
            stop_hotfolder_job,
            clear_hotfolder_history,
            ensure_hotfolder_dirs
        ])
        .build(tauri::generate_context!())
        .expect("error while running JBJ")
        .run(|app, event| match event {
            // Quit from the menu, ⌘Q, the Dock or the taskbar, or the last window closed
            tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit => quit_cleanup(app),
            // macOS: click on the Dock icon while the window is hidden
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => show_main(app),
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use super::LockExt;
    use std::sync::{Arc, Mutex};

    #[test]
    fn a_panic_while_locked_does_not_poison_later_commands() {
        let m = Arc::new(Mutex::new(1));
        let m2 = m.clone();
        let _ = std::thread::spawn(move || {
            let _g = m2.locked();
            panic!("job failed while holding the lock");
        })
        .join();
        assert!(m.is_poisoned());
        *m.locked() += 1;
        assert_eq!(*m.locked(), 2);
    }
}
