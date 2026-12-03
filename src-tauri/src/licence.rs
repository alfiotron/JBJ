//! Licence of this installation: which `.jbjlic` files are installed, whether one is valid
//! now, and the one gate every PDF job passes ([`LicenceStore::authorize`]).
//!
//! - Licence files are read from the user's config folder (`licences/`) and from a folder for
//!   the whole computer (installed once by IT): macOS `/Library/Application Support/JBJ`,
//!   Windows `%ProgramData%\JBJ`, Linux `/etc/jbj`. The valid one ending last decides (a
//!   perpetual or master licence never ends); an early renewal waits for its first day.
//! - A perpetual licence covers the versions released up to the end of its updates (release time
//!   `JBJ_RELEASE_EPOCH`, the time of the commit built, see build.rs); a master licence only
//!   the computers it names ([`jbj_licence::machine_code`], read only when a master licence is
//!   installed, outside the lock, with a time limit).
//! - Time: `max(system clock, latest time seen, release time)`, so turning the clock back gains
//!   nothing and never blocks either. A clock once set far in the future is cleared by
//!   installing a licence issued later than the one that last cleared it.
//! - No grace period, nothing sent anywhere. A job already started always finishes.

use crate::licence_keys::PUBLIC_KEYS;
use jbj_licence::{Kind, Licence, PublicKey, State, Uncovered};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::io::Read;
use std::sync::Mutex;

/// Days before the end when JBJ starts to warn.
pub const WARN_DAYS: i64 = 30;
/// The latest time seen is saved at most this often (seconds), or when a licence is installed.
const SAVE_EVERY: i64 = 3_600;
/// The system clock is shown as wrong when it is this far behind the time JBJ trusts.
const CLOCK_BEHIND: i64 = 48 * 3_600;
pub const STATE_FILE: &str = "licence-state.json";
pub const DIR: &str = "licences";

/// When this version was released (the commit built, set by build.rs); 0 if unknown.
fn release_epoch() -> i64 {
    option_env!("JBJ_RELEASE_EPOCH").and_then(|s| s.parse().ok()).filter(|&e| e > 0).unwrap_or(0)
}

fn system_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Proof that the licence allowed this job. Only [`LicenceStore::authorize`] makes one.
#[derive(Debug)]
pub struct JobPermit {
    /// The licence for the first lines of the job log (licensee, id, last day).
    pub(crate) licence: Option<String>,
}

impl JobPermit {
    /// For the hot folder engine run without an app (tests and tools); the app always passes
    /// its licence gate.
    pub(crate) fn without_licence_gate() -> Self {
        JobPermit { licence: None }
    }

    /// The licence line written at the top of the job log.
    pub fn log_line(&self) -> Option<&str> {
        self.licence.as_deref()
    }
}

