//! User settings and printers, saved as JSON in the app config folder.
//! Keys kept from the Java tool's `SettingsManager` use the same JSON names,
//! so an old `settings.json` is read as well (unknown/dropped keys are ignored).

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "settings.json";
pub const DEFAULT_PREFIX: &str = "Processed_";
pub const ALGORITHMS: [&str; 5] = ["copydot", "mitchell", "lanczos", "bicubic", "bspline"];
pub const DITHER_MODES: [&str; 2] = ["bluenoise", "decorr3"];
pub const MIN_DPI: f64 = 50.0;
pub const MAX_DPI: f64 = 5000.0;
pub const MAX_RECENT_FILES: usize = 10;

/// What could not be read back from the settings file (shown once to the operator).
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LoadIssue {
    /// The file could not be read or is not JSON: every setting is back to its default.
    pub unreadable: bool,
    /// Keys whose value had the wrong type: those settings are back to their default.
    pub fields: Vec<String>,
    /// Copy of the original file, kept before it is overwritten by the next save.
    pub backup: Option<String>,
}

/// Copies the settings file aside as `settings-damaged-<unix seconds>.json`.
fn backup_copy(path: &Path) -> Option<String> {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let dest = path.with_file_name(format!("settings-damaged-{secs}.json"));
    fs::copy(path, &dest).ok().map(|_| dest.display().to_string())
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Printer {
    pub name: String,
    /// Horizontal resolution (dpi)
    pub x: f64,
    /// Vertical resolution (dpi)
    pub y: f64,
}

impl Printer {
    fn new(name: &str, x: f64, y: f64) -> Self {
        Self { name: name.into(), x, y }
    }
}

/// The Java tool's hard-coded list.
pub fn default_printers() -> Vec<Printer> {
    vec![
        Printer::new("generale 1200 dpi", 1200.0, 1200.0),
        Printer::new("HP T390/T420, Océ Varioprint", 600.0, 600.0),
        Printer::new("HP Indigo 7K/12K/15K/100K", 812.8, 812.8),
        Printer::new("HP Indigo 12K HD/15K HD", 1625.6, 1625.6),
        Printer::new("Xerox Nuvera", 1200.0, 600.0),
        Printer::new("Kyocera 15000C", 600.0, 1200.0),
        Printer::new("Neos 1200x900 Vertical", 1200.0, 900.0),
        Printer::new("Neos 900x1200 Horizontal", 900.0, 1200.0),
    ]
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    // ── General (new) ──
    /// "" = follow the system language, otherwise "it" | "en".
    pub language: String,
    pub printers: Vec<Printer>,
    pub selected_printer: usize,
    /// "same" = next to the original, "ask" = ask on every job.
    pub output_folder: String,
    pub output_prefix: String,
    /// Last folder used in the Open dialog (Java key `lastpath`).
    #[serde(rename = "lastpath")]
    pub last_path: String,
    /// Recently opened PDF paths, most recent first (capped at `MAX_RECENT_FILES`).
    pub recent_files: Vec<String>,

    // ── Processing (Java keys) ──
    pub enable_resize: bool,
    /// Skip/remove images outside the trim box.
    pub enable_remove_strips: bool,
    /// Check grayscale images that are really bitmaps.
    pub grayscale: bool,
    pub adaptive_downscale: bool,
    pub black_lift: f32,

    // ── Resampling (new, were hard-coded) ──
    pub algorithm: String,
    pub dither_mode: String,
    pub anti_alias: f32,
    pub anti_alias_max: f32,

    // ── Solid blacks (Java keys) ──
    /// "Retino blue noise": holes in solid blacks (toner presses), amount = black_coverage.
    pub lighten_solid_blacks: bool,
    pub black_coverage: f64,
    pub black_relief_edge_keep_pixels: u32,
    pub black_relief_min_solid_area_pixels: u32,
    pub solid_black_threshold: u32,
    /// "Inchiostro K" value (1.0 = 100K, solid black); used when `rewrite_black` is on.
    pub mask_black_level: f32,
    /// "Inchiostro K" switch (new): rewrite the solid black at `mask_black_level`.
    pub rewrite_black: bool,
    pub device_gray: bool,

    // ── Advanced (new) ──
    pub debug: bool,
    /// Prepress conformance check (new, off by default): before saving, render the original
    /// and the processed pages with an independent rasterizer and refuse the output if
    /// texts / vector art changed or a resampled image moved.
    pub conformance_check: bool,
    /// Read JBIG2 images (new, off by default, decision of 2026-12-04): resampled like any
    /// bitmap and written back as G4 / Flate. Off = their pages are left byte-intact.
    pub jbig2: bool,

    // ── Hot folders (new) ──
    /// Watched folders, each with its own options; processed one PDF at a time, first in first out.
    pub hot_folders: Vec<HotFolder>,
}

/// Subfolders JBJ keeps inside the root of a hot folder.
pub const HOT_SUBFOLDERS: [&str; 5] = ["IN", "OUT", "DONE", "WARNING", "ERROR"];

/// A watched folder: PDFs dropped in `<path>/IN` are processed with these options and sorted
/// into `OUT` + `DONE`, `WARNING` (+ `.log`) + `DONE`, or `ERROR` (+ `.log`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct HotFolder {
    /// Stable id (never shown): survives renames and reordering.
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Root folder holding IN, OUT, DONE, WARNING, ERROR.
    pub path: String,
    /// Optional prefix of the file written to OUT / WARNING ("" = the original name).
    pub output_prefix: String,
    /// Printer by name, with its resolution as a fallback (removing or reordering other
    /// printers never moves it; renaming or removing this one keeps the last dpi).
    pub printer_name: String,
    pub printer_x: f64,
    pub printer_y: f64,
    pub enable_resize: bool,
    pub enable_remove_strips: bool,
    pub grayscale: bool,
    pub adaptive_downscale: bool,
    pub black_lift: f32,
    pub algorithm: String,
    pub dither_mode: String,
    pub anti_alias: f32,
    pub anti_alias_max: f32,
    pub lighten_solid_blacks: bool,
    pub black_coverage: f64,
    pub black_relief_edge_keep_pixels: u32,
    pub black_relief_min_solid_area_pixels: u32,
    pub solid_black_threshold: u32,
    pub mask_black_level: f32,
    pub rewrite_black: bool,
    pub device_gray: bool,
    pub conformance_check: bool,
    pub jbig2: bool,
    pub debug: bool,
}

