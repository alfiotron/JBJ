//! Status icon (macOS menu bar, Windows notification area, Linux panel) while hot folders are
//! on. Its menu shows what the queue is doing (PDF in progress with its percentage, PDFs
//! waiting, folder problems), pauses / resumes the queue, stops the PDF in progress and opens
//! the subfolders of each hot folder; then Show JBJ and Quit.
//!
//! The menu is built from the engine snapshot: [`plan`] (pure, tested) decides the rows,
//! [`render`] turns them into native items. Engine events arrive on its threads and are posted
//! to the main thread without waiting, so a quit that waits for the job never deadlocks with a
//! menu update. The percentage only changes the text of the status row (at most once a second),
//! so an open menu updates in place instead of being rebuilt.

use crate::hotfolder::{HotFolderSnapshot, HotFolderStatus, HotProgress};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Manager, Wry};

pub const TRAY_ID: &str = "jbj-tray";
/// Menu ids handled by the app's menu handler.
pub const PAUSE: &str = "tray_pause";
pub const RESUME: &str = "tray_resume";
pub const STOP: &str = "tray_stop";
pub const VIEW_PREFIX: &str = "tray_view:";
pub const OPEN_PREFIX: &str = "tray_open:";
/// Subfolders listed for each hot folder, in the order of the Hot Folder view.
pub const SUBFOLDERS: [&str; 5] = ["IN", "OUT", "WARNING", "ERROR", "DONE"];
/// Least time between two percentage updates of the status row.
pub const PROGRESS_EVERY: Duration = Duration::from_secs(1);
const NAME_MAX: usize = 40;

/// What the status icon shows now.
#[derive(Default)]
pub struct TrayState(Mutex<Shown>);

#[derive(Default)]
struct Shown {
    /// Language of the icon on screen (None = no icon).
    lang: Option<&'static str>,
    /// Rows of the menu on screen: rebuilt only when they change.
    plan: Option<Plan>,
    /// The status row, whose text follows the percentage.
    status: Option<MenuItem<Wry>>,
    percent: Option<f64>,
    last_progress: Option<Instant>,
}

impl TrayState {
    pub fn is_shown(&self) -> bool {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).lang.is_some()
    }
}

// ───────────────────────────── rows of the menu (pure) ─────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub en: bool,
    /// Folder id and file name of the PDF in progress.
    pub active: Option<(String, String)>,
    /// Status row without the percentage.
    pub status: String,
    pub queue: Option<String>,
    /// One row per switched-on hot folder with a problem (click: the Hot Folder view).
    pub problems: Vec<String>,
    pub paused: bool,
    /// "Stop «file»" while a hot folder PDF is in progress.
    pub stop: Option<String>,
    pub folders: Vec<FolderRows>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FolderRows {
    pub id: String,
    pub name: String,
    /// False when the root is missing or not chosen: its subfolders cannot be opened.
    pub reachable: bool,
    /// (subfolder, label with its PDF count).
    pub items: Vec<(&'static str, String)>,
}

fn short(name: &str) -> String {
    if name.chars().count() <= NAME_MAX {
        name.to_string()
    } else {
        format!("{}…", name.chars().take(NAME_MAX - 1).collect::<String>())
    }
}

fn problem_text(en: bool, code: &str) -> &'static str {
    match (code, en) {
        ("noPath", false) => "Nessuna cartella scelta",
        ("noPath", true) => "No folder chosen",
        ("missing", false) => "Cartella non trovata",
        ("missing", true) => "Folder not found",
        ("notWritable", false) => "Cartella non scrivibile",
        ("notWritable", true) => "Folder not writable",
        ("overlap", false) => "Cartella in conflitto",
        ("overlap", true) => "Folder in conflict",
        (_, false) => "Cartella non disponibile",
        (_, true) => "Folder not available",
    }
}

fn folder_rows(f: &HotFolderStatus) -> FolderRows {
    let c = &f.counts;
    let counts = [c.in_, c.out, c.warning, c.error, c.done];
    FolderRows {
        id: f.id.clone(),
        name: short(&f.name),
        reachable: !matches!(f.problem.as_deref(), Some("missing" | "noPath")),
        items: SUBFOLDERS.iter().zip(counts).map(|(s, n)| (*s, format!("{s} ({n})"))).collect(),
    }
}

