//! Hot folders: PDFs dropped in `<root>/IN` are processed one at a time, first in first out
//! across every folder, and sorted into `OUT` + `DONE`, `WARNING` (+ `.log`) + `DONE`, or
//! `ERROR` (+ `.log`).
//!
//! - **One job at a time in the whole process** ([`ExecSlot`]): a manual job and a hot folder
//!   job never run together, so memory stays within the budget of a single job.
//! - **Polling only** (works on network shares): a background thread lists `IN/` every second
//!   (or at once when the settings change). A file is ready when its size and modification time
//!   stayed the same for 1.5 s and it opens for reading.
//! - **Staging:** the file being processed lives in `IN/.jbj_processing/` with its temporary
//!   output; nothing half-written ever reaches OUT. After a crash or power cut the next start
//!   puts the source back in `IN/`.
//!
//! The engine has no Tauri dependency: events go through the callbacks of [`HotEvents`].

use crate::disk;
use crate::job::{self, JobError, Summary};
use crate::log::Log;
use crate::settings::{hot_paths_overlap, HotFolder, HOT_SUBFOLDERS};
use serde::Serialize;
use crate::licence::{JobPermit, Refusal};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Hidden staging folder inside `IN/`.
pub const PROCESSING_DIR: &str = ".jbj_processing";
/// Outcomes kept in the session history.
pub const HISTORY_MAX: usize = 50;
/// Extensions sharing one number in WARNING / ERROR (`Libro (2).pdf` + `Libro (2).log`).
const PAIRED: [&str; 3] = [".pdf", ".log", "_jbj_debug"];

// ───────────────────────────── contract with the frontend ─────────────────────────────

#[derive(Clone, Debug, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HotFolderSnapshot {
    pub paused: bool,
    pub manual_running: bool,
    /// The hot folders hold the turn: a manual job cannot start (see [`hot_holds_turn`]).
    pub manual_blocked: bool,
    /// The licence stops the queue: "licenceExpired" | "licenceMissing" | "licenceNotYet" |
    /// "licenceUpdatesEnded" | "licenceOtherMachine".
    pub licence_blocked: Option<String>,
    pub active: Option<ActiveHotJob>,
    pub queue: Vec<QueuedHotFile>,
    pub folders: Vec<HotFolderStatus>,
    /// Newest first, at most [`HISTORY_MAX`].
    pub history: Vec<HotHistoryEntry>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ActiveHotJob {
    pub folder_id: String,
    pub folder_name: String,
    /// Original file name.
    pub file: String,
    /// Milliseconds since the epoch.
    pub started_at: u64,
    pub phase: String,
    pub done: usize,
    pub total: usize,
    pub percent: f64,
    /// The folder runs the conformance check (the UI shows the verify phase).
    pub conformance: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct QueuedHotFile {
    pub seq: u64,
    pub folder_id: String,
    pub folder_name: String,
    pub file: String,
    /// Milliseconds since the epoch: when JBJ first saw the file.
    pub since: u64,
}

#[derive(Clone, Debug, Serialize, Default, PartialEq, Eq)]
pub struct HotCounts {
    #[serde(rename = "in")]
    pub in_: u32,
    pub out: u32,
    pub done: u32,
    pub warning: u32,
    pub error: u32,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HotFolderStatus {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub path: String,
    pub counts: HotCounts,
    /// None | "noPath" | "missing" | "notWritable" | "overlap".
    pub problem: Option<String>,
}

#[derive(Clone, Debug, Serialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HotNotes {
    pub untouched_pages: Vec<u32>,
    pub unreadable_pages: Vec<u32>,
    pub unverified_pages: Vec<u32>,
    pub left_unsupported: usize,
    pub inline_images: usize,
    pub special_bitmaps: usize,
}

impl HotNotes {
    pub fn from_summary(s: &Summary) -> Self {
        HotNotes {
            untouched_pages: s.untouched_pages.clone(),
            unreadable_pages: s.unreadable_pages.clone(),
            unverified_pages: s.presence_unverified_pages.clone(),
            left_unsupported: s.left_unsupported,
            inline_images: s.inline_images,
            special_bitmaps: s.special_bitmaps,
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HotHistoryEntry {
    pub at: u64,
    pub folder_id: String,
    pub folder_name: String,
    pub file: String,
    /// "accepted" | "warning" | "error".
    pub outcome: String,
    pub seconds: f64,
    /// Error: "code: detail"; warning: short English summary; accepted: "".
    pub message: String,
    pub notes: HotNotes,
    /// Where the PDF ended (OUT / WARNING file, or the source in ERROR).
    pub pdf: Option<String>,
    /// The `.log` of a warning / error.
    pub log: Option<String>,
}

/// Payload of `hotfolder-progress`.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HotProgress {
    pub folder_id: String,
    pub file: String,
    pub phase: &'static str,
    pub done: usize,
    pub total: usize,
    pub percent: f64,
}

/// Where the engine reports: `hotfolder-state` and `hotfolder-progress` in the app.
pub struct HotEvents {
    pub on_state: Box<dyn Fn(&HotFolderSnapshot) + Send + Sync>,
    pub on_progress: Box<dyn Fn(&HotProgress) + Send + Sync>,
}

impl HotEvents {
    pub fn none() -> Self {
        HotEvents { on_state: Box::new(|_| {}), on_progress: Box::new(|_| {}) }
    }
}

#[derive(Clone, Debug)]
pub struct HotOptions {
    /// How long size and modification time must stay the same before a file is taken.
    pub settle: Duration,
    /// Interval between two listings of the IN folders.
    pub poll: Duration,
    /// Folder of `jbj.log` (the captured lines also go into the `.log` reports).
    pub log_dir: Option<PathBuf>,
    /// The licence gate, asked before every PDF is taken. Required: there is no way to build
    /// the options without one (tests pass `Authorizer::unchecked_for_tests()` explicitly).
    pub authorize: Authorizer,
}

impl HotOptions {
    /// Default timings, no log folder, and the given licence gate.
    pub fn new(authorize: Authorizer) -> Self {
        HotOptions { settle: Duration::from_millis(1500), poll: Duration::from_secs(1), log_dir: None, authorize }
    }
}

/// The licence gate of the hot folders.
#[derive(Clone)]
pub struct Authorizer(pub Arc<dyn Fn() -> Result<JobPermit, Refusal> + Send + Sync>);

impl Authorizer {
    /// A gate that always lets PDFs through, for tests of the engine without a licence store.
    /// Never use it in the app: the app passes `LicenceStore::authorize`.
    #[doc(hidden)]
    pub fn unchecked_for_tests() -> Self {
        Authorizer(Arc::new(|| Ok(JobPermit::without_licence_gate())))
    }
}

impl std::fmt::Debug for Authorizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Authorizer")
    }
}

/// Written in IN while the licence does not allow processing, removed when it does: whoever
/// drops PDFs from another computer sees why they wait.
pub const LICENCE_NOTICE: &str = "JBJ - LICENZA NON ATTIVA.txt";

fn licence_notice_text(r: Refusal) -> &'static str {
    match r {
        Refusal::Expired => "JBJ: la licenza è scaduta. I PDF restano in questa cartella e verranno elaborati quando sarà installato il rinnovo.\r\n\r\nJBJ: the licence has expired. PDFs stay in this folder and will be processed once the renewal is installed.\r\n",
        Refusal::NotYet => "JBJ: la licenza non è ancora valida. I PDF restano in questa cartella e verranno elaborati dal primo giorno di validità.\r\n\r\nJBJ: the licence is not valid yet. PDFs stay in this folder and will be processed from its first day.\r\n",
        Refusal::UpdatesEnded => "JBJ: questa versione è uscita dopo la fine degli aggiornamenti della licenza perpetua. I PDF restano in questa cartella: usa una versione di JBJ uscita entro quella data, o rinnova gli aggiornamenti.\r\n\r\nJBJ: this version came out after the end of the perpetual licence's updates. PDFs stay in this folder: use a JBJ version released by that date, or renew the updates.\r\n",
        Refusal::OtherMachine => "JBJ: la licenza installata vale per un altro computer. I PDF restano in questa cartella e verranno elaborati quando sarà installata una licenza valida per questo computer.\r\n\r\nJBJ: the installed licence is for another computer. PDFs stay in this folder and will be processed once a licence valid for this computer is installed.\r\n",
        Refusal::Missing => "JBJ: nessuna licenza installata. I PDF restano in questa cartella e verranno elaborati quando sarà installata una licenza.\r\n\r\nJBJ: no licence installed. PDFs stay in this folder and will be processed once a licence is installed.\r\n",
    }
}