impl Default for HotFolder {
    fn default() -> Self {
        HotFolder::from_settings(&Settings::default())
    }
}

impl HotFolder {
    /// A new hot folder with the options of `s` (its selected printer included), not yet
    /// pointing anywhere and switched off.
    pub fn from_settings(s: &Settings) -> Self {
        let p = s.printers.get(s.selected_printer).cloned().unwrap_or_else(|| default_printers().remove(0));
        HotFolder {
            id: String::new(),
            name: String::new(),
            enabled: false,
            path: String::new(),
            output_prefix: String::new(),
            printer_name: p.name,
            printer_x: p.x,
            printer_y: p.y,
            enable_resize: s.enable_resize,
            enable_remove_strips: s.enable_remove_strips,
            grayscale: s.grayscale,
            adaptive_downscale: s.adaptive_downscale,
            black_lift: s.black_lift,
            algorithm: s.algorithm.clone(),
            dither_mode: s.dither_mode.clone(),
            anti_alias: s.anti_alias,
            anti_alias_max: s.anti_alias_max,
            lighten_solid_blacks: s.lighten_solid_blacks,
            black_coverage: s.black_coverage,
            black_relief_edge_keep_pixels: s.black_relief_edge_keep_pixels,
            black_relief_min_solid_area_pixels: s.black_relief_min_solid_area_pixels,
            solid_black_threshold: s.solid_black_threshold,
            mask_black_level: s.mask_black_level,
            rewrite_black: s.rewrite_black,
            device_gray: s.device_gray,
            conformance_check: s.conformance_check,
            jbig2: s.jbig2,
            debug: s.debug,
        }
    }