/// Why a job may not start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Refusal {
    /// No licence installed.
    Missing,
    /// The licence ended.
    Expired,
    /// The licence starts later.
    NotYet,
    /// Perpetual licence: this version came out after the end of its updates.
    UpdatesEnded,
    /// Master licence for another computer.
    OtherMachine,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Refusal::Missing => "licenceMissing",
            Refusal::Expired => "licenceExpired",
            Refusal::NotYet => "licenceNotYet",
            Refusal::UpdatesEnded => "licenceUpdatesEnded",
            Refusal::OtherMachine => "licenceOtherMachine",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CompanyInfo {
    pub name: String,
    pub vat: String,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LicenceInfo {
    pub id: String,
    /// "full" | "trial" | "perpetual" | "master".
    pub kind: &'static str,
    pub licensee: CompanyInfo,
    pub also_covers: Vec<CompanyInfo>,
    /// `YYYY-MM-DD`, Italian time, both included; no `valid_until` = no end.
    pub valid_from: String,
    pub valid_until: Option<String>,
    /// Perpetual licence: last day of the updates covered.
    pub updates_until: Option<String>,
}

impl From<&Licence> for LicenceInfo {
    fn from(l: &Licence) -> Self {
        let c = |c: &jbj_licence::Company| CompanyInfo { name: c.name.clone(), vat: c.vat.clone() };
        LicenceInfo {
            id: l.id.clone(),
            kind: l.kind.name(),
            licensee: c(&l.licensee),
            also_covers: l.also_covers.iter().map(c).collect(),
            valid_from: l.valid_from.clone(),
            valid_until: l.valid_until.clone(),
            updates_until: l.updates_until.clone(),
        }
    }
}

/// What the UI shows.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LicenceStatus {
    /// "valid" | "expiring" (valid, ends within [`WARN_DAYS`]) | "expired" | "notYet" |
    /// "updatesEnded" (perpetual licence, this version is newer than its updates) |
    /// "otherMachine" (master licence of another computer) | "missing".
    pub state: &'static str,
    pub licence: Option<LicenceInfo>,
    /// Whole days left including today (valid / expiring, licences with an end), days to the
    /// start (notYet).
    pub days: Option<i64>,
    /// Perpetual licence: its year of updates is over (this version stays covered).
    pub updates_ended: bool,

    /// The computer's date is well behind the time JBJ trusts.
    pub clock_behind: bool,
    /// Licence files found but refused (damaged, foreign key…): file name and reason code.
    pub refused: Vec<(String, String)>,
}

impl LicenceStatus {
    pub fn can_process(&self) -> bool {
        matches!(self.state, "valid" | "expiring")
    }
}

#[derive(Serialize, Deserialize, Default, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct ClockState {
    max_seen: i64,
    /// `issuedAt` of the licence that last cleared `max_seen`.
    reset_issued: i64,
}

struct Inner {
    licences: Vec<Licence>,
    refused: Vec<(String, String)>,
    clock: ClockState,
    saved_max: i64,
}

pub struct LicenceStore {
    user_dir: PathBuf,
    machine_dirs: Vec<PathBuf>,
    state_path: PathBuf,
    keys: &'static [PublicKey],
    inner: Mutex<Inner>,
    /// When this version was released, 0 if unknown (then no perpetual licence covers it).
    release_time: i64,
    /// This computer's code once read (only successes are kept: a failure is tried again).
    machine: Mutex<Option<String>>,
}

/// Reads a licence file: a regular file of at most [`jbj_licence::MAX_LEN`] bytes (anything
/// bigger is refused before it is read whole).
fn read_licence_file(p: &Path) -> Result<String, String> {
    let f = std::fs::File::open(p).map_err(|_| "unreadable".to_string())?;
    if !f.metadata().map(|m| m.is_file()).unwrap_or(false) {
        return Err("unreadable".into());
    }
    let mut buf = Vec::new();
    f.take(jbj_licence::MAX_LEN as u64 + 1).read_to_end(&mut buf).map_err(|_| "unreadable".to_string())?;
    if buf.len() > jbj_licence::MAX_LEN {
        return Err("malformed".into());
    }
    String::from_utf8(buf).map_err(|_| "malformed".to_string())
}

/// Folder read for licences installed for every user of the computer.
pub fn machine_dirs() -> Vec<PathBuf> {
    if cfg!(target_os = "macos") {
        vec![PathBuf::from("/Library/Application Support/JBJ")]
    } else if cfg!(windows) {
        std::env::var_os("ProgramData").map(|p| vec![PathBuf::from(p).join("JBJ")]).unwrap_or_default()
    } else {
        vec![PathBuf::from("/etc/jbj")]
    }
}

impl LicenceStore {
    /// The store of the app: licences under `<config>/licences`, state in `<config>`.
    pub fn open(config_dir: &Path) -> Self {
        Self::with(config_dir.join(DIR), machine_dirs(), config_dir.join(STATE_FILE), PUBLIC_KEYS)
    }