// ───────────────────────────── execution slot ─────────────────────────────

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SlotOwner {
    #[default]
    Free,
    Manual,
    Hot,
}

/// At most one PDF job in the process, manual or hot folder.
#[derive(Default)]
pub struct ExecSlot(Mutex<SlotOwner>);

impl ExecSlot {
    fn guard(&self) -> MutexGuard<'_, SlotOwner> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Takes the slot for a manual job: `Err("hotBusy")` while a hot folder job runs.
    pub fn try_manual(&self) -> Result<(), &'static str> {
        let mut g = self.guard();
        match *g {
            SlotOwner::Free => {
                *g = SlotOwner::Manual;
                Ok(())
            }
            SlotOwner::Hot => Err("hotBusy"),
            SlotOwner::Manual => Err("busy"),
        }
    }

    pub fn end_manual(&self) {
        let mut g = self.guard();
        if *g == SlotOwner::Manual {
            *g = SlotOwner::Free;
        }
    }

    fn try_hot(&self) -> bool {
        let mut g = self.guard();
        if *g == SlotOwner::Free {
            *g = SlotOwner::Hot;
            true
        } else {
            false
        }
    }

    fn end_hot(&self) {
        let mut g = self.guard();
        if *g == SlotOwner::Hot {
            *g = SlotOwner::Free;
        }
    }

    pub fn owner(&self) -> SlotOwner {
        *self.guard()
    }
}

// ───────────────────────────── pure parts ─────────────────────────────

/// One PDF at a time, first come first served: the hot folders hold the turn while one of
/// their PDFs is in progress and, unless the queue is paused, while PDFs wait in it (arrived in
/// IN, also still being copied). A manual job starts only when they do not: it never jumps the
/// queue. Pausing the queue gives the turn back to manual work once the PDF in progress ends.
pub fn hot_holds_turn(active: bool, paused: bool, queued: usize) -> bool {
    active || (!paused && queued > 0)
}

/// A file name the watcher takes: a `.pdf` (any case), not hidden (`.x`, `._x`, `.DS_Store`),
/// not an Office lock (`~$x`) and not a partial copy (`.tmp`, `.part`, `.jbjtmp`).
pub fn is_candidate_name(name: &str) -> bool {
    if name.starts_with('.') || name.starts_with("~$") {
        return false;
    }
    let lower = name.to_lowercase();
    if [".tmp", ".part", ".jbjtmp"].iter().any(|e| lower.ends_with(e)) {
        return false;
    }
    lower.len() > 4 && lower.ends_with(".pdf")
}

/// One PDF found in an IN folder.
#[derive(Clone, Debug)]
pub struct Listed {
    pub folder_id: String,
    pub path: PathBuf,
    pub size: u64,
    pub mtime: SystemTime,
}

/// A PDF the watcher follows, from its arrival until it is taken.
#[derive(Clone, Debug)]
pub struct Tracked {
    pub seq: u64,
    pub folder_id: String,
    pub path: PathBuf,
    pub file: String,
    pub size: u64,
    pub mtime: SystemTime,
    /// Since when size and mtime have not changed.
    pub stable_since: Instant,
    /// Milliseconds since the epoch, first seen.
    pub since_ms: u64,
}

/// Arrival order and settling of the files in the IN folders (no I/O: fed with listings).
#[derive(Default, Debug)]
pub struct Watch {
    files: HashMap<PathBuf, Tracked>,
    next_seq: u64,
}

impl Watch {
    /// Takes the listing of every watched IN folder. Files no longer listed are forgotten; new
    /// ones get the next sequence numbers in order of modification time (so the files present at
    /// startup keep the order they were copied in). Returns true when the set of files changed.
    pub fn update(&mut self, listing: Vec<Listed>, now: Instant, now_ms: u64) -> bool {
        let listed: HashSet<PathBuf> = listing.iter().map(|l| l.path.clone()).collect();
        let before = self.files.len();
        self.files.retain(|p, _| listed.contains(p));
        let mut changed = self.files.len() != before;
        let mut new = Vec::new();
        for l in listing {
            match self.files.get_mut(&l.path) {
                Some(t) => {
                    if t.size != l.size || t.mtime != l.mtime {
                        t.size = l.size;
                        t.mtime = l.mtime;
                        t.stable_since = now;
                    }
                }
                None => new.push(l),
            }
        }
        new.sort_by(|a, b| a.mtime.cmp(&b.mtime).then_with(|| a.path.cmp(&b.path)));
        for l in new {
            self.next_seq += 1;
            let file = l.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            self.files.insert(
                l.path.clone(),
                Tracked { seq: self.next_seq, folder_id: l.folder_id, path: l.path, file, size: l.size, mtime: l.mtime, stable_since: now, since_ms: now_ms },
            );
            changed = true;
        }
        changed
    }

    /// Every followed file, first arrived first.
    pub fn queue(&self) -> Vec<&Tracked> {
        let mut v: Vec<&Tracked> = self.files.values().collect();
        v.sort_by_key(|t| t.seq);
        v
    }

    /// The files whose size and mtime have been stable for `settle`, first arrived first.
    pub fn ready(&self, now: Instant, settle: Duration) -> Vec<&Tracked> {
        self.queue().into_iter().filter(|t| now.saturating_duration_since(t.stable_since) >= settle).collect()
    }

    pub fn remove(&mut self, path: &Path) -> Option<Tracked> {
        self.files.remove(path)
    }

    /// Waits again for the file to settle (it could not be taken yet).
    pub fn restart_settling(&mut self, path: &Path, now: Instant) {
        if let Some(t) = self.files.get_mut(path) {
            t.stable_since = now;
        }
    }
}

/// The original name of a staged source (`in_<seq>_<name>` → `<name>`).
pub fn staged_original_name(staged: &str) -> Option<&str> {
    let rest = staged.strip_prefix("in_")?;
    let (seq, name) = rest.split_once('_')?;
    (!seq.is_empty() && seq.bytes().all(|b| b.is_ascii_digit()) && !name.is_empty()).then_some(name)
}

/// How a hot folder job ended.
#[derive(Debug)]
pub enum Outcome {
    Accepted(Summary),
    Warning(Summary),
    /// The job error ("code: detail").
    Error(String),
    Cancelled,
}

impl Outcome {
    pub fn from_result(r: Result<Summary, JobError>) -> Self {
        match r {
            Ok(s) if s.has_warnings() => Outcome::Warning(s),
            Ok(s) => Outcome::Accepted(s),
            Err(JobError::Cancelled) => Outcome::Cancelled,
            Err(e) => Outcome::Error(e.to_string()),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Outcome::Accepted(_) => "accepted",
            Outcome::Warning(_) => "warning",
            Outcome::Error(_) => "error",
            Outcome::Cancelled => "cancelled",
        }
    }
}

/// Where the files of a finished job went.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Sorted {
    pub pdf: Option<PathBuf>,
    pub log: Option<PathBuf>,
    pub source: Option<PathBuf>,
    pub debug: Option<PathBuf>,
}

/// The files of one job in the staging folder.
#[derive(Debug, Clone)]
pub struct Staged {
    /// Root of the hot folder.
    pub root: PathBuf,
    /// Original file name (`Libro.pdf`).
    pub file: String,
    pub source: PathBuf,
    pub output: PathBuf,
    pub debug: Option<PathBuf>,
}

impl Staged {
    pub fn new(root: &Path, file: &str, seq: u64) -> Self {
        let dir = root.join("IN").join(PROCESSING_DIR);
        Staged { root: root.to_path_buf(), file: file.to_string(), source: dir.join(format!("in_{seq}_{file}")), output: dir.join(format!("out_{seq}_{file}")), debug: None }
    }
}

fn split_name(file: &str) -> (String, String) {
    let p = Path::new(file);
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| file.to_string());
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (stem, ext)
}

/// A free stem in `dir` for the PDF (with its own extension), its `.log` and its debug folder.
fn paired_stem(dir: &Path, stem: &str, ext: &str) -> String {
    let mut exts: Vec<&str> = PAIRED.to_vec();
    if !ext.is_empty() && !exts.contains(&ext) {
        exts.push(ext);
    }
    disk::free_paired_stem(dir, stem, &exts)
}