    /// The settings a job of this folder runs with: its options, its printer as the only one.
    pub fn to_job_settings(&self, language: &str) -> Settings {
        Settings {
            language: language.to_string(),
            printers: vec![Printer { name: self.printer_name.clone(), x: self.printer_x, y: self.printer_y }],
            selected_printer: 0,
            output_prefix: self.output_prefix.clone(),
            enable_resize: self.enable_resize,
            enable_remove_strips: self.enable_remove_strips,
            grayscale: self.grayscale,
            adaptive_downscale: self.adaptive_downscale,
            black_lift: self.black_lift,
            algorithm: self.algorithm.clone(),
            dither_mode: self.dither_mode.clone(),
            anti_alias: self.anti_alias,
            anti_alias_max: self.anti_alias_max,
            lighten_solid_blacks: self.lighten_solid_blacks,
            black_coverage: self.black_coverage,
            black_relief_edge_keep_pixels: self.black_relief_edge_keep_pixels,
            black_relief_min_solid_area_pixels: self.black_relief_min_solid_area_pixels,
            solid_black_threshold: self.solid_black_threshold,
            mask_black_level: self.mask_black_level,
            rewrite_black: self.rewrite_black,
            device_gray: self.device_gray,
            conformance_check: self.conformance_check,
            jbig2: self.jbig2,
            debug: self.debug,
            hot_folders: Vec::new(),
            ..Settings::default()
        }
    }

    /// Brings the options into the same safe ranges as [`Settings::sanitize`] (the prefix may be
    /// empty), and takes the dpi of `printer_name` from `printers` when it is there.
    pub fn sanitize(&mut self, printers: &[Printer]) {
        let mut probe = self.to_job_settings("");
        probe.output_prefix = DEFAULT_PREFIX.into(); // Settings refuses an empty prefix
        probe.sanitize();
        let prefix: String = self.output_prefix.chars().filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')).collect();
        let (name, path, id, enabled) = (self.name.trim().to_string(), self.path.trim().to_string(), self.id.clone(), self.enabled);
        *self = HotFolder::from_settings(&probe);
        self.output_prefix = prefix.trim().to_string();
        self.name = name;
        self.path = path;
        self.id = id;
        self.enabled = enabled;
        if let Some(p) = printers.iter().find(|p| p.name == self.printer_name) {
            self.printer_x = p.x;
            self.printer_y = p.y;
        }
    }
}

/// A new id for a hot folder (time-based, unique within this run).
pub fn new_hot_folder_id() -> String {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("hf-{nanos:x}-{}", SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

/// True when `a` and `b` are the same folder or one is inside the other (compared after
/// making them absolute and resolving what exists of them).
pub fn hot_paths_overlap(a: &str, b: &str) -> bool {
    let norm = |p: &str| -> PathBuf {
        let p = Path::new(p);
        p.canonicalize().unwrap_or_else(|_| p.components().collect())
    };
    let (a, b) = (norm(a), norm(b));
    a.starts_with(&b) || b.starts_with(&a)
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: String::new(),
            printers: default_printers(),
            selected_printer: 0,
            output_folder: "same".into(),
            output_prefix: DEFAULT_PREFIX.into(),
            last_path: String::new(),
            recent_files: Vec::new(),
            enable_resize: true,
            enable_remove_strips: false,
            grayscale: false,
            adaptive_downscale: true,
            black_lift: 0.0,
            algorithm: "copydot".into(),
            dither_mode: "bluenoise".into(),
            anti_alias: 1.0,
            anti_alias_max: 1.1,
            lighten_solid_blacks: false,
            black_coverage: 0.85,
            black_relief_edge_keep_pixels: 3,
            black_relief_min_solid_area_pixels: 1200,
            solid_black_threshold: 20,
            mask_black_level: 1.0,
            rewrite_black: false,
            device_gray: false,
            debug: false,
            conformance_check: false,
            jbig2: false,
            hot_folders: Vec::new(),
        }
    }
}

/// "Valore K" from which the black stays solid (nothing to rewrite). The field moves in whole
/// percent, so 99 % is still a change: only 100 % leaves the black as it is.
pub const K_SOLID: f32 = 0.995;

fn finite_or(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v } else { fallback }
}

impl Settings {
    /// "Inchiostro K" is on and asks for a value below solid black.
    pub fn rewrites_black(&self) -> bool {
        self.rewrite_black && self.mask_black_level < K_SOLID
    }

    /// True when `next` changes something a running job uses (anything but the language, the
    /// last folder and the recent files): such changes wait for the job to end.
    pub fn changes_processing(&self, next: &Settings) -> bool {
        let mut probe = next.clone();
        probe.language.clone_from(&self.language);
        probe.last_path.clone_from(&self.last_path);
        probe.recent_files.clone_from(&self.recent_files);
        // hot folders: their jobs take a snapshot at the start; changes count from the next PDF
        probe.hot_folders.clone_from(&self.hot_folders);
        probe != *self
    }