pub fn plan(snap: &HotFolderSnapshot, en: bool) -> Plan {
    let t = |it: &str, eng: &str| if en { eng.to_string() } else { it.to_string() };
    let active = snap.active.as_ref().map(|a| (a.folder_id.clone(), a.file.clone()));
    let licence = snap.licence_blocked.as_deref().map(|code| match code {
        "licenceExpired" => t("Licenza scaduta: elaborazione sospesa", "Licence expired: processing suspended"),
        "licenceNotYet" => t("Licenza non ancora valida: elaborazione sospesa", "Licence not valid yet: processing suspended"),
        "licenceUpdatesEnded" => t("Versione non coperta dalla licenza: elaborazione sospesa", "Version not covered by the licence: processing suspended"),
        "licenceOtherMachine" => t("Licenza di un altro computer: elaborazione sospesa", "Licence for another computer: processing suspended"),
        _ => t("Nessuna licenza: elaborazione sospesa", "No licence: processing suspended"),
    });
    let status = match (&snap.active, snap.paused, snap.manual_running) {
        (Some(a), _, _) => format!("{}: {}", t("In lavorazione", "Processing"), short(&a.file)),
        (None, _, _) if licence.is_some() => licence.unwrap_or_default(),
        (None, true, _) => t("Coda in pausa", "Queue paused"),
        (None, false, true) => t("In attesa del lavoro manuale", "Waiting for the manual job"),
        (None, false, false) => t("Nessun PDF in lavorazione", "No PDF being processed"),
    };
    let queue = match snap.queue.len() {
        0 => None,
        1 => Some(t("In coda: 1 PDF", "Queued: 1 PDF")),
        n => Some(format!("{}: {n} PDF", t("In coda", "Queued"))),
    };
    let on: Vec<&HotFolderStatus> = snap.folders.iter().filter(|f| f.enabled).collect();
    let problems = on
        .iter()
        .filter_map(|f| f.problem.as_deref().map(|p| format!("⚠︎ {}: {}", short(&f.name), problem_text(en, p))))
        .collect();
    let stop = snap.active.as_ref().map(|a| if en { format!("Stop “{}”", short(&a.file)) } else { format!("Interrompi «{}»", short(&a.file)) });
    let folders = on.iter().filter(|f| !f.path.trim().is_empty()).map(|f| folder_rows(f)).collect();
    Plan { en, active, status, queue, problems, paused: snap.paused, stop, folders }
}

/// The status row with the percentage of the PDF in progress, when known.
pub fn status_text(plan: &Plan, percent: Option<f64>) -> String {
    match (&plan.active, percent) {
        (Some(_), Some(p)) => {
            let p = p.clamp(0.0, 100.0).floor();
            if plan.en { format!("{} · {p:.0}%", plan.status) } else { format!("{} · {p:.0} %", plan.status) }
        }
        _ => plan.status.clone(),
    }
}

/// Splits `tray_open:<folder id>:<subfolder>` (the id may contain ':').
pub fn parse_open(id: &str) -> Option<(&str, &str)> {
    let rest = id.strip_prefix(OPEN_PREFIX)?;
    let (folder, sub) = rest.rsplit_once(':')?;
    SUBFOLDERS.contains(&sub).then_some((folder, sub))
}

// ───────────────────────────── native menu ─────────────────────────────