/// Moves a file into a folder others read (OUT): an atomic rename, or across volumes a copy
/// under a hidden temporary name renamed at the end, so a RIP never sees half a PDF.
pub fn move_into_place(src: &Path, dst: &Path) -> std::io::Result<()> {
    if dst.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("{} already exists", dst.display())));
    }
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dst.with_file_name(format!(".{name}.jbjtmp"));
    let _ = std::fs::remove_file(&tmp);
    disk::move_file_safe(src, &tmp)?;
    if dst.exists() {
        let _ = disk::move_file_safe(&tmp, src);
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("{} already exists", dst.display())));
    }
    std::fs::rename(&tmp, dst)
}

/// Moves a folder (debug files): rename, else copy everything and remove the original.
fn move_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    if dst.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("{} already exists", dst.display())));
    }
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_dir(src, dst)?;
    std::fs::remove_dir_all(src)
}

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let to = dst.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &to)?;
        } else {
            std::fs::copy(e.path(), &to)?;
        }
    }
    Ok(())
}

fn write_new(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()
}

fn remove_staged_output(st: &Staged) {
    let _ = std::fs::remove_file(&st.output);
    let _ = std::fs::remove_file(job::temp_path(&st.output));
}

/// Sorts the files of a finished job (see the module doc). `report` is the text of the `.log`
/// written next to a WARNING / ERROR PDF. Never overwrites anything.
pub fn sort_outcome(st: &Staged, prefix: &str, kind: &str, report: &str) -> std::io::Result<Sorted> {
    let root = &st.root;
    let (stem, ext) = split_name(&st.file);
    let mut sorted = Sorted::default();
    let done_dir = root.join("DONE");
    let move_debug = |dir: &Path, stem: &str, sorted: &mut Sorted| {
        if let Some(d) = st.debug.as_ref().filter(|d| d.is_dir()) {
            let to = dir.join(disk::free_paired_stem(dir, &format!("{stem}_jbj_debug"), &[""]));
            if move_dir(d, &to).is_ok() {
                sorted.debug = Some(to);
            }
        }
    };
    match kind {
        "accepted" => {
            let out = disk::free_output_path(&root.join("OUT").join(format!("{prefix}{}", st.file)));
            move_into_place(&st.output, &out)?;
            sorted.pdf = Some(out);
            let done = disk::free_output_path(&done_dir.join(&st.file));
            disk::move_file_safe(&st.source, &done)?;
            let done_stem = done.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            move_debug(&done_dir, &done_stem, &mut sorted);
            sorted.source = Some(done);
        }
        "warning" => {
            let dir = root.join("WARNING");
            let s = paired_stem(&dir, &format!("{prefix}{stem}"), &ext);
            let pdf = dir.join(format!("{s}{ext}"));
            move_into_place(&st.output, &pdf)?;
            sorted.pdf = Some(pdf);
            let log = dir.join(format!("{s}.log"));
            write_new(&log, report)?;
            sorted.log = Some(log);
            move_debug(&dir, &s, &mut sorted);
            let done = disk::free_output_path(&done_dir.join(&st.file));
            disk::move_file_safe(&st.source, &done)?;
            sorted.source = Some(done);
        }
        "error" => {
            remove_staged_output(st);
            let dir = root.join("ERROR");
            let s = paired_stem(&dir, &stem, &ext);
            let pdf = dir.join(format!("{s}{ext}"));
            disk::move_file_safe(&st.source, &pdf)?;
            sorted.pdf = Some(pdf.clone());
            sorted.source = Some(pdf);
            let log = dir.join(format!("{s}.log"));
            write_new(&log, report)?;
            sorted.log = Some(log);
            move_debug(&dir, &s, &mut sorted);
        }
        _ => {
            // cancelled: back in IN under its own name, nothing else kept
            remove_staged_output(st);
            if let Some(d) = st.debug.as_ref().filter(|d| d.is_dir()) {
                let _ = std::fs::remove_dir_all(d);
            }
            let back = disk::free_output_path(&root.join("IN").join(&st.file));
            disk::move_file_safe(&st.source, &back)?;
            sorted.source = Some(back);
        }
    }
    Ok(sorted)
}

/// After a crash: puts the sources left in `IN/.jbj_processing/` back in `IN/` (numbered if
/// the name is taken) and deletes the outputs, temporary files and debug folders left there.
/// Returns what was done, one line per file, for the log.
pub fn recover(root: &Path) -> Vec<String> {
    let inbox = root.join("IN");
    let dir = inbox.join(PROCESSING_DIR);
    let mut lines = Vec::new();
    let Ok(entries) = std::fs::read_dir(&dir) else { return lines };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            if name.ends_with("_jbj_debug") && std::fs::remove_dir_all(&path).is_ok() {
                lines.push(format!("hot folder recovery: removed {}", path.display()));
            }
        } else if let Some(orig) = staged_original_name(&name) {
            let back = disk::free_output_path(&inbox.join(orig));
            match disk::move_file_safe(&path, &back) {
                Ok(()) => lines.push(format!("hot folder recovery: {} back to {}", path.display(), back.display())),
                Err(err) => lines.push(format!("hot folder recovery: cannot move {} back to IN: {err}", path.display())),
            }
        } else if (name.starts_with("out_") || name.ends_with(".jbjtmp")) && std::fs::remove_file(&path).is_ok() {
            lines.push(format!("hot folder recovery: removed {}", path.display()));
        }
    }
    let _ = std::fs::remove_dir(&dir); // only when empty
    lines
}

/// Creates IN, OUT, DONE, WARNING, ERROR in an existing root and checks that JBJ can write
/// there. Errors: "missing: <detail>" (the root is not there), "notWritable: <detail>".
pub fn ensure_dirs(root: &Path) -> Result<(), String> {
    if root.as_os_str().is_empty() {
        return Err("missing: no folder".into());
    }
    if !root.is_dir() {
        return Err(format!("missing: {}", root.display()));
    }
    for sub in HOT_SUBFOLDERS {
        std::fs::create_dir_all(root.join(sub)).map_err(|e| format!("notWritable: {}: {e}", root.join(sub).display()))?;
    }
    let probe = root.join("IN").join(format!(".jbj_write_test_{}", std::process::id()));
    write_new(&probe, "jbj").or_else(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { Ok(()) } else { Err(e) }).map_err(|e| format!("notWritable: {}: {e}", probe.display()))?;
    std::fs::remove_file(&probe).map_err(|e| format!("notWritable: {}: {e}", probe.display()))?;
    Ok(())
}

/// PDFs (not hidden, not partial) directly in `dir`.
fn count_pdfs(dir: &Path) -> u32 {
    std::fs::read_dir(dir)
        .map(|it| it.flatten().filter(|e| e.file_type().map(|t| !t.is_dir()).unwrap_or(false) && is_candidate_name(&e.file_name().to_string_lossy())).count() as u32)
        .unwrap_or(0)
}

pub fn folder_counts(root: &Path) -> HotCounts {
    HotCounts {
        in_: count_pdfs(&root.join("IN")),
        out: count_pdfs(&root.join("OUT")),
        done: count_pdfs(&root.join("DONE")),
        warning: count_pdfs(&root.join("WARNING")),
        error: count_pdfs(&root.join("ERROR")),
    }
}

fn list_inbox(folder_id: &str, root: &Path) -> std::io::Result<Vec<Listed>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(root.join("IN"))?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !is_candidate_name(&name) {
            continue;
        }
        let path = e.path();
        // follows links: a linked PDF is processed like a copied one
        let Ok(md) = std::fs::metadata(&path) else { continue };
        if !md.is_file() {
            continue;
        }
        out.push(Listed { folder_id: folder_id.to_string(), path, size: md.len(), mtime: md.modified().unwrap_or(UNIX_EPOCH) });
    }
    Ok(out)
}

/// The debug folder the job made next to the staged output (its name is sanitized by the job).
fn find_debug_dir(st: &Staged, seq: u64) -> Option<PathBuf> {
    let dir = st.output.parent()?;
    let prefix = format!("out_{seq}_");
    std::fs::read_dir(dir).ok()?.flatten().find_map(|e| {
        let n = e.file_name().to_string_lossy().into_owned();
        (n.starts_with(&prefix) && n.ends_with("_jbj_debug") && e.path().is_dir()).then(|| e.path())
    })
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// ───────────────────────────── the .log report ─────────────────────────────

fn join_pages(p: &[u32]) -> String {
    p.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", ")
}

