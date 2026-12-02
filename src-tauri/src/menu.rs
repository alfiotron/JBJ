//! Native menu bar, labelled in Italian or English. Every command of the app is here
//! with the standard shortcuts (CmdOrCtrl = ⌘ on macOS, Ctrl elsewhere).

use crate::settings::Settings;
use std::collections::HashMap;
use std::path::Path;
use tauri::menu::{AboutMetadata, CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Runtime};

/// Dynamic enable/disable flags pushed by the main window whenever document/job state changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuFlags {
    pub can_open: bool,
    pub can_save_as: bool,
    pub can_start: bool,
    pub can_stop: bool,
}

impl Default for MenuFlags {
    fn default() -> Self {
        Self { can_open: true, can_save_as: false, can_start: false, can_stop: false }
    }
}

/// ⌘? on macOS (the system's Help shortcut), F1 on Windows and Linux.
const HELP_KEY: &str = if cfg!(target_os = "macos") { "CmdOrCtrl+Shift+/" } else { "F1" };

pub fn tr(lang: &str, key: &str) -> &'static str {
    let en = lang == "en";
    match key {
        "about" => if en { "About JBJ" } else { "Informazioni su JBJ" },
        "settings" => if en { "Settings…" } else { "Impostazioni…" },
        "settings_title" => if en { "Settings" } else { "Impostazioni" },
        "hide" => if en { "Hide JBJ" } else { "Nascondi JBJ" },
        "quit" => if en { "Quit JBJ" } else { "Esci da JBJ" },
        "file" => if en { "File" } else { "Archivio" },
        "open" => if en { "Open PDF…" } else { "Apri PDF…" },
        "recent" => if en { "Open Recent" } else { "Apri recenti" },
        "recent_empty" => if en { "No Recent Files" } else { "Nessun file recente" },
        "recent_clear" => if en { "Clear Menu" } else { "Cancella menu" },
        "save_as" => if en { "Save As…" } else { "Salva come…" },
        "start" => if en { "Start" } else { "Avvia elaborazione" },
        "stop" => if en { "Stop" } else { "Interrompi" },
        "edit" => if en { "Edit" } else { "Modifica" },
        "printer" => if en { "Printer" } else { "Stampante" },
        "manage" => if en { "Manage Printers…" } else { "Gestisci stampanti…" },
        "window" => if en { "Window" } else { "Finestra" },
        "help" => if en { "Help" } else { "Aiuto" },
        "help_item" => if en { "JBJ Help" } else { "Guida di JBJ" },
        "eula" => if en { "Licence Agreement…" } else { "Contratto di licenza…" },
        "licence" => if en { "Licence…" } else { "Licenza…" },
        "eula_title" => if en { "Licence Agreement" } else { "Contratto di licenza" },
        "guide_title" => if en { "JBJ Help" } else { "Guida di JBJ" },
        "show_main" => if en { "Show JBJ" } else { "Mostra JBJ" },
        "hotfolders" => "Hot Folder…",
        _ => "",
    }
}

/// Formats recent file paths for menu display, disambiguating duplicate basenames with their parent.
fn recent_labels(paths: &[String]) -> Vec<String> {
    let parsed: Vec<(&str, &str, &str)> = paths
        .iter()
        .map(|p| {
            let path = Path::new(p);
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or(p.as_str());
            let parent_full = path.parent().and_then(|d| d.to_str()).unwrap_or("");
            let parent_short = path.parent().and_then(|d| d.file_name()).and_then(|s| s.to_str()).unwrap_or(parent_full);
            (name, parent_short, parent_full)
        })
        .collect();
    let mut name_counts: HashMap<&str, usize> = HashMap::new();
    let mut short_counts: HashMap<(&str, &str), usize> = HashMap::new();
    for &(name, parent_short, _) in &parsed {
        *name_counts.entry(name).or_insert(0) += 1;
        *short_counts.entry((name, parent_short)).or_insert(0) += 1;
    }
    parsed
        .into_iter()
        .map(|(name, parent_short, parent_full)| {
            if name_counts.get(name).copied().unwrap_or(0) <= 1 || parent_full.is_empty() {
                name.to_string()
            } else if short_counts.get(&(name, parent_short)).copied().unwrap_or(0) <= 1 && !parent_short.is_empty() {
                format!("{name} — {parent_short}")
            } else {
                format!("{name} — {parent_full}")
            }
        })
        .collect()
}