fn render(app: &AppHandle, plan: &Plan, percent: Option<f64>) -> tauri::Result<(Menu<Wry>, MenuItem<Wry>)> {
    let en = plan.en;
    let menu = Menu::new(app)?;
    let status = MenuItem::new(app, status_text(plan, percent), false, None::<&str>)?;
    menu.append(&status)?;
    if let Some(q) = &plan.queue {
        menu.append(&MenuItem::new(app, q, false, None::<&str>)?)?;
    }
    for (i, p) in plan.problems.iter().enumerate() {
        menu.append(&MenuItem::with_id(app, format!("{VIEW_PREFIX}{i}"), p, true, None::<&str>)?)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    let (pause_id, pause_text) = match (plan.paused, en) {
        (true, false) => (RESUME, "Riprendi coda"),
        (true, true) => (RESUME, "Resume queue"),
        (false, false) => (PAUSE, "Pausa coda"),
        (false, true) => (PAUSE, "Pause queue"),
    };
    menu.append(&MenuItem::with_id(app, pause_id, pause_text, true, None::<&str>)?)?;
    let stop_text = plan.stop.clone().unwrap_or_else(|| if en { "Stop the PDF in progress".into() } else { "Interrompi il PDF in corso".into() });
    menu.append(&MenuItem::with_id(app, STOP, stop_text, plan.stop.is_some(), None::<&str>)?)?;
    if !plan.folders.is_empty() {
        menu.append(&PredefinedMenuItem::separator(app)?)?;
        let open = Submenu::new(app, if en { "Open folder" } else { "Apri cartella" }, true)?;
        for f in &plan.folders {
            let sub = Submenu::new(app, &f.name, f.reachable)?;
            for (dir, label) in &f.items {
                sub.append(&MenuItem::with_id(app, format!("{OPEN_PREFIX}{}:{dir}", f.id), label, f.reachable, None::<&str>)?)?;
            }
            open.append(&sub)?;
        }
        menu.append(&open)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    // same ids as the menu bar: the app's menu handler shows the window or quits
    menu.append(&MenuItem::with_id(app, "show_main", if en { "Show JBJ" } else { "Mostra JBJ" }, true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "quit", if en { "Quit JBJ" } else { "Esci da JBJ" }, true, None::<&str>)?)?;
    Ok((menu, status))
}

fn tooltip(plan: &Plan, percent: Option<f64>) -> String {
    format!("JBJ: {}", status_text(plan, percent))
}

fn snapshot(app: &AppHandle) -> HotFolderSnapshot {
    app.try_state::<crate::HotState>().map(|h| h.engine.snapshot()).unwrap_or_default()
}

/// Shows, hides or translates the icon (`want` = language, None = no icon).
pub fn set_visible(app: &AppHandle, want: Option<&'static str>) -> tauri::Result<()> {
    let Some(state) = app.try_state::<TrayState>() else { return Ok(()) };
    let mut shown = state.0.lock().unwrap_or_else(|p| p.into_inner());
    if shown.lang == want {
        return Ok(());
    }
    let _ = app.remove_tray_by_id(TRAY_ID);
    *shown = Shown::default();
    let Some(lang) = want else { return Ok(()) };
    use tauri::tray::{MouseButton, TrayIconBuilder, TrayIconEvent};
    let snap = snapshot(app);
    let plan = plan(&snap, lang == "en");
    let percent = snap.active.as_ref().map(|a| a.percent);
    let (menu, status) = render(app, &plan, percent)?;
    // macOS: a monochrome template the system tints for light and dark menu bars
    let icon = if cfg!(target_os = "macos") {
        tauri::image::Image::from_bytes(include_bytes!("../icons/tray-template.png"))?
    } else {
        app.default_window_icon().cloned().ok_or_else(|| tauri::Error::AssetNotFound("window icon".into()))?
    };
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .icon_as_template(cfg!(target_os = "macos"))
        .tooltip(tooltip(&plan, percent))
        .menu(&menu)
        // Windows: left button opens the window (double-click), right button the menu;
        // macOS menu bar items and Linux panels open their menu on click
        .show_menu_on_left_click(!cfg!(target_os = "windows"))
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::DoubleClick { button: MouseButton::Left, .. } = event {
                crate::show_main(tray.app_handle());
            }
        })
        .build(app)?;
    *shown = Shown { lang: Some(lang), plan: Some(plan), status: Some(status), percent, last_progress: None };
    Ok(())
}

/// New engine state (main thread): rebuilds the menu when its rows changed.
pub fn on_state(app: &AppHandle, snap: &HotFolderSnapshot) {
    let Some(state) = app.try_state::<TrayState>() else { return };
    let mut shown = state.0.lock().unwrap_or_else(|p| p.into_inner());
    let Some(lang) = shown.lang else { return };
    let next = plan(snap, lang == "en");
    let percent = snap.active.as_ref().map(|a| a.percent);
    if shown.plan.as_ref() == Some(&next) {
        return;
    }
    let Some(tray) = app.tray_by_id(TRAY_ID) else { return };
    match render(app, &next, percent) {
        Ok((menu, status)) => {
            let _ = tray.set_menu(Some(menu));
            let _ = tray.set_tooltip(Some(tooltip(&next, percent)));
            shown.status = Some(status);
            shown.percent = percent;
            shown.plan = Some(next);
        }
        Err(e) => crate::log::Log::open(crate::log_dir(app).as_deref(), false).line(&format!("status icon menu not updated: {e}")),
    }
}

/// Percentage of the PDF in progress (main thread): only the text of the status row changes.
pub fn on_progress(app: &AppHandle, p: &HotProgress) {
    let Some(state) = app.try_state::<TrayState>() else { return };
    let mut shown = state.0.lock().unwrap_or_else(|p| p.into_inner());
    let Some(plan) = shown.plan.clone() else { return };
    if plan.active.as_ref() != Some(&(p.folder_id.clone(), p.file.clone())) {
        return;
    }
    let now = Instant::now();
    if shown.last_progress.is_some_and(|t| now.duration_since(t) < PROGRESS_EVERY) {
        return;
    }
    shown.last_progress = Some(now);
    shown.percent = Some(p.percent);
    let text = status_text(&plan, Some(p.percent));
    if let Some(item) = &shown.status {
        let _ = item.set_text(&text);
    }
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_tooltip(Some(tooltip(&plan, Some(p.percent))));
    }
}