/// Short English summary of the warnings (history message).
pub fn warning_summary(s: &Summary) -> String {
    let mut parts = Vec::new();
    if !s.untouched_pages.is_empty() {
        parts.push(format!("pages left untouched (unsupported 1-bit format): {}", join_pages(&s.untouched_pages)));
    }
    if !s.unreadable_pages.is_empty() {
        parts.push(format!("pages with unreadable content left untouched: {}", join_pages(&s.unreadable_pages)));
    }
    if !s.presence_unverified_pages.is_empty() {
        parts.push(format!("pages the presence check could not verify: {}", join_pages(&s.presence_unverified_pages)));
    }
    if s.left_unsupported > 0 {
        parts.push(format!("{} unsupported image(s) left as they are", s.left_unsupported));
    }
    if s.inline_images > 0 {
        parts.push(format!("{} inline image(s) left as they are", s.inline_images));
    }
    if s.special_bitmaps > 0 {
        parts.push(format!("{} bitmap(s) in Type 3 fonts, soft masks or annotations left as they are", s.special_bitmaps));
    }
    parts.join("; ")
}

/// The lines "to check" of a warning report, in the app language.
fn warning_lines(en: bool, s: &Summary) -> Vec<String> {
    let mut v = Vec::new();
    for p in &s.untouched_pages {
        v.push(if en {
            format!("Page {p}: a 1-bit image in an unsupported format (e.g. JBIG2 with the JBIG2 option off): the whole page was left as it was.")
        } else {
            format!("Pagina {p}: un'immagine 1-bit in un formato non supportato (es. JBIG2 con l'opzione JBIG2 spenta): la pagina è stata lasciata com'era.")
        });
    }
    for p in &s.unreadable_pages {
        v.push(if en {
            format!("Page {p}: its content cannot be read: the page was left as it was.")
        } else {
            format!("Pagina {p}: il contenuto non si legge: la pagina è stata lasciata com'era.")
        });
    }
    for p in &s.presence_unverified_pages {
        v.push(if en {
            format!("Page {p}: a resampled image could not be verified automatically: check it by eye.")
        } else {
            format!("Pagina {p}: un'immagine ricampionata non si è potuta verificare in automatico: controllala a vista.")
        });
    }
    let n = |count: usize, it: &str, en_s: &str| if en { en_s.replace("{n}", &count.to_string()) } else { it.replace("{n}", &count.to_string()) };
    if s.left_unsupported > 0 {
        v.push(n(s.left_unsupported, "Immagini non supportate lasciate com'erano: {n}.", "Unsupported images left as they were: {n}."));
    }
    if s.inline_images > 0 {
        v.push(n(s.inline_images, "Immagini in linea (BI … EI) lasciate com'erano: {n}.", "Inline images (BI … EI) left as they were: {n}."));
    }
    if s.special_bitmaps > 0 {
        v.push(n(
            s.special_bitmaps,
            "Bitmap in font Type 3, maschere morbide o annotazioni lasciate com'erano: {n}.",
            "Bitmaps in Type 3 fonts, soft masks or annotations left as they were: {n}.",
        ));
    }
    v
}

/// A plain sentence for a job error code.
fn error_sentence(en: bool, message: &str) -> &'static str {
    let code = message.split(':').next().unwrap_or("").trim();
    match (code, en) {
        ("encrypted", false) => "Il PDF è protetto (cifrato): JBJ non elabora i PDF cifrati.",
        ("encrypted", true) => "The PDF is protected (encrypted): JBJ does not process encrypted PDFs.",
        ("noPages", false) => "Il PDF non contiene pagine.",
        ("noPages", true) => "The PDF has no pages.",
        ("open", false) => "Il file non si apre come PDF: è danneggiato o non è un PDF.",
        ("open", true) => "The file does not open as a PDF: it is damaged or not a PDF.",
        ("unreadablePage", false) => "Una pagina del PDF non si legge.",
        ("unreadablePage", true) => "A page of the PDF cannot be read.",
        ("image", false) => "Un'immagine del PDF è danneggiata o non si può elaborare.",
        ("image", true) => "An image of the PDF is damaged or cannot be processed.",
        ("tooLarge", false) => "Un'immagine è troppo grande per la memoria disponibile.",
        ("tooLarge", true) => "An image is too large for the available memory.",
        ("noSpace", false) => "Non c'è abbastanza spazio libero sul disco.",
        ("noSpace", true) => "There is not enough free disk space.",
        ("write", false) => "Il PDF elaborato non si è potuto scrivere.",
        ("write", true) => "The processed PDF could not be written.",
        ("rewrite", false) => "Le pagine non si sono potute riscrivere.",
        ("rewrite", true) => "The pages could not be rewritten.",
        ("presence" | "structure" | "conformanceOverlay" | "conformanceImage" | "conformanceInternal", false) => {
            "Il controllo prima del salvataggio ha trovato una differenza: il PDF elaborato non è stato salvato."
        }
        ("presence" | "structure" | "conformanceOverlay" | "conformanceImage" | "conformanceInternal", true) => {
            "The check before saving found a difference: the processed PDF was not saved."
        }
        ("sort", false) => "Il file non si è potuto spostare nella sua cartella.",
        ("sort", true) => "The file could not be moved to its folder.",
        (_, false) => "L'elaborazione si è fermata per un errore.",
        (_, true) => "Processing stopped because of an error.",
    }
}

/// The text of the `.log` saved next to a WARNING / ERROR PDF (plain UTF-8).
pub fn report_text(lang: &str, folder: &HotFolder, file: &str, outcome: &Outcome, lines: &[String]) -> String {
    let en = lang == "en";
    let mut t = String::new();
    let label = |it: &str, e: &str| if en { e.to_string() } else { it.to_string() };
    t.push_str(&format!("JBJ {} — Hot Folder\n\n", env!("CARGO_PKG_VERSION")));
    t.push_str(&format!("{:<13}{file}\n", label("File:", "File:")));
    t.push_str(&format!("{:<13}{} ({})\n", "Hot Folder:", folder.name, folder.path));
    t.push_str(&format!("{:<13}{} — {} × {} dpi\n", label("Stampante:", "Printer:"), folder.printer_name, folder.printer_x, folder.printer_y));
    t.push_str(&format!("{:<13}{}\n", label("Data:", "Date:"), crate::log::now_stamp()));
    let (result, sentence, body): (String, String, Vec<String>) = match outcome {
        Outcome::Warning(s) => (
            label("Completato con avvisi (WARNING)", "Completed with warnings (WARNING)"),
            label(
                "Il PDF è stato elaborato, ma alcune parti sono rimaste com'erano o non si sono potute verificare: controlla queste pagine prima di stampare.",
                "The PDF was processed, but some parts were left as they were or could not be verified: check these pages before printing.",
            ),
            {
                let mut b = vec![label("Da controllare:", "To check:")];
                b.extend(warning_lines(en, s).into_iter().map(|l| format!("  - {l}")));
                b
            },
        ),
        Outcome::Error(msg) => (
            label("Errore (ERROR)", "Error (ERROR)"),
            format!("{} {}", error_sentence(en, msg), label("Il PDF originale è in questa cartella, non è stato modificato.", "The original PDF is in this folder, unchanged.")),
            vec![format!("{} {msg}", label("Errore:", "Error:"))],
        ),
        Outcome::Accepted(_) => (label("Accettato", "Accepted"), String::new(), Vec::new()),
        Outcome::Cancelled => (label("Interrotto", "Stopped"), String::new(), Vec::new()),
    };
    t.push_str(&format!("{:<13}{result}\n\n", label("Esito:", "Outcome:")));
    if !sentence.is_empty() {
        t.push_str(&sentence);
        t.push_str("\n\n");
    }
    for l in body {
        t.push_str(&l);
        t.push('\n');
    }
    t.push_str(&format!("\n{}\n", label("Diario del lavoro:", "Job log:")));
    for l in lines {
        t.push_str("  ");
        t.push_str(l);
        t.push('\n');
    }
    t
}

// ───────────────────────────── processing one file ─────────────────────────────