    /// Brings every value back into a safe range, so a hand-edited or old file never breaks a job.
    pub fn sanitize(&mut self) {
        let d = Settings::default();
        if !matches!(self.language.as_str(), "" | "it" | "en") {
            self.language.clear();
        }

        self.printers.retain(|p| !p.name.trim().is_empty());
        for p in &mut self.printers {
            p.name = p.name.trim().to_string();
            p.x = finite_or(p.x, 1200.0).clamp(MIN_DPI, MAX_DPI);
            p.y = finite_or(p.y, 1200.0).clamp(MIN_DPI, MAX_DPI);
        }
        if self.printers.is_empty() {
            self.printers = default_printers();
            self.selected_printer = d.selected_printer;
        }
        if self.selected_printer >= self.printers.len() {
            self.selected_printer = 0;
        }

        if !matches!(self.output_folder.as_str(), "same" | "ask") {
            self.output_folder = d.output_folder.clone();
        }
        // An empty prefix would overwrite the original PDF: never allow it.
        let prefix: String = self
            .output_prefix
            .chars()
            .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
            .collect();
        self.output_prefix = if prefix.trim().is_empty() { DEFAULT_PREFIX.into() } else { prefix };

        if !ALGORITHMS.contains(&self.algorithm.as_str()) {
            self.algorithm = d.algorithm.clone();
        }
        if !DITHER_MODES.contains(&self.dither_mode.as_str()) {
            self.dither_mode = d.dither_mode.clone();
        }
        self.anti_alias = finite_or(self.anti_alias as f64, 1.0).clamp(1.0, 3.0) as f32;
        self.anti_alias_max = finite_or(self.anti_alias_max as f64, 1.1).clamp(1.0, 3.0) as f32;
        if self.anti_alias_max < self.anti_alias {
            self.anti_alias_max = self.anti_alias;
        }
        self.black_lift = finite_or(self.black_lift as f64, 0.0).clamp(0.0, 1.0) as f32;
        self.black_coverage = finite_or(self.black_coverage, 0.85).clamp(0.0, 1.0);
        self.black_relief_edge_keep_pixels = self.black_relief_edge_keep_pixels.min(100);
        self.black_relief_min_solid_area_pixels = self.black_relief_min_solid_area_pixels.min(10_000_000);
        self.solid_black_threshold = self.solid_black_threshold.min(255);
        // Same range as Java's setMaskBlackLevel.
        self.mask_black_level = finite_or(self.mask_black_level as f64, 1.0).clamp(0.1, 1.0) as f32;
        let mut deduped = Vec::with_capacity(self.recent_files.len().min(MAX_RECENT_FILES));
        let mut seen = std::collections::HashSet::new();
        for p in &self.recent_files {
            if p.is_empty() || !seen.insert(p.clone()) {
                continue;
            }
            deduped.push(p.clone());
            if deduped.len() == MAX_RECENT_FILES {
                break;
            }
        }
        self.recent_files = deduped;

        // hot folders: safe options, a unique id each, no root shared with or inside another
        // (the later one is switched off; its path stays, so the operator sees what to fix)
        let printers = self.printers.clone();
        let mut ids = std::collections::HashSet::new();
        for i in 0..self.hot_folders.len() {
            let hf = &mut self.hot_folders[i];
            hf.sanitize(&printers);
            if hf.id.trim().is_empty() || !ids.insert(hf.id.clone()) {
                hf.id = new_hot_folder_id();
                ids.insert(hf.id.clone());
            }
            if hf.name.is_empty() {
                hf.name = Path::new(&hf.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            }
            if hf.path.is_empty() {
                hf.enabled = false;
            }
        }
        for i in 0..self.hot_folders.len() {
            let clash = !self.hot_folders[i].path.is_empty()
                && self.hot_folders[..i].iter().any(|o| !o.path.is_empty() && hot_paths_overlap(&o.path, &self.hot_folders[i].path));
            if clash {
                self.hot_folders[i].enabled = false;
            }
        }
    }

    /// "it" or "en": the saved choice, else the system language (English → en, anything else → it).
    pub fn effective_language(&self) -> &'static str {
        match self.language.as_str() {
            "en" => "en",
            "it" => "it",
            _ => match sys_locale::get_locale() {
                Some(l) if l.to_lowercase().starts_with("en") => "en",
                _ => "it",
            },
        }
    }