pub fn build_with_state<R: Runtime>(app: &AppHandle<R>, settings: &Settings, flags: MenuFlags) -> tauri::Result<Menu<R>> {
    let lang = settings.effective_language();
    let t = |k: &str| tr(lang, k);
    let sep = || PredefinedMenuItem::separator(app);

    let about = PredefinedMenuItem::about(
        app,
        Some(t("about")),
        Some(AboutMetadata {
            name: Some("JBJ".into()),
            version: Some(env!("CARGO_PKG_VERSION").into()),
            copyright: Some(crate::COPYRIGHT.into()),
            ..Default::default()
        }),
    )?;
    let settings_item = MenuItem::with_id(app, "settings", t("settings"), true, Some("CmdOrCtrl+,"))?;

    let app_menu = Submenu::with_items(
        app,
        "JBJ",
        true,
        &[
            &about,
            &sep()?,
            &settings_item,
            &MenuItem::with_id(app, "licence", t("licence"), true, None::<&str>)?,
            &sep()?,
            &PredefinedMenuItem::services(app, None)?,
            &sep()?,
            &PredefinedMenuItem::hide(app, Some(t("hide")))?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?,
            &sep()?,
            // explicit item (not the predefined one): Quit is told apart from closing the window,
            // which with hot folders active only hides JBJ
            &MenuItem::with_id(app, "quit", t("quit"), true, Some("CmdOrCtrl+Q"))?,
        ],
    )?;

    let recent_menu = Submenu::with_id(app, "recent_menu", t("recent"), flags.can_open)?;
    if settings.recent_files.is_empty() {
        recent_menu.append(&MenuItem::with_id(app, "recent_empty", t("recent_empty"), false, None::<&str>)?)?;
    } else {
        for (i, label) in recent_labels(&settings.recent_files).into_iter().enumerate() {
            recent_menu.append(&MenuItem::with_id(app, format!("recent:{i}"), label, flags.can_open, None::<&str>)?)?;
        }
        recent_menu.append(&sep()?)?;
        recent_menu.append(&MenuItem::with_id(app, "clear_recent", t("recent_clear"), flags.can_open, None::<&str>)?)?;
    }

    let file_menu = Submenu::with_items(
        app,
        t("file"),
        true,
        &[
            &MenuItem::with_id(app, "open_pdf", t("open"), flags.can_open, Some("CmdOrCtrl+O"))?,
            &recent_menu,
            &MenuItem::with_id(app, "save_as", t("save_as"), flags.can_save_as, Some("Shift+CmdOrCtrl+S"))?,
            &sep()?,
            &MenuItem::with_id(app, "start", t("start"), flags.can_start, Some("CmdOrCtrl+R"))?,
            &MenuItem::with_id(app, "stop", t("stop"), flags.can_stop, Some("CmdOrCtrl+."))?,
            &sep()?,
            &MenuItem::with_id(app, "view_hotfolders", t("hotfolders"), true, None::<&str>)?,
            &sep()?,
            &PredefinedMenuItem::close_window(app, None)?,
        ],
    )?;

    let edit_menu = Submenu::with_items(
        app,
        t("edit"),
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &sep()?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;

    let printer_menu = Submenu::with_id(app, "printer_menu", t("printer"), true)?;
    for (i, p) in settings.printers.iter().enumerate() {
        let checked = i == settings.selected_printer;
        printer_menu.append(&CheckMenuItem::with_id(app, format!("printer:{i}"), &p.name, flags.can_open, checked, None::<&str>)?)?;
    }
    printer_menu.append(&sep()?)?;
    printer_menu.append(&MenuItem::with_id(app, "manage_printers", t("manage"), true, None::<&str>)?)?;

    let window_menu = Submenu::with_items(
        app,
        t("window"),
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::maximize(app, None)?,
            &sep()?,
            &PredefinedMenuItem::fullscreen(app, None)?,
            &sep()?,
            &MenuItem::with_id(app, "show_main", t("show_main"), true, None::<&str>)?,
        ],
    )?;

    let help_menu = Submenu::with_items(
        app,
        t("help"),
        true,
        &[
            &MenuItem::with_id(app, "help", t("help_item"), true, Some(HELP_KEY))?,
            &sep()?,
            &MenuItem::with_id(app, "eula", t("eula"), true, None::<&str>)?,
        ],
    )?;

    Menu::with_items(app, &[&app_menu, &file_menu, &edit_menu, &printer_menu, &window_menu, &help_menu])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_labels_disambiguates_duplicate_basenames() {
        let paths = vec![
            "/jobs/alpha/book.pdf".into(),
            "/jobs/beta/book.pdf".into(),
            "/jobs/gamma/cover.pdf".into(),
            "/clients/one/sub/same.pdf".into(),
            "/clients/two/sub/same.pdf".into(),
        ];
        assert_eq!(
            recent_labels(&paths),
            vec![
                "book.pdf — alpha",
                "book.pdf — beta",
                "cover.pdf",
                "same.pdf — /clients/one/sub",
                "same.pdf — /clients/two/sub",
            ]
        );
    }
}