/// Runs the job of one staged file and sorts the result. `progress` gets every job progress.
/// Returns the history entry (None when cancelled: the source went back to IN).
#[allow(clippy::too_many_arguments)]
pub fn process_staged(
    permit: &JobPermit,
    folder: &HotFolder,
    language: &str,
    mut st: Staged,
    seq: u64,
    log_dir: Option<&Path>,
    cancel: &AtomicBool,
    progress: &(dyn Fn(job::Progress) + Sync),
) -> Option<HotHistoryEntry> {
    let t0 = Instant::now();
    let log = Log::open_capturing(log_dir, folder.debug);
    log.line(&format!("HOT FOLDER «{}» ({}): {}", folder.name, st.root.display(), st.file));
    if let Some(l) = &permit.licence {
        log.line(l);
    }
    let settings = folder.to_job_settings(language);
    let input = job::JobInput { input: st.source.clone(), output: st.output.clone(), settings: &settings, copy_if_unchanged: true };
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job::run(input, cancel, &log, progress)));
    let result = match run {
        Ok(r) => r,
        Err(_) => Err(JobError::Failed("internal", "the job stopped unexpectedly".into())),
    };
    if let Err(e) = &result {
        log.line(&format!("JOB stopped: {e}"));
    }
    st.debug = find_debug_dir(&st, seq);
    let outcome = Outcome::from_result(result);
    let kind = outcome.kind();
    log.line(&format!("HOT FOLDER outcome: {kind}"));
    let lines = log.take_lines();
    let report = report_text(language, folder, &st.file, &outcome, &lines);
    let mut sorted = sort_outcome(&st, &folder.output_prefix, kind, &report);
    if let Err(e) = &sorted {
        log.line(&format!("HOT FOLDER cannot sort {}: {e}", st.file));
    }
    // the staging folder exists only while a PDF is processed (removed only when empty)
    let remove_staging = || {
        if let Some(d) = st.source.parent() {
            let _ = std::fs::remove_dir(d);
        }
    };
    if matches!(outcome, Outcome::Cancelled) {
        remove_staging();
        return None;
    }
    let (outcome_s, mut message, notes) = match &outcome {
        Outcome::Accepted(s) => ("accepted", String::new(), HotNotes::from_summary(s)),
        Outcome::Warning(s) => ("warning", warning_summary(s), HotNotes::from_summary(s)),
        Outcome::Error(m) => ("error", m.clone(), HotNotes::default()),
        Outcome::Cancelled => unreachable!(),
    };
    let mut outcome_s = outcome_s.to_string();
    if let Err(e) = &sorted {
        // could not reach OUT / WARNING / DONE: the source goes to ERROR if it is still staged
        let msg = format!("sort: {e}");
        if st.source.exists() {
            let failed = Outcome::Error(msg.clone());
            let report = report_text(language, folder, &st.file, &failed, &lines);
            sorted = sort_outcome(&st, &folder.output_prefix, "error", &report);
        }
        outcome_s = "error".into();
        message = msg;
    }
    remove_staging();
    let sorted = sorted.unwrap_or_default();
    let shown = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string());
    Some(HotHistoryEntry {
        at: now_ms(),
        folder_id: folder.id.clone(),
        folder_name: folder.name.clone(),
        file: st.file.clone(),
        outcome: outcome_s,
        seconds: t0.elapsed().as_secs_f64(),
        message,
        notes,
        pdf: shown(&sorted.pdf),
        log: shown(&sorted.log),
    })
}

// ───────────────────────────── the engine ─────────────────────────────

#[derive(Default, Clone, Copy)]
struct FolderRt {
    checked_gen: u64,
    ok: bool,
}

#[derive(Default)]
struct State {
    folders: Vec<HotFolder>,
    language: String,
    gen: u64,
    paused: bool,
    stop: bool,
    active: Option<ActiveHotJob>,
    cancel: Option<Arc<AtomicBool>>,
    watch: Watch,
    history: VecDeque<HotHistoryEntry>,
    status: Vec<HotFolderStatus>,
    rt: HashMap<String, FolderRt>,
    /// Static problems (no path, overlap) of the current configuration.
    static_problem: HashMap<String, Option<&'static str>>,
    static_gen: u64,
    recovered: HashSet<PathBuf>,
    /// Why the licence stops the queue (None = processing allowed or not checked yet).
    licence_block: Option<Refusal>,
    licence_checked: bool,
    /// Roots whose IN holds the licence notice.
    notices: HashSet<PathBuf>,
}

struct Inner {
    state: Mutex<State>,
    cv: Condvar,
    slot: ExecSlot,
    events: HotEvents,
    opts: HotOptions,
    last: Mutex<Option<HotFolderSnapshot>>,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn snapshot_of(&self, st: &State) -> HotFolderSnapshot {
        let names: HashMap<&str, &str> = st.folders.iter().map(|f| (f.id.as_str(), f.name.as_str())).collect();
        let queued = st.watch.queue().len();
        HotFolderSnapshot {
            paused: st.paused,
            manual_running: self.slot.owner() == SlotOwner::Manual,
            manual_blocked: hot_holds_turn(st.active.is_some(), st.paused, queued),
            licence_blocked: st.licence_block.map(|r| r.code().to_string()),
            active: st.active.clone(),
            queue: st
                .watch
                .queue()
                .into_iter()
                .map(|t| QueuedHotFile {
                    seq: t.seq,
                    folder_id: t.folder_id.clone(),
                    folder_name: names.get(t.folder_id.as_str()).map(|s| s.to_string()).unwrap_or_default(),
                    file: t.file.clone(),
                    since: t.since_ms,
                })
                .collect(),
            folders: st.status.clone(),
            history: st.history.iter().cloned().collect(),
        }
    }

    fn snapshot(&self) -> HotFolderSnapshot {
        let st = self.lock();
        self.snapshot_of(&st)
    }

    /// Emits `hotfolder-state` when something but the progress of the active job changed.
    fn publish(&self, force: bool) -> HotFolderSnapshot {
        let snap = self.snapshot();
        let mut key = snap.clone();
        if let Some(a) = key.active.as_mut() {
            a.phase.clear();
            a.done = 0;
            a.total = 0;
            a.percent = 0.0;
        }
        let changed = {
            let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
            let changed = force || last.as_ref() != Some(&key);
            if changed {
                *last = Some(key);
            }
            changed
        };
        if changed {
            (self.events.on_state)(&snap);
        }
        snap
    }
}

/// The hot folder engine: one watcher thread, at most one job thread.
pub struct HotEngine {
    inner: Arc<Inner>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl HotEngine {
    pub fn new(opts: HotOptions, events: HotEvents) -> Self {
        HotEngine {
            inner: Arc::new(Inner { state: Mutex::new(State::default()), cv: Condvar::new(), slot: ExecSlot::default(), events, opts, last: Mutex::new(None) }),
            thread: Mutex::new(None),
        }
    }

    /// The folders to watch and the app language ("it" | "en") of the reports; wakes the watcher.
    /// A job in progress keeps the options it started with.
    pub fn configure(&self, folders: &[HotFolder], language: &str) {
        {
            let mut st = self.inner.lock();
            if st.folders.as_slice() != folders || st.language != language {
                st.folders = folders.to_vec();
                st.language = language.to_string();
                st.gen += 1;
            }
        }
        self.inner.cv.notify_all();
    }

    /// Starts the watcher (once).
    pub fn start(&self) {
        let mut t = self.thread.lock().unwrap_or_else(|p| p.into_inner());
        if t.is_some() {
            return;
        }
        self.inner.lock().stop = false;
        let inner = self.inner.clone();
        *t = Some(std::thread::Builder::new().name("jbj-hotfolder".into()).spawn(move || watcher(inner)).expect("hot folder thread"));
    }

    /// Stops cleanly: the PDF in progress is cancelled (its source goes back to IN, temporary
    /// files removed) and the watcher ends. Waits at most `timeout`; true if everything ended.
    pub fn shutdown(&self, timeout: Duration) -> bool {
        {
            let mut st = self.inner.lock();
            st.stop = true;
            if let Some(c) = &st.cancel {
                c.store(true, Ordering::Relaxed);
            }
        }
        self.inner.cv.notify_all();
        let Some(h) = self.thread.lock().unwrap_or_else(|p| p.into_inner()).take() else { return true };
        let deadline = Instant::now() + timeout;
        while !h.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        if h.is_finished() {
            let _ = h.join();
            true
        } else {
            false
        }
    }

    pub fn snapshot(&self) -> HotFolderSnapshot {
        self.inner.snapshot()
    }

    /// Pause: the PDF in progress completes, the queue waits.
    pub fn set_paused(&self, paused: bool) -> HotFolderSnapshot {
        self.inner.lock().paused = paused;
        self.inner.cv.notify_all();
        self.inner.publish(false)
    }

    /// Cancels the PDF in progress (back to IN) and pauses the queue.
    pub fn stop_job(&self) -> HotFolderSnapshot {
        {
            let mut st = self.inner.lock();
            st.paused = true;
            if let Some(c) = &st.cancel {
                c.store(true, Ordering::Relaxed);
            }
        }
        self.inner.cv.notify_all();
        self.inner.publish(false)
    }

    pub fn clear_history(&self) -> HotFolderSnapshot {
        self.inner.lock().history.clear();
        self.inner.publish(false)
    }

    /// Takes the execution slot for a manual job: `Err("hotBusy")` while the hot folders hold
    /// the turn ([`hot_holds_turn`]). Checked under the state lock, so a PDF that ends never
    /// lets a manual job in ahead of the next one in the queue.
    pub fn begin_manual(&self) -> Result<(), &'static str> {
        {
            let st = self.inner.lock();
            if hot_holds_turn(st.active.is_some(), st.paused, st.watch.queue().len()) {
                return Err("hotBusy");
            }
            self.inner.slot.try_manual()?;
        }
        self.inner.publish(false);
        Ok(())
    }