    /// Reads the file; a missing or unreadable file gives the defaults.
    pub fn load(path: &Path) -> Self {
        Self::load_checked(path).0
    }

    /// Reads the file key by key: a value of the wrong type drops only that key, not the
    /// whole file. When something is lost (unreadable file, rejected keys) the original is
    /// copied next to it first, and the issue is returned so the operator can be told.
    pub fn load_checked(path: &Path) -> (Self, Option<LoadIssue>) {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Settings::default(), None),
            Err(_) => {
                let s = Settings::default();
                let backup = backup_copy(path);
                if backup.is_some() {
                    let _ = s.save(path);
                }
                return (s, Some(LoadIssue { unreadable: true, fields: vec![], backup }));
            }
        };
        let Some(file) = serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v.as_object().cloned()) else {
            let s = Settings::default();
            let backup = backup_copy(path);
            if backup.is_some() {
                let _ = s.save(path);
            }
            return (s, Some(LoadIssue { unreadable: true, fields: vec![], backup }));
        };
        let mut value = serde_json::to_value(Settings::default()).expect("defaults serialize");
        let mut rejected: Vec<String> = Vec::new();
        for (k, v) in &file {
            let obj = value.as_object_mut().expect("settings object");
            let previous = obj.insert(k.clone(), v.clone());
            if serde_json::from_value::<Settings>(value.clone()).is_err() {
                let obj = value.as_object_mut().expect("settings object");
                match previous {
                    Some(p) => obj.insert(k.clone(), p),
                    None => obj.remove(k),
                };
                rejected.push(k.clone());
            }
        }
        let mut s: Settings = serde_json::from_value(value).expect("checked key by key");
        // "Inchiostro K" has its own switch now. Files without it: in the Java tool (no
        // "printers" key) the black level worked only with "lighten solid blacks" on; in JBJ
        // 0.2.1 it worked whenever it was below 100 %.
        if !file.contains_key("rewriteBlack") {
            let from_java = !file.contains_key("printers");
            s.rewrite_black = s.mask_black_level < K_SOLID && (!from_java || s.lighten_solid_blacks);
        }
        s.sanitize();
        let issue = (!rejected.is_empty()).then(|| {
            let backup = backup_copy(path);
            if backup.is_some() {
                let _ = s.save(path);
            }
            LoadIssue { unreadable: false, fields: rejected, backup }
        });
        (s, issue)
    }

    /// Writes atomically (temporary file + rename), so a crash never leaves a half-written file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        // a name of its own per save (two saves never share it), on disk before the rename
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp: PathBuf = path.with_extension(format!("json.{}-{n}.tmp", std::process::id()));
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let written = (|| {
            use std::io::Write;
            let mut f = fs::File::create(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
            fs::rename(&tmp, path)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written
    }

    /// Applies a partial update (only the keys present in `patch`), then sanitizes.
    pub fn merged(&self, patch: &serde_json::Value) -> Result<Self, String> {
        let mut value = serde_json::to_value(self).map_err(|e| e.to_string())?;
        let (Some(obj), Some(p)) = (value.as_object_mut(), patch.as_object()) else {
            return Err("settings patch must be an object".into());
        };
        for (k, v) in p {
            obj.insert(k.clone(), v.clone());
        }
        let mut next: Settings = serde_json::from_value(value).map_err(|e| e.to_string())?;
        next.sanitize();
        Ok(next)
    }

    /// Back to the defaults, keeping language, last folder and recent files (not processing options).
    pub fn reset(&self) -> Self {
        Settings {
            language: self.language.clone(),
            last_path: self.last_path.clone(),
            recent_files: self.recent_files.clone(),
            hot_folders: self.hot_folders.clone(),
            ..Settings::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jbj-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join(FILE_NAME)
    }

    #[test]
    fn processing_changes_are_told_apart_from_ui_ones() {
        let cur = Settings::default();
        let ui = Settings { language: "en".into(), last_path: "/tmp".into(), recent_files: vec!["/tmp/a.pdf".into()], ..cur.clone() };
        assert!(!cur.changes_processing(&ui), "language, last folder and recent files do not touch a job");
        for next in [
            Settings { selected_printer: 1, ..cur.clone() },
            Settings { device_gray: true, ..cur.clone() },
            Settings { output_prefix: "X_".into(), ..cur.clone() },
            Settings { conformance_check: true, ..cur.clone() },
        ] {
            assert!(cur.changes_processing(&next), "{next:?}");
        }
    }

    #[test]
    fn defaults_match_java() {
        let s = Settings::default();
        assert_eq!(s.printers.len(), 8);
        assert_eq!(s.printers[3], Printer::new("HP Indigo 12K HD/15K HD", 1625.6, 1625.6));
        // the first printer, "generale 1200 dpi", is selected by default
        assert_eq!(s.selected_printer, 0);
        assert_eq!(s.printers[0], Printer::new("generale 1200 dpi", 1200.0, 1200.0));
        assert!(s.enable_resize && !s.enable_remove_strips && s.adaptive_downscale, "strip removal is opt-in");
        assert!(!s.lighten_solid_blacks && !s.device_gray && !s.debug);
        assert_eq!(s.black_coverage, 0.85);
        assert_eq!(s.solid_black_threshold, 20);
        assert_eq!(s.black_relief_min_solid_area_pixels, 1200);
        assert_eq!(s.algorithm, "copydot");
        assert_eq!(s.dither_mode, "bluenoise");
        assert!(!s.conformance_check, "conformance check is opt-in");
        // older settings files have no key: off
        let old: Settings = serde_json::from_value(json!({ "debug": true })).unwrap();
        assert!(!old.conformance_check);
    }

    #[test]
    fn missing_file_gives_defaults() {
        let path = temp_file("missing");
        assert_eq!(Settings::load(&path), Settings::default());
    }

    #[test]
    fn concurrent_saves_never_fail_or_mix() {
        let path = temp_file("concurrent");
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let s = Settings { selected_printer: i % 3, ..Settings::default() };
                    for _ in 0..20 {
                        s.save(&path).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        // a whole, valid file from one of the writers
        assert!(Settings::load(&path).selected_printer < 3);
        let dir = path.parent().unwrap();
        let stem = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(!std::fs::read_dir(dir).unwrap().any(|e| { let n = e.unwrap().file_name().to_string_lossy().into_owned(); n.starts_with(&stem) && n.ends_with(".tmp") }));
    }

    #[test]
    fn save_and_load_round_trip() {
        let path = temp_file("roundtrip");
        let mut s = Settings::default();
        s.printers.push(Printer::new("Test", 720.0, 360.0));
        s.selected_printer = 8;
        s.debug = true;
        s.conformance_check = true;
        s.language = "en".into();
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        assert!(Settings::load(&path).conformance_check);
        assert_eq!(serde_json::to_value(&s).unwrap()["conformanceCheck"], json!(true));
        let dir = path.parent().unwrap();
        let stem = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(!std::fs::read_dir(dir).unwrap().any(|e| { let n = e.unwrap().file_name().to_string_lossy().into_owned(); n.starts_with(&stem) && n.ends_with(".tmp") }), "temporary file left");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn reads_old_java_file() {
        let path = temp_file("java");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            r#"{"decimals":3,"alpha":1.0,"brightness":0.01,"treshold":80,"grayscale":true,"origin":false,
               "resampling":"Native","imagemagick":"","algorithm":"","lastpath":"/Lavori",
               "enableResize":true,"enableMoireBreak":true,"enableRemoveStrips":false,"adaptiveDownscale":false,
               "blackLift":0.05,"lightenSolidBlacks":true,"blackCoverage":0.7,"blackReliefEdgeKeepPixels":4,
               "blackReliefMinSolidAreaPixels":900,"solidBlackThreshold":30,"maskBlackLevel":0.8,"deviceGray":true}"#,
        )
        .unwrap();
        let s = Settings::load(&path);
        assert!(s.grayscale && !s.enable_remove_strips && !s.adaptive_downscale);
        assert_eq!(s.last_path, "/Lavori");
        assert_eq!(s.black_coverage, 0.7);
        assert_eq!(s.solid_black_threshold, 30);
        assert!((s.mask_black_level - 0.8).abs() < 1e-6);
        // the empty ImageMagick "algorithm" falls back to the native default
        assert_eq!(s.algorithm, "copydot");
        assert_eq!(s.printers.len(), 8);
        // Java: the black level only worked with "lighten solid blacks" on; here it is
        // independent, so an old file with lightening off must not start rewriting the black
        assert!(s.rewrite_black, "lightening on: the Java black level was active");
        fs::write(&path, r#"{"lightenSolidBlacks":false,"maskBlackLevel":0.8}"#).unwrap();
        assert!(!Settings::load(&path).rewrite_black);
        // a JBJ file keeps its own switch
        let mut mine = Settings { mask_black_level: 0.8, ..Settings::default() };
        mine.save(&path).unwrap();
        assert!(!Settings::load(&path).rewrite_black);
        mine.rewrite_black = true;
        mine.save(&path).unwrap();
        assert!(Settings::load(&path).rewrite_black);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupt_file_gives_defaults_and_a_backup() {
        let path = temp_file("corrupt");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{ not json").unwrap();
        let (s, issue) = Settings::load_checked(&path);
        assert_eq!(s, Settings::default());
        let issue = issue.expect("issue reported");
        assert!(issue.unreadable);
        assert_eq!(fs::read_to_string(issue.backup.unwrap()).unwrap(), "{ not json");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    /// One value of the wrong type loses only that setting: printers and K value survive.
    #[test]
    fn wrong_typed_key_drops_only_that_key() {
        let path = temp_file("one-bad-key");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let text = json!({
            "printers": [{ "name": "Indigo mia", "x": 812.8, "y": 812.8 }],
            "maskBlackLevel": 0.8,
            "rewriteBlack": true,
            "debug": "sì",
        });
        fs::write(&path, text.to_string()).unwrap();
        let (s, issue) = Settings::load_checked(&path);
        assert_eq!(s.printers, vec![Printer::new("Indigo mia", 812.8, 812.8)]);
        assert!((s.mask_black_level - 0.8).abs() < 1e-6 && s.rewrite_black);
        assert!(!s.debug);
        let issue = issue.expect("issue reported");
        assert_eq!((issue.unreadable, issue.fields.clone()), (false, vec!["debug".to_string()]));
        assert!(issue.backup.is_some());
        // a clean file reports nothing
        assert!(Settings::load_checked(&path).1.is_none());
        let backups: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("settings-damaged-"))
            .collect();
        assert_eq!(backups.len(), 1, "should back up only once after rewriting sanitized settings");
        assert!(Settings::load_checked(&temp_file("missing")).1.is_none());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn sanitize_keeps_values_safe() {
        let s = Settings::default()
            .merged(&json!({
                "outputPrefix": "  ",
                "maskBlackLevel": 0.01,
                "blackCoverage": 3.0,
                "solidBlackThreshold": 999,
                "antiAlias": 2.0,
                "antiAliasMax": 1.0,
                "algorithm": "imagemagick",
                "language": "de",
                "printers": [{"name": " ", "x": 600, "y": 600}, {"name": "Wide", "x": 99999, "y": 10}],
                "selectedPrinter": 7
            }))
            .unwrap();
        assert_eq!(s.output_prefix, DEFAULT_PREFIX);
        assert!((s.mask_black_level - 0.1).abs() < 1e-6);
        assert_eq!(s.black_coverage, 1.0);
        assert_eq!(s.solid_black_threshold, 255);
        assert_eq!(s.anti_alias_max, s.anti_alias);
        assert_eq!(s.algorithm, "copydot");
        assert_eq!(s.language, "");
        assert_eq!(s.printers, vec![Printer::new("Wide", MAX_DPI, MIN_DPI)]);
        assert_eq!(s.selected_printer, 0);
    }

    #[test]
    fn loads_legacy_anti_alias_values_below_one_as_one() {
        let path = temp_file("legacy-aa");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"antiAlias":0.5,"antiAliasMax":0.75}"#).unwrap();
        let s = Settings::load(&path);
        assert_eq!((s.anti_alias, s.anti_alias_max), (1.0, 1.0));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn prefix_cannot_contain_path_separators() {
        let s = Settings::default().merged(&json!({"outputPrefix": "../x/"})).unwrap();
        assert_eq!(s.output_prefix, "..x");
    }

    #[test]
    fn no_printers_restores_defaults() {
        let s = Settings::default().merged(&json!({"printers": []})).unwrap();
        assert_eq!(s.printers, default_printers());
    }

    #[test]
    fn reset_keeps_language_folder_and_recent() {
        let mut s = Settings { language: "en".into(), last_path: "/x".into(), recent_files: vec!["/a.pdf".into()], debug: true, conformance_check: true, ..Settings::default() };
        s.printers.truncate(2);
        let r = s.reset();
        assert_eq!(r.language, "en");
        assert_eq!(r.last_path, "/x");
        assert_eq!(r.recent_files, vec!["/a.pdf"]);
        assert!(!r.debug);
        assert!(!r.conformance_check);
        assert_eq!(r.printers.len(), 8);
    }

    #[test]
    fn recent_files_are_deduped_capped_and_sanitized() {
        let raw: Vec<String> = std::iter::once(String::new())
            .chain(std::iter::once("/a.pdf".into()))
            .chain((0..15).map(|i| format!("/f{i}.pdf")))
            .chain(std::iter::once("/a.pdf".into()))
            .collect();
        let s = Settings::default().merged(&json!({ "recentFiles": raw })).unwrap();
        assert_eq!(s.recent_files.len(), MAX_RECENT_FILES);
        assert_eq!(s.recent_files[0], "/a.pdf");
        assert_eq!(s.recent_files[9], "/f8.pdf");
    }

    #[test]
    fn hot_folders_round_trip_and_old_files() {
        let path = temp_file("hot_rt.json");
        // an old file without hotFolders
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, json!({ "selectedPrinter": 0 }).to_string()).unwrap();
        assert!(Settings::load(&path).hot_folders.is_empty());
        let mut s = Settings::default();
        let mut hf = HotFolder::from_settings(&s);
        hf.path = "/tmp/jbj-hot-a".into();
        hf.enabled = true;
        s.hot_folders.push(hf);
        s.sanitize();
        s.save(&path).unwrap();
        let back = Settings::load(&path);
        assert_eq!(back.hot_folders.len(), 1);
        assert_eq!(back.hot_folders[0], s.hot_folders[0]);
        assert!(back.hot_folders[0].id.starts_with("hf-"));
        assert_eq!(back.hot_folders[0].name, "jbj-hot-a", "named after its folder");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn hot_folder_sanitize_and_job_settings() {
        let mut printers = default_printers();
        let mut hf = HotFolder { printer_name: "HP Indigo 7K/12K/15K/100K".into(), printer_x: 1.0, printer_y: 1.0, ..HotFolder::default() };
        hf.black_coverage = 7.0;
        hf.algorithm = "nope".into();
        hf.output_prefix = " a/b: ".into();
        hf.sanitize(&printers);
        assert_eq!((hf.printer_x, hf.printer_y), (812.8, 812.8), "dpi from the printer of that name");
        assert_eq!(hf.black_coverage, 1.0);
        assert_eq!(hf.algorithm, "copydot");
        assert_eq!(hf.output_prefix, "ab", "path separators filtered, empty allowed");
        // the printer renamed or removed: the last dpi stay
        printers.retain(|p| !p.name.starts_with("HP Indigo 7K"));
        hf.sanitize(&printers);
        assert_eq!((hf.printer_x, hf.printer_y), (812.8, 812.8));
        let js = hf.to_job_settings("it");
        assert_eq!(js.printers.len(), 1);
        assert_eq!((js.printers[0].x, js.selected_printer), (812.8, 0));
        assert!(js.hot_folders.is_empty());
        assert_eq!(js.output_prefix, "ab");
    }

    #[test]
    fn overlapping_hot_roots_are_switched_off_and_reset_keeps_them() {
        let mut s = Settings::default();
        for p in ["/tmp/jbj-hot-root", "/tmp/jbj-hot-root/IN", "/tmp/jbj-hot-other"] {
            s.hot_folders.push(HotFolder { path: p.into(), enabled: true, ..HotFolder::default() });
        }
        s.hot_folders.push(HotFolder { path: String::new(), enabled: true, ..HotFolder::default() });
        s.sanitize();
        let on: Vec<bool> = s.hot_folders.iter().map(|h| h.enabled).collect();
        assert_eq!(on, vec![true, false, true, false]);
        let ids: std::collections::HashSet<&String> = s.hot_folders.iter().map(|h| &h.id).collect();
        assert_eq!(ids.len(), 4, "unique ids");
        assert_eq!(s.reset().hot_folders, s.hot_folders, "reset keeps the hot folders");
        let mut next = s.clone();
        next.hot_folders[0].debug = true;
        assert!(!s.changes_processing(&next), "hot folder changes never block a manual job");
    }
}