    pub fn with(user_dir: PathBuf, machine_dirs: Vec<PathBuf>, state_path: PathBuf, keys: &'static [PublicKey]) -> Self {
        let clock: ClockState = std::fs::read_to_string(&state_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let store = LicenceStore {
            user_dir,
            machine_dirs,
            state_path,
            keys,
            inner: Mutex::new(Inner { licences: Vec::new(), refused: Vec::new(), clock, saved_max: clock.max_seen }),
            release_time: release_epoch(),
            machine: Mutex::new(None),
        };
        store.reload();
        store
    }

    /// This computer's code (read from the system the first time, with a time limit). Never
    /// called with the licence lock held.
    pub fn machine_code(&self) -> Option<String> {
        if let Some(code) = self.machine.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return Some(code);
        }
        let code = jbj_licence::machine_code()?;
        *self.machine.lock().unwrap_or_else(|p| p.into_inner()) = Some(code.clone());
        Some(code)
    }

    /// Release time as the coverage check wants it: unknown = covered by no perpetual licence.
    fn release_for_cover(&self) -> i64 {
        if self.release_time > 0 { self.release_time } else { i64::MAX }
    }

    /// The computer's code, only if a master licence needs it.
    fn machine_if(&self, needed: bool) -> Option<String> {
        if needed { self.machine_code() } else { None }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Reads the licence folders again.
    pub fn reload(&self) {
        let mut licences = Vec::new();
        let mut refused = Vec::new();
        for dir in std::iter::once(&self.user_dir).chain(&self.machine_dirs) {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case(jbj_licence::EXTENSION))).collect();
            paths.sort();
            for p in paths {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                match read_licence_file(&p).and_then(|t| jbj_licence::verify(&t, self.keys).map_err(|e| e.code().to_string())) {
                    Ok(l) if !licences.iter().any(|o: &Licence| o.id == l.id && o.issued_at == l.issued_at) => licences.push(l),
                    Ok(_) => {}
                    Err(code) => refused.push((name, code)),
                }
            }
        }
        let mut inner = self.lock();
        inner.licences = licences;
        inner.refused = refused;
    }

    /// The time the licence is judged at (and the latest time seen moves forward).
    fn trusted_now(&self, inner: &mut Inner, system: i64) -> i64 {
        if system > inner.clock.max_seen {
            inner.clock.max_seen = system;
            if system - inner.saved_max >= SAVE_EVERY {
                self.save_clock(inner);
            }
        }
        system.max(inner.clock.max_seen).max(self.release_time)
    }

    fn save_clock(&self, inner: &mut Inner) {
        if let Some(dir) = self.state_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = self.state_path.with_extension("json.tmp");
        if serde_json::to_vec(&inner.clock).ok().is_some_and(|b| std::fs::write(&tmp, b).is_ok()) && std::fs::rename(&tmp, &self.state_path).is_ok() {
            inner.saved_max = inner.clock.max_seen;
        }
    }

    pub fn status(&self) -> LicenceStatus {
        self.status_at(system_now())
    }

    pub fn status_at(&self, system: i64) -> LicenceStatus {
        // the computer's code is read only for a master licence, and never under the lock
        let needs_machine = self.lock().licences.iter().any(|l| l.kind == Kind::Master);
        let machine = self.machine_if(needs_machine);
        let release = self.release_for_cover();
        let mut inner = self.lock();
        let now = self.trusted_now(&mut inner, system);
        let clock_behind = system + CLOCK_BEHIND < now;
        let refused = inner.refused.clone();
        let (covered, uncovered): (Vec<&Licence>, Vec<&Licence>) =
            inner.licences.iter().partition(|l| jbj_licence::covers(l, release, machine.as_deref()).is_ok());
        let covered: Vec<Licence> = covered.into_iter().cloned().collect();
        let base = LicenceStatus { state: "missing", licence: None, days: None, updates_ended: false, clock_behind, refused };
        let best = jbj_licence::best(&covered, now);
        // a licence valid now but not for this copy explains more than an expired one
        if best.is_none_or(|l| jbj_licence::state_at(l, now) != State::Valid) {
            if let Some(l) = uncovered.iter().filter(|l| jbj_licence::state_at(l, now) == State::Valid).max_by_key(|l| l.issued_at) {
                let state = match jbj_licence::covers(l, release, machine.as_deref()) {
                    Err(Uncovered::NewerVersion) => "updatesEnded",
                    _ => "otherMachine",
                };
                return LicenceStatus { state, licence: Some((*l).into()), ..base };
            }
        }
        let Some(lic) = best else { return base };
        let (state, days) = match jbj_licence::state_at(lic, now) {
            State::Valid if lic.expires_at.is_none() => ("valid", None),
            State::Valid => {
                let days = (lic.end() - now + 86_399) / 86_400;
                (if days <= WARN_DAYS { "expiring" } else { "valid" }, Some(days))
            }
            State::NotYet => ("notYet", Some((lic.starts_at - now + 86_399) / 86_400)),
            State::Expired => ("expired", None),
        };
        let updates_ended = lic.kind == Kind::Perpetual && lic.updates_end().is_some_and(|end| now >= end);
        LicenceStatus { state, licence: Some(lic.into()), days, updates_ended, ..base }
    }

    /// The gate of every PDF job, manual or hot folder: checked when the job starts.
    pub fn authorize(&self) -> Result<JobPermit, Refusal> {
        self.authorize_at(system_now())
    }

    pub fn authorize_at(&self, system: i64) -> Result<JobPermit, Refusal> {
        let st = self.status_at(system);
        match st.state {
            "valid" | "expiring" => Ok(JobPermit {
                licence: st.licence.map(|l| {
                    let end = match (l.kind, &l.valid_until, &l.updates_until) {
                        ("master", _, _) => "no end, this computer".to_string(),
                        (_, Some(until), _) => format!("valid until {until}"),
                        (_, None, Some(updates)) => format!("no end, updates until {updates}"),
                        _ => "no end".to_string(),
                    };
                    format!("licence {} ({}): {} {}, {end}", l.id, l.kind, l.licensee.name, l.licensee.vat)
                }),
            }),
            "expired" => Err(Refusal::Expired),
            "notYet" => Err(Refusal::NotYet),
            "updatesEnded" => Err(Refusal::UpdatesEnded),
            "otherMachine" => Err(Refusal::OtherMachine),
            _ => Err(Refusal::Missing),
        }
    }

    /// Installs a licence (the text of a `.jbjlic` file): verified first, then saved in the
    /// user's folder. Older licences stay (an early renewal does not replace the current one).
    pub fn install(&self, text: &str) -> Result<LicenceInfo, String> {
        self.install_at(text, system_now())
    }

    pub fn install_at(&self, text: &str, system: i64) -> Result<LicenceInfo, String> {
        let lic = jbj_licence::verify(text, self.keys).map_err(|e| e.code().to_string())?;
        std::fs::create_dir_all(&self.user_dir).map_err(|e| format!("write: {e}"))?;
        let name: String = lic.id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        let path = self.user_dir.join(format!("{name}-{}.{}", lic.issued_at, jbj_licence::EXTENSION));
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, text.trim_start_matches('\u{feff}').trim().as_bytes()).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| format!("write: {e}"))?;
        // a licence issued after the last reset clears a clock once set in the future, but only
        // one that covers this copy (not another computer's master, not a perpetual licence of
        // older versions), and never to a time before it was issued
        let machine = self.machine_if(lic.kind == Kind::Master);
        if jbj_licence::covers(&lic, self.release_for_cover(), machine.as_deref()).is_ok() {
            let mut inner = self.lock();
            if lic.issued_at > inner.clock.reset_issued {
                let floor = system.max(lic.issued_at).max(self.release_time);
                if floor < inner.clock.max_seen {
                    inner.clock.max_seen = floor;
                }
                inner.clock.reset_issued = lic.issued_at;
                self.save_clock(&mut inner);
            }
        }
        self.reload();
        Ok((&lic).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use jbj_licence::{rome_midnight, Company, End};

    fn key() -> (SigningKey, &'static [PublicKey]) {
        let sk = SigningKey::from_bytes(&[3u8; 32]);
        let pk: &'static [PublicKey] = Box::leak(vec![PublicKey { kid: "t1", key: sk.verifying_key().to_bytes() }].into_boxed_slice());
        (sk, pk)
    }

    fn licence(sk: &SigningKey, id: &str, from: &str, until: &str, issued: i64) -> String {
        let l = jbj_licence::new_licence(id, Kind::Full, Company { name: "Tipografia Prova".into(), vat: "IT01234567890".into() }, vec![], from, End::Until(until.into()), issued).unwrap();
        jbj_licence::sign(&l, "t1", sk).unwrap()
    }

    fn special(sk: &SigningKey, id: &str, kind: Kind, end: End, issued: i64) -> String {
        let l = jbj_licence::new_licence(id, kind, Company { name: "Tipografia Prova".into(), vat: "IT01234567890".into() }, vec![], "2026-12-01", end, issued).unwrap();
        jbj_licence::sign(&l, "t1", sk).unwrap()
    }

    fn store(name: &str, keys: &'static [PublicKey]) -> (LicenceStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!("jbj-licence-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (LicenceStore::with(dir.join(DIR), vec![dir.join("machine")], dir.join(STATE_FILE), keys), dir)
    }

    const DEC_1: i64 = 1_796_079_600; // 2026-12-01 00:00 Rome
    const DAY: i64 = 86_400;

    #[test]
    fn no_licence_means_no_processing() {
        let (_, keys) = key();
        let (s, _) = store("missing", keys);
        let st = s.status_at(DEC_1);
        assert_eq!(st.state, "missing");
        assert_eq!(s.authorize_at(DEC_1).unwrap_err(), Refusal::Missing);
    }

    #[test]
    fn valid_expiring_and_expired_without_grace() {
        assert_eq!(DEC_1, rome_midnight((2026, 12, 1)));
        let (sk, keys) = key();
        let (s, _) = store("cycle", keys);
        let info = s.install_at(&licence(&sk, "JBJ-1", "2026-12-01", "2027-01-31", DEC_1 - DAY), DEC_1).unwrap();
        assert_eq!(info.licensee.vat, "IT01234567890");
        assert_eq!(s.status_at(DEC_1 + DAY).state, "valid");
        assert!(s.authorize_at(DEC_1 + DAY).is_ok());
        let end = rome_midnight((2027, 2, 1));
        let st = s.status_at(end - 10 * DAY);
        assert_eq!((st.state, st.days), ("expiring", Some(10)));
        assert!(s.authorize_at(end - 1).is_ok(), "last second of the last day");
        assert_eq!(s.authorize_at(end).unwrap_err(), Refusal::Expired, "no grace period");
    }

    #[test]
    fn clock_turned_back_gains_nothing_and_a_newer_licence_clears_a_future_clock() {
        let (sk, keys) = key();
        let (s, dir) = store("clock", keys);
        s.install_at(&licence(&sk, "JBJ-1", "2026-12-01", "2027-01-31", DEC_1 - DAY), DEC_1).unwrap();
        let end = rome_midnight((2027, 2, 1));
        assert!(s.authorize_at(end + DAY).is_err());
        // back to December: still expired, and the clock is reported as wrong
        let st = s.status_at(DEC_1 + DAY);
        assert_eq!(st.state, "expired");
        assert!(st.clock_behind);
        // the latest time seen survives a restart
        let s2 = LicenceStore::with(dir.join(DIR), vec![], dir.join(STATE_FILE), keys);
        s2.status_at(end + 5 * DAY); // seen, saved hourly
        let s3 = LicenceStore::with(dir.join(DIR), vec![], dir.join(STATE_FILE), keys);
        assert!(s3.authorize_at(DEC_1 + 2 * DAY).is_err(), "restart keeps the latest time seen");
        // a renewal issued later clears the future clock
        s3.install_at(&licence(&sk, "JBJ-2", "2026-12-01", "2027-11-30", end + 6 * DAY), DEC_1 + 2 * DAY).unwrap();
        assert!(s3.authorize_at(DEC_1 + 2 * DAY).is_ok());
        // reinstalling an older file does not clear it again
        s3.status_at(end + 400 * DAY); // past the renewal too
        s3.install_at(&licence(&sk, "JBJ-1", "2026-12-01", "2027-01-31", DEC_1 - DAY), DEC_1 + 3 * DAY).unwrap();
        assert!(s3.authorize_at(DEC_1 + 3 * DAY).is_err());
    }

    #[test]
    fn early_renewal_waits_and_foreign_or_damaged_files_are_refused() {
        let (sk, keys) = key();
        let (s, dir) = store("renewal", keys);
        s.install_at(&licence(&sk, "JBJ-1", "2026-12-01", "2026-12-31", DEC_1), DEC_1).unwrap();
        s.install_at(&licence(&sk, "JBJ-2", "2027-01-01", "2027-12-31", DEC_1 + DAY), DEC_1 + DAY).unwrap();
        assert_eq!(s.status_at(DEC_1 + 2 * DAY).licence.unwrap().id, "JBJ-1");
        assert_eq!(s.status_at(rome_midnight((2027, 1, 2))).licence.unwrap().id, "JBJ-2");
        // signed with another key
        let other = SigningKey::from_bytes(&[9u8; 32]);
        assert_eq!(s.install_at(&licence(&other, "JBJ-X", "2026-12-01", "2027-12-31", DEC_1), DEC_1).unwrap_err(), "signature");
        assert_eq!(s.install_at("ciao", DEC_1).unwrap_err(), "malformed");
        // a file for the whole computer is read too; a damaged one is listed
        std::fs::create_dir_all(dir.join("machine")).unwrap();
        std::fs::write(dir.join("machine/broken.jbjlic"), b"{}").unwrap();
        s.reload();
        assert_eq!(s.status_at(DEC_1 + 2 * DAY).refused, vec![("broken.jbjlic".to_string(), "malformed".to_string())]);
    }

    #[test]
    fn perpetual_licence_never_expires_for_the_versions_of_its_year() {
        let (sk, keys) = key();
        let (mut s, _) = store("perpetual", keys);
        let updates_end = rome_midnight((2027, 12, 1));
        s.release_time = updates_end - DAY; // released during the year of updates
        s.install_at(&special(&sk, "JBJ-P", Kind::Perpetual, End::UpdatesUntil("2027-11-30".into()), DEC_1), DEC_1).unwrap();
        let st = s.status_at(DEC_1 + DAY);
        assert_eq!((st.state, st.days, st.updates_ended), ("valid", None, false));
        assert_eq!(st.licence.as_ref().unwrap().updates_until.as_deref(), Some("2027-11-30"));
        // years later: still valid, never "expiring", updates over
        let later = updates_end + 3_000 * DAY;
        let st = s.status_at(later);
        assert_eq!((st.state, st.updates_ended), ("valid", true));
        assert!(s.authorize_at(later).unwrap().log_line().unwrap().contains("updates until 2027-11-30"));
        // a version built after the updates refuses it
        s.release_time = updates_end;
        let st = s.status_at(later);
        assert_eq!(st.state, "updatesEnded");
        assert_eq!(s.authorize_at(later).unwrap_err(), Refusal::UpdatesEnded);
        // ...unless an annual licence covers it
        s.install_at(&licence(&sk, "JBJ-A", "2026-12-01", "2099-12-31", DEC_1 + DAY), later).unwrap();
        assert_eq!(s.status_at(later).licence.unwrap().id, "JBJ-A");
    }

    #[test]
    fn master_licence_works_only_on_its_computer() {
        let (sk, keys) = key();
        let (mut s, _) = store("master", keys);
        s.release_time = i64::MAX / 2; // any version
        let here = jbj_licence::machine_code_from("this-computer");
        s.machine = Mutex::new(Some(here.clone()));
        s.install_at(&special(&sk, "JBJ-M", Kind::Master, End::Machines(vec![here.clone()]), DEC_1), DEC_1).unwrap();
        let st = s.status_at(DEC_1 + 5_000 * DAY);
        assert_eq!((st.state, st.days), ("valid", None));
        assert_eq!(s.machine_code().as_deref(), Some(here.as_str()));
        assert!(s.authorize_at(DEC_1 + 5_000 * DAY).unwrap().log_line().unwrap().contains("this computer"));
        // the same file on another computer
        let (mut other, _) = store("master-other", keys);
        other.machine = Mutex::new(Some(jbj_licence::machine_code_from("another-computer")));
        other.install_at(&special(&sk, "JBJ-M", Kind::Master, End::Machines(vec![here]), DEC_1), DEC_1).unwrap();
        assert_eq!(other.status_at(DEC_1 + DAY).state, "otherMachine");
        assert_eq!(other.authorize_at(DEC_1 + DAY).unwrap_err(), Refusal::OtherMachine);
    }

    #[test]
    fn unknown_release_date_covers_no_perpetual_licence() {
        let (sk, keys) = key();
        let (mut s, _) = store("no-release", keys);
        s.release_time = 0;
        s.install_at(&special(&sk, "JBJ-P", Kind::Perpetual, End::UpdatesUntil("2027-11-30".into()), DEC_1), DEC_1).unwrap();
        assert_eq!(s.status_at(DEC_1 + DAY).state, "updatesEnded");
    }

    #[test]
    fn only_a_licence_for_this_copy_clears_a_clock_set_in_the_future() {
        let (sk, keys) = key();
        let (mut s, _) = store("reset", keys);
        s.release_time = DEC_1;
        s.machine = Mutex::new(Some(jbj_licence::machine_code_from("this-computer")));
        s.install_at(&licence(&sk, "JBJ-1", "2026-12-01", "2027-01-31", DEC_1 - DAY), DEC_1).unwrap();
        let end = rome_midnight((2027, 2, 1));
        s.status_at(end + 10 * DAY); // the clock went to the future once: expired
        let before = s.lock().clock;
        // another computer's master licence, issued later, does not clear it
        let foreign = special(&sk, "JBJ-M", Kind::Master, End::Machines(vec![jbj_licence::machine_code_from("another-computer")]), end + 20 * DAY);
        s.install_at(&foreign, DEC_1 + DAY).unwrap();
        assert_eq!(s.lock().clock, before, "clock untouched");
        assert!(s.authorize_at(DEC_1 + DAY).is_err(), "the expired annual licence stays expired");
        // a renewal for this copy clears it, but not to before its own issue time
        let issued = DEC_1 + 5 * DAY;
        s.install_at(&licence(&sk, "JBJ-2", "2026-12-01", "2027-11-30", issued), DEC_1 + DAY).unwrap();
        assert_eq!(s.lock().clock.max_seen, issued);
    }

    #[test]
    fn oversized_licence_files_are_refused_without_reading_them_whole() {
        let (_, keys) = key();
        let (s, dir) = store("big", keys);
        std::fs::create_dir_all(dir.join(DIR)).unwrap();
        std::fs::write(dir.join(DIR).join("huge.jbjlic"), vec![b' '; jbj_licence::MAX_LEN + 10]).unwrap();
        std::fs::create_dir_all(dir.join(DIR).join("folder.jbjlic")).unwrap();
        s.reload();
        let refused = s.status_at(DEC_1).refused;
        assert!(refused.contains(&("huge.jbjlic".to_string(), "malformed".to_string())), "{refused:?}");
        assert!(refused.contains(&("folder.jbjlic".to_string(), "unreadable".to_string())), "{refused:?}");
    }
}