    /// Releases the slot of a manual job; the queue resumes at once.
    pub fn end_manual(&self) {
        self.inner.slot.end_manual();
        self.inner.cv.notify_all();
        self.inner.publish(false);
    }

    pub fn slot_owner(&self) -> SlotOwner {
        self.inner.slot.owner()
    }

    /// Wakes the watcher now (instead of at the next poll).
    pub fn wake(&self) {
        self.inner.cv.notify_all();
    }
}

impl Drop for HotEngine {
    fn drop(&mut self) {
        self.shutdown(Duration::from_secs(30));
    }
}

/// One pass over the folders: checks, recovery, counts, listing (I/O without the state lock).
fn refresh(inner: &Inner, log: &Log) {
    let (folders, gen, rt, static_problem, static_gen, recovered) = {
        let st = inner.lock();
        (st.folders.clone(), st.gen, st.rt.clone(), st.static_problem.clone(), st.static_gen, st.recovered.clone())
    };
    let static_problem = if static_gen == gen && static_problem.len() == folders.len() {
        static_problem
    } else {
        folders
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let p = if f.path.trim().is_empty() {
                    Some("noPath")
                } else if folders[..i].iter().any(|o| !o.path.trim().is_empty() && hot_paths_overlap(&o.path, &f.path)) {
                    Some("overlap")
                } else {
                    None
                };
                (f.id.clone(), p)
            })
            .collect::<HashMap<_, _>>()
    };
    let mut new_rt = HashMap::new();
    let mut statuses = Vec::with_capacity(folders.len());
    let mut listing = Vec::new();
    let mut newly_recovered = Vec::new();
    for f in &folders {
        let root = PathBuf::from(&f.path);
        let mut problem: Option<String> = static_problem.get(&f.id).copied().flatten().map(str::to_string);
        let prev = rt.get(&f.id).copied().unwrap_or_default();
        let mut cur = FolderRt { checked_gen: gen, ok: false };
        if problem.is_none() && !root.is_dir() {
            problem = Some("missing".into());
        }
        if problem.is_none() && f.enabled {
            let needs_check = prev.checked_gen != gen || !prev.ok || !root.join("IN").is_dir();
            if needs_check {
                if let Err(e) = ensure_dirs(&root) {
                    problem = Some(e.split(':').next().unwrap_or("notWritable").to_string());
                    if !prev.ok && prev.checked_gen == gen {
                        // already reported for this configuration
                    } else {
                        log.line(&format!("hot folder «{}»: {e}", f.name));
                    }
                }
            }
            if problem.is_none() {
                cur.ok = true;
                if !recovered.contains(&root) {
                    for l in recover(&root) {
                        log.line(&l);
                    }
                    newly_recovered.push(root.clone());
                }
                match list_inbox(&f.id, &root) {
                    Ok(mut l) => listing.append(&mut l),
                    Err(e) => {
                        cur.ok = false;
                        problem = Some(if root.is_dir() { "notWritable" } else { "missing" }.into());
                        log.line(&format!("hot folder «{}»: cannot list IN: {e}", f.name));
                    }
                }
            }
        }
        let counts = if root.as_os_str().is_empty() || !root.is_dir() { HotCounts::default() } else { folder_counts(&root) };
        new_rt.insert(f.id.clone(), cur);
        statuses.push(HotFolderStatus { id: f.id.clone(), name: f.name.clone(), enabled: f.enabled, path: f.path.clone(), counts, problem });
    }
    let mut st = inner.lock();
    if st.gen != gen {
        return; // the configuration changed meanwhile: the next pass uses the new one
    }
    st.static_problem = static_problem;
    st.static_gen = gen;
    st.rt = new_rt;
    st.status = statuses;
    st.recovered.extend(newly_recovered);
    st.watch.update(listing, Instant::now(), now_ms());
}

/// Records whether the licence stops the queue and keeps the notice in the IN folders that
/// can be written (added to folders switched on later, removed when processing is allowed).
fn set_licence_block(inner: &Inner, block: Option<Refusal>, log: &Log) {
    let (changed, roots, existing) = {
        let mut st = inner.lock();
        let changed = st.licence_block != block || !st.licence_checked;
        if changed && st.licence_checked {
            log.line(&match block {
                Some(r) => format!("hot folder: processing stopped by the licence ({})", r.code()),
                None => "hot folder: licence valid, processing resumes".to_string(),
            });
        }
        st.licence_block = block;
        st.licence_checked = true;
        let roots: Vec<PathBuf> = st.folders.iter().filter(|f| f.enabled && st.rt.get(&f.id).is_some_and(|r| r.ok)).map(|f| PathBuf::from(&f.path)).collect();
        (changed, roots, st.notices.clone())
    };
    let mut notices = existing;
    match block {
        Some(r) => {
            let todo: Vec<&PathBuf> = roots.iter().filter(|r| changed || !notices.contains(*r)).collect();
            for root in todo {
                if std::fs::write(root.join("IN").join(LICENCE_NOTICE), licence_notice_text(r)).is_ok() {
                    notices.insert(root.clone());
                }
            }
        }
        None if changed || !notices.is_empty() => {
            // also a notice left by an earlier run
            for root in roots.iter().chain(notices.iter()).collect::<HashSet<_>>() {
                let _ = std::fs::remove_file(root.join("IN").join(LICENCE_NOTICE));
            }
            notices.clear();
        }
        None => {}
    }
    inner.lock().notices = notices;
    if changed {
        inner.publish(false);
    }
}