/// Opens a subfolder of a hot folder (`tray_open:<id>:<subfolder>`) in the Finder / Explorer.
pub fn open_folder(app: &AppHandle, id: &str) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let Some((folder, sub)) = parse_open(id) else { return Ok(()) };
    let root = crate::current(app).hot_folders.iter().find(|h| h.id == folder).map(|h| h.path.trim().to_string());
    match root {
        Some(root) if !root.is_empty() => {
            let dir = std::path::Path::new(&root).join(sub);
            app.opener().open_path(dir.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotfolder::{ActiveHotJob, HotCounts, QueuedHotFile};

    fn folder(id: &str, name: &str, enabled: bool, problem: Option<&str>) -> HotFolderStatus {
        HotFolderStatus {
            id: id.into(),
            name: name.into(),
            enabled,
            path: format!("/hot/{id}"),
            counts: HotCounts { in_: 2, out: 5, done: 9, warning: 1, error: 0 },
            problem: problem.map(String::from),
        }
    }

    fn active(file: &str) -> ActiveHotJob {
        ActiveHotJob { folder_id: "a".into(), folder_name: "Indigo".into(), file: file.into(), started_at: 0, phase: "resample".into(), done: 1, total: 4, percent: 42.7, conformance: false }
    }

    #[test]
    fn idle_paused_and_manual_states() {
        let mut s = HotFolderSnapshot { folders: vec![folder("a", "Indigo", true, None)], ..Default::default() };
        assert_eq!(plan(&s, false).status, "Nessun PDF in lavorazione");
        assert_eq!(plan(&s, true).status, "No PDF being processed");
        s.manual_running = true;
        assert_eq!(plan(&s, false).status, "In attesa del lavoro manuale");
        s.paused = true;
        let p = plan(&s, false);
        assert_eq!(p.status, "Coda in pausa");
        assert!(p.paused && p.stop.is_none() && p.queue.is_none());
    }

    #[test]
    fn active_job_queue_and_percentage() {
        let s = HotFolderSnapshot {
            active: Some(active("Libro.pdf")),
            queue: vec![QueuedHotFile { seq: 1, folder_id: "a".into(), folder_name: "Indigo".into(), file: "B.pdf".into(), since: 0 }; 3],
            folders: vec![folder("a", "Indigo", true, None)],
            ..Default::default()
        };
        let it = plan(&s, false);
        assert_eq!(status_text(&it, Some(42.7)), "In lavorazione: Libro.pdf · 42 %");
        assert_eq!(it.queue.as_deref(), Some("In coda: 3 PDF"));
        assert_eq!(it.stop.as_deref(), Some("Interrompi «Libro.pdf»"));
        let en = plan(&s, true);
        assert_eq!(status_text(&en, Some(100.4)), "Processing: Libro.pdf · 100%");
        assert_eq!(en.stop.as_deref(), Some("Stop “Libro.pdf”"));
        // the percentage never changes the rows: the menu is not rebuilt for it
        let mut later = s.clone();
        later.active.as_mut().unwrap().percent = 80.0;
        assert_eq!(plan(&later, false), it);
    }

    #[test]
    fn problems_and_folders_only_for_switched_on_hot_folders() {
        let s = HotFolderSnapshot {
            folders: vec![folder("a", "Indigo", true, Some("missing")), folder("b", "Nuvera", false, Some("notWritable")), folder("c", "Océ", true, None)],
            ..Default::default()
        };
        let p = plan(&s, false);
        assert_eq!(p.problems, vec!["⚠︎ Indigo: Cartella non trovata".to_string()]);
        assert_eq!(p.folders.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["a", "c"]);
        assert!(!p.folders[0].reachable && p.folders[1].reachable);
        let labels: Vec<&str> = p.folders[1].items.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(labels, ["IN (2)", "OUT (5)", "WARNING (1)", "ERROR (0)", "DONE (9)"]);
    }

    #[test]
    fn licence_block_is_the_status() {
        let s = HotFolderSnapshot { licence_blocked: Some("licenceExpired".into()), folders: vec![folder("a", "Indigo", true, None)], ..Default::default() };
        assert_eq!(plan(&s, false).status, "Licenza scaduta: elaborazione sospesa");
        assert_eq!(plan(&s, true).status, "Licence expired: processing suspended");
        let s = HotFolderSnapshot { licence_blocked: Some("licenceMissing".into()), ..s };
        assert_eq!(plan(&s, false).status, "Nessuna licenza: elaborazione sospesa");
    }

    #[test]
    fn long_names_are_shortened() {
        let long = "x".repeat(60);
        assert_eq!(short(&long).chars().count(), NAME_MAX);
        assert!(short(&long).ends_with('…'));
        assert_eq!(short("Libro.pdf"), "Libro.pdf");
    }

    #[test]
    fn open_ids_round_trip() {
        assert_eq!(parse_open("tray_open:hf-1:OUT"), Some(("hf-1", "OUT")));
        assert_eq!(parse_open("tray_open:a:b:ERROR"), Some(("a:b", "ERROR")));
        assert_eq!(parse_open("tray_open:a:../etc"), None);
        assert_eq!(parse_open("printer:1"), None);
    }
}