/// Takes the next ready file if nothing is running, the queue is not paused and the slot is
/// free; moves it into the staging folder and starts its job thread.
fn try_start(inner: &Arc<Inner>, log: &Log) -> Option<std::thread::JoinHandle<()>> {
    if inner.lock().active.is_some() {
        return None;
    }
    let permit = match (inner.opts.authorize.0)() {
        Ok(p) => {
            set_licence_block(inner, None, log);
            p
        }
        Err(r) => {
            set_licence_block(inner, Some(r), log);
            return None; // the PDFs wait in IN
        }
    };
    let candidates: Vec<Tracked> = {
        let st = inner.lock();
        if st.paused || st.stop || st.active.is_some() {
            return None;
        }
        st.watch.ready(Instant::now(), inner.opts.settle).into_iter().cloned().collect()
    };
    for t in candidates {
        // still being written (Windows lock) or gone
        if std::fs::File::open(&t.path).is_err() {
            inner.lock().watch.restart_settling(&t.path, Instant::now());
            continue;
        }
        if !inner.slot.try_hot() {
            return None; // a manual job runs: wait without loading anything
        }
        let mut st = inner.lock();
        let folder = st.folders.iter().find(|f| f.id == t.folder_id && f.enabled).cloned();
        let ok = st.rt.get(&t.folder_id).is_some_and(|r| r.ok);
        let (Some(folder), true, false, false, None) = (folder, ok, st.paused, st.stop, st.active.as_ref()) else {
            drop(st);
            inner.slot.end_hot();
            return None;
        };
        let root = PathBuf::from(&folder.path);
        let staged = Staged::new(&root, &t.file, t.seq);
        let moved = std::fs::create_dir_all(staged.source.parent().unwrap_or(&root)).and_then(|_| disk::move_file_safe(&t.path, &staged.source));
        if let Err(e) = moved {
            log.line(&format!("hot folder «{}»: cannot take {}: {e}", folder.name, t.path.display()));
            st.watch.restart_settling(&t.path, Instant::now());
            drop(st);
            inner.slot.end_hot();
            continue;
        }
        st.watch.remove(&t.path);
        let cancel = Arc::new(AtomicBool::new(false));
        st.cancel = Some(cancel.clone());
        st.active = Some(ActiveHotJob {
            folder_id: folder.id.clone(),
            folder_name: folder.name.clone(),
            file: t.file.clone(),
            started_at: now_ms(),
            phase: "read".into(),
            done: 0,
            total: 1,
            percent: 0.0,
            conformance: folder.conformance_check,
        });
        let language = st.language.clone();
        drop(st);
        inner.publish(false);
        let job_inner = inner.clone();
        let seq = t.seq;
        let spawned = std::thread::Builder::new().name("jbj-hotfolder-job".into()).spawn(move || {
            let inner = job_inner;
            let last = Mutex::new((Instant::now(), ""));
            let file = staged.file.clone();
            let progress = |p: job::Progress| {
                if let Some(a) = inner.lock().active.as_mut() {
                    a.phase = p.phase.to_string();
                    a.done = p.done;
                    a.total = p.total;
                    a.percent = p.percent;
                }
                let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
                // throttle, but never skip a phase change or the end of a phase
                if l.1 != p.phase || p.done == p.total || l.0.elapsed().as_millis() > 60 {
                    *l = (Instant::now(), p.phase);
                    (inner.events.on_progress)(&HotProgress { folder_id: folder.id.clone(), file: file.clone(), phase: p.phase, done: p.done, total: p.total, percent: p.percent });
                }
            };
            let entry = process_staged(&permit, &folder, &language, staged, seq, inner.opts.log_dir.as_deref(), &cancel, &progress);
            {
                let mut st = inner.lock();
                st.active = None;
                st.cancel = None;
                if let Some(e) = entry {
                    st.history.push_front(e);
                    st.history.truncate(HISTORY_MAX);
                }
                // with the state lock: `begin_manual` sees the slot free only together with
                // the queue, never in between
                inner.slot.end_hot();
                // the folder counts changed with the sorting: the watcher, woken below, refreshes them
            }
            inner.cv.notify_all();
        });
        return match spawned {
            Ok(h) => Some(h),
            Err(e) => {
                log.line(&format!("hot folder: cannot start the job thread: {e}"));
                let mut st = inner.lock();
                st.active = None;
                st.cancel = None;
                drop(st);
                inner.slot.end_hot();
                None
            }
        };
    }
    None
}

fn watcher(inner: Arc<Inner>) {
    let log = Log::open(inner.opts.log_dir.as_deref(), false);
    let mut job: Option<std::thread::JoinHandle<()>> = None;
    loop {
        if inner.lock().stop {
            break;
        }
        if job.as_ref().is_some_and(|h| h.is_finished()) {
            if let Some(h) = job.take() {
                let _ = h.join();
            }
        }
        refresh(&inner, &log);
        if job.is_none() {
            job = try_start(&inner, &log);
        }
        inner.publish(false);
        let st = inner.lock();
        if st.stop {
            break;
        }
        // woken at once by a settings change, a finished job, pause / resume, the end of a manual job
        let _ = inner.cv.wait_timeout(st, inner.opts.poll);
    }
    if let Some(h) = job.take() {
        let _ = h.join(); // cancelled by `shutdown`: its source goes back to IN
    }
    inner.publish(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("jbj-hot-unit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn filters_hidden_partial_and_non_pdf_files() {
        for ok in ["Libro.pdf", "LIBRO.PDF", "a b (2).Pdf", "x.tmp.pdf"] {
            assert!(is_candidate_name(ok), "{ok}");
        }
        for no in [".DS_Store", "._Libro.pdf", ".hidden.pdf", ".jbj_processing", "~$Libro.pdf", "Libro.pdf.tmp", "Libro.pdf.part", "Libro.pdf.jbjtmp", "Libro.PART", "Libro.txt", "pdf", ".pdf", "Libro"] {
            assert!(!is_candidate_name(no), "{no}");
        }
    }

    fn listed(folder: &str, name: &str, size: u64, mtime_s: u64) -> Listed {
        Listed { folder_id: folder.into(), path: PathBuf::from(format!("/r/{folder}/IN/{name}")), size, mtime: UNIX_EPOCH + Duration::from_secs(mtime_s) }
    }

    #[test]
    fn a_file_is_ready_only_after_it_stops_changing() {
        let settle = Duration::from_millis(1500);
        let t0 = Instant::now();
        let mut w = Watch::default();
        assert!(w.update(vec![listed("a", "x.pdf", 10, 100)], t0, 0));
        assert!(w.ready(t0 + Duration::from_millis(1000), settle).is_empty());
        // still growing at 1.0 s: the clock starts again
        assert!(!w.update(vec![listed("a", "x.pdf", 20, 101)], t0 + Duration::from_millis(1000), 0));
        assert!(w.ready(t0 + Duration::from_millis(2000), settle).is_empty());
        assert_eq!(w.ready(t0 + Duration::from_millis(2500), settle).len(), 1);
        // same size, newer mtime: changed too
        w.update(vec![listed("a", "x.pdf", 20, 102)], t0 + Duration::from_millis(2600), 0);
        assert!(w.ready(t0 + Duration::from_millis(3000), settle).is_empty());
        // gone from IN: forgotten
        assert!(w.update(vec![], t0 + Duration::from_millis(3000), 0));
        assert!(w.queue().is_empty());
    }

    #[test]
    fn fifo_across_folders_startup_by_mtime_then_arrival() {
        let t0 = Instant::now();
        let mut w = Watch::default();
        // present at startup: ordered by modification time, whatever the folder
        w.update(vec![listed("a", "late.pdf", 1, 300), listed("b", "early.pdf", 1, 100), listed("a", "mid.pdf", 1, 200)], t0, 0);
        let names: Vec<&str> = w.queue().iter().map(|t| t.file.as_str()).collect();
        assert_eq!(names, ["early.pdf", "mid.pdf", "late.pdf"]);
        // arriving later: after them even with an older mtime (copied keeping its date)
        let mut l: Vec<Listed> = vec![listed("a", "late.pdf", 1, 300), listed("b", "early.pdf", 1, 100), listed("a", "mid.pdf", 1, 200)];
        l.push(listed("b", "old-date.pdf", 1, 5));
        w.update(l.clone(), t0 + Duration::from_secs(1), 0);
        let q = w.queue();
        assert_eq!(q.last().unwrap().file, "old-date.pdf");
        let seqs: Vec<u64> = q.iter().map(|t| t.seq).collect();
        assert_eq!(seqs, [1, 2, 3, 4]);
        // the ready list keeps the same order
        let ready: Vec<&str> = w.ready(t0 + Duration::from_secs(5), Duration::from_millis(1500)).iter().map(|t| t.file.as_str()).collect();
        assert_eq!(ready, ["early.pdf", "mid.pdf", "late.pdf", "old-date.pdf"]);
        // taken: the next one is first; sequence numbers are never reused
        w.remove(Path::new("/r/b/IN/early.pdf"));
        l.retain(|x| !x.path.ends_with("early.pdf"));
        l.push(listed("a", "new.pdf", 1, 1));
        w.update(l, t0 + Duration::from_secs(6), 0);
        assert_eq!(w.queue().first().unwrap().file, "mid.pdf");
        assert_eq!(w.queue().last().unwrap().seq, 5);
    }

    #[test]
    fn staged_names_round_trip() {
        let st = Staged::new(Path::new("/root"), "Libro_1.pdf", 42);
        assert_eq!(st.source, Path::new("/root/IN/.jbj_processing/in_42_Libro_1.pdf"));
        assert_eq!(st.output, Path::new("/root/IN/.jbj_processing/out_42_Libro_1.pdf"));
        assert_eq!(staged_original_name("in_42_Libro_1.pdf"), Some("Libro_1.pdf"));
        assert_eq!(staged_original_name("in__x.pdf"), None);
        assert_eq!(staged_original_name("in_4a_x.pdf"), None);
        assert_eq!(staged_original_name("out_4_x.pdf"), None);
    }

    fn stage(root: &Path, file: &str, seq: u64, with_output: bool) -> Staged {
        ensure_dirs(root).unwrap();
        let st = Staged::new(root, file, seq);
        std::fs::create_dir_all(st.source.parent().unwrap()).unwrap();
        std::fs::write(&st.source, b"source").unwrap();
        if with_output {
            std::fs::write(&st.output, b"output").unwrap();
        }
        st
    }

    #[test]
    fn sorting_never_overwrites_and_pairs_pdf_and_log() {
        let root = tmpdir("sort");
        // accepted twice with the same name: numbered in OUT and DONE
        for seq in 1..=2 {
            let st = stage(&root, "Libro.pdf", seq, true);
            let s = sort_outcome(&st, "", "accepted", "").unwrap();
            let expect = if seq == 1 { "Libro.pdf" } else { "Libro (2).pdf" };
            assert_eq!(s.pdf.unwrap(), root.join("OUT").join(expect));
            assert_eq!(s.source.unwrap(), root.join("DONE").join(expect));
            assert!(s.log.is_none());
        }
        assert_eq!(std::fs::read(root.join("OUT/Libro (2).pdf")).unwrap(), b"output");
        assert_eq!(std::fs::read(root.join("DONE/Libro.pdf")).unwrap(), b"source");
        // prefix only on the output
        let st = stage(&root, "Cover.PDF", 3, true);
        let s = sort_outcome(&st, "P_", "accepted", "").unwrap();
        assert_eq!(s.pdf.unwrap(), root.join("OUT/P_Cover.PDF"));
        assert_eq!(s.source.unwrap(), root.join("DONE/Cover.PDF"));
        // warning: a lone log already takes number 1
        std::fs::write(root.join("WARNING/Libro.log"), b"old").unwrap();
        let st = stage(&root, "Libro.pdf", 4, true);
        let s = sort_outcome(&st, "", "warning", "report").unwrap();
        assert_eq!(s.pdf.unwrap(), root.join("WARNING/Libro (2).pdf"));
        assert_eq!(s.log.unwrap(), root.join("WARNING/Libro (2).log"));
        assert_eq!(s.source.unwrap(), root.join("DONE/Libro (3).pdf"));
        assert_eq!(std::fs::read(root.join("WARNING/Libro.log")).unwrap(), b"old");
        // error twice: source + log, numbered together; nothing in OUT
        for seq in 5..=6 {
            let st = stage(&root, "Bad.pdf", seq, false);
            let s = sort_outcome(&st, "P_", "error", "boom").unwrap();
            let stem = if seq == 5 { "Bad" } else { "Bad (2)" };
            assert_eq!(s.pdf.unwrap(), root.join(format!("ERROR/{stem}.pdf")));
            assert_eq!(std::fs::read_to_string(root.join(format!("ERROR/{stem}.log"))).unwrap(), "boom");
        }
        assert!(!root.join("OUT/P_Bad.pdf").exists());
        // cancelled: back in IN under its name (numbered if taken), output removed
        std::fs::write(root.join("IN/Again.pdf"), b"other").unwrap();
        let st = stage(&root, "Again.pdf", 7, true);
        std::fs::write(job::temp_path(&st.output), b"tmp").unwrap();
        let s = sort_outcome(&st, "", "cancelled", "").unwrap();
        assert_eq!(s.source.unwrap(), root.join("IN/Again (2).pdf"));
        assert!(!st.output.exists() && !job::temp_path(&st.output).exists());
        // the staging folder is empty
        assert_eq!(std::fs::read_dir(root.join("IN").join(PROCESSING_DIR)).unwrap().count(), 0);
        let c = folder_counts(&root);
        assert_eq!((c.in_, c.out, c.done, c.warning, c.error), (2, 3, 4, 1, 2));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn debug_folder_follows_the_source_never_out() {
        let root = tmpdir("debug");
        let mut st = stage(&root, "Libro.pdf", 9, true);
        let dbg = st.output.parent().unwrap().join("out_9_Libro_jbj_debug");
        std::fs::create_dir_all(&dbg).unwrap();
        std::fs::write(dbg.join("a.tif"), b"t").unwrap();
        st.debug = find_debug_dir(&st, 9);
        assert_eq!(st.debug.as_deref(), Some(dbg.as_path()));
        let s = sort_outcome(&st, "", "accepted", "").unwrap();
        assert_eq!(s.debug.unwrap(), root.join("DONE/Libro_jbj_debug"));
        assert!(root.join("DONE/Libro_jbj_debug/a.tif").exists());
        assert!(std::fs::read_dir(root.join("OUT")).unwrap().all(|e| !e.unwrap().path().is_dir()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recovery_puts_sources_back_and_removes_leftovers() {
        let root = tmpdir("recover");
        ensure_dirs(&root).unwrap();
        let proc_dir = root.join("IN").join(PROCESSING_DIR);
        std::fs::create_dir_all(proc_dir.join("out_3_Libro_jbj_debug")).unwrap();
        std::fs::write(proc_dir.join("in_3_Libro.pdf"), b"src").unwrap();
        std::fs::write(proc_dir.join("out_3_Libro.pdf"), b"half").unwrap();
        std::fs::write(proc_dir.join("out_3_Libro.pdf.jbjtmp"), b"tmp").unwrap();
        std::fs::write(root.join("IN/Libro.pdf"), b"newer copy").unwrap();
        let lines = recover(&root);
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(std::fs::read(root.join("IN/Libro (2).pdf")).unwrap(), b"src");
        assert_eq!(std::fs::read(root.join("IN/Libro.pdf")).unwrap(), b"newer copy");
        assert!(!proc_dir.exists(), "emptied staging folder removed");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_dirs_creates_subfolders_and_reports_missing_roots() {
        let root = tmpdir("ensure");
        ensure_dirs(&root).unwrap();
        for s in HOT_SUBFOLDERS {
            assert!(root.join(s).is_dir());
        }
        assert_eq!(std::fs::read_dir(root.join("IN")).unwrap().count(), 0, "probe file removed");
        let missing = root.join("nope");
        assert!(ensure_dirs(&missing).unwrap_err().starts_with("missing: "));
        assert!(!missing.exists(), "a missing root (unplugged share) is never created");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn slot_admits_one_job() {
        let s = ExecSlot::default();
        assert!(s.try_hot());
        assert_eq!(s.try_manual(), Err("hotBusy"));
        s.end_manual(); // not the owner: no effect
        assert_eq!(s.owner(), SlotOwner::Hot);
        s.end_hot();
        assert_eq!(s.try_manual(), Ok(()));
        assert!(!s.try_hot());
        assert_eq!(s.try_manual(), Err("busy"));
        s.end_manual();
        assert_eq!(s.owner(), SlotOwner::Free);
    }

    #[test]
    fn hot_folders_hold_the_turn_while_busy_or_queued() {
        assert!(!hot_holds_turn(false, false, 0), "idle: manual may start");
        assert!(hot_holds_turn(true, false, 0), "a hot PDF in progress");
        assert!(hot_holds_turn(true, true, 0), "paused, but the PDF in progress still runs");
        assert!(hot_holds_turn(false, false, 2), "PDFs waiting: FIFO, manual waits its turn");
        assert!(!hot_holds_turn(false, true, 2), "paused queue: the turn goes back to manual work");
    }

    #[test]
    fn reports_name_the_pages_and_the_error() {
        let hf = HotFolder { name: "Indigo".into(), path: "/hot/indigo".into(), ..HotFolder::default() };
        let s = Summary { untouched_pages: vec![2, 7], inline_images: 1, ..Default::default() };
        assert!(s.has_warnings());
        assert!(!Summary::default().has_warnings());
        let it = report_text("it", &hf, "Libro.pdf", &Outcome::Warning(s.clone()), &["10:00  JOB start".into()]);
        assert!(it.contains("Pagina 2:") && it.contains("Pagina 7:") && it.contains("Libro.pdf") && it.contains("JOB start"), "{it}");
        let en = report_text("en", &hf, "Libro.pdf", &Outcome::Warning(s.clone()), &[]);
        assert!(en.contains("Page 7:") && en.contains("Completed with warnings"), "{en}");
        let err = report_text("en", &hf, "Libro.pdf", &Outcome::Error("encrypted: ".into()), &[]);
        assert!(err.contains("encrypted") && err.contains("Error (ERROR)"), "{err}");
        assert!(warning_summary(&s).contains("2, 7"));
    }
}
