//! Licence of this installation: which `.jbjlic` files are installed, whether one is valid
//! now, and the one gate every PDF job passes ([`LicenceStore::authorize`]).
//!
//! - Licence files are read from the user's config folder (`licences/`) and from a folder for
//!   the whole computer (installed once by IT): macOS `/Library/Application Support/JBJ`,
//!   Windows `%ProgramData%\JBJ`, Linux `/etc/jbj`. The valid one ending last decides; an
//!   early renewal waits for its first day.
//! - Time: `max(system clock, latest time seen, build time)`, so turning the clock back gains
//!   nothing and never blocks either. A clock once set far in the future is cleared by
//!   installing a licence issued later than the one that last cleared it.
//! - No grace period, nothing sent anywhere. A job already started always finishes.

use crate::licence_keys::PUBLIC_KEYS;
use jbj_licence::{Kind, Licence, PublicKey, State};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Days before the end when JBJ starts to warn.
pub const WARN_DAYS: i64 = 30;
/// The latest time seen is saved at most this often (seconds), or when a licence is installed.
const SAVE_EVERY: i64 = 3_600;
/// The system clock is shown as wrong when it is this far behind the time JBJ trusts.
const CLOCK_BEHIND: i64 = 48 * 3_600;
pub const STATE_FILE: &str = "licence-state.json";
pub const DIR: &str = "licences";

fn build_epoch() -> i64 {
    option_env!("JBJ_BUILD_EPOCH").and_then(|s| s.parse().ok()).unwrap_or(0)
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
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Refusal::Missing => "licenceMissing",
            Refusal::Expired => "licenceExpired",
            Refusal::NotYet => "licenceNotYet",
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
    /// "full" | "trial".
    pub kind: &'static str,
    pub licensee: CompanyInfo,
    pub also_covers: Vec<CompanyInfo>,
    /// `YYYY-MM-DD`, Italian time, both included.
    pub valid_from: String,
    pub valid_until: String,
}

impl From<&Licence> for LicenceInfo {
    fn from(l: &Licence) -> Self {
        let c = |c: &jbj_licence::Company| CompanyInfo { name: c.name.clone(), vat: c.vat.clone() };
        LicenceInfo {
            id: l.id.clone(),
            kind: if l.kind == Kind::Trial { "trial" } else { "full" },
            licensee: c(&l.licensee),
            also_covers: l.also_covers.iter().map(c).collect(),
            valid_from: l.valid_from.clone(),
            valid_until: l.valid_until.clone(),
        }
    }
}

/// What the UI shows.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LicenceStatus {
    /// "valid" | "expiring" (valid, ends within [`WARN_DAYS`]) | "expired" | "notYet" | "missing".
    pub state: &'static str,
    pub licence: Option<LicenceInfo>,
    /// Whole days left including today (valid / expiring), days to the start (notYet).
    pub days: Option<i64>,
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
        };
        store.reload();
        store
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
                match std::fs::read_to_string(&p).map_err(|_| "unreadable".to_string()).and_then(|t| jbj_licence::verify(&t, self.keys).map_err(|e| e.code().to_string())) {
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
        system.max(inner.clock.max_seen).max(build_epoch())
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
        let mut inner = self.lock();
        let now = self.trusted_now(&mut inner, system);
        let clock_behind = system + CLOCK_BEHIND < now;
        let refused = inner.refused.clone();
        let Some(lic) = jbj_licence::best(&inner.licences, now) else {
            return LicenceStatus { state: "missing", licence: None, days: None, clock_behind, refused };
        };
        let (state, days) = match jbj_licence::state_at(lic, now) {
            State::Valid => {
                let days = (lic.expires_at - now + 86_399) / 86_400;
                (if days <= WARN_DAYS { "expiring" } else { "valid" }, Some(days))
            }
            State::NotYet => ("notYet", Some((lic.starts_at - now + 86_399) / 86_400)),
            State::Expired => ("expired", None),
        };
        LicenceStatus { state, licence: Some(lic.into()), days, clock_behind, refused }
    }

    /// The gate of every PDF job, manual or hot folder: checked when the job starts.
    pub fn authorize(&self) -> Result<JobPermit, Refusal> {
        self.authorize_at(system_now())
    }

    pub fn authorize_at(&self, system: i64) -> Result<JobPermit, Refusal> {
        let st = self.status_at(system);
        match st.state {
            "valid" | "expiring" => Ok(JobPermit {
                licence: st.licence.map(|l| format!("licence {} ({}): {} {}, valid until {}", l.id, l.kind, l.licensee.name, l.licensee.vat, l.valid_until)),
            }),
            "expired" => Err(Refusal::Expired),
            "notYet" => Err(Refusal::NotYet),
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
        {
            let mut inner = self.lock();
            // a licence issued after the last reset clears a clock once set in the future
            if lic.issued_at > inner.clock.reset_issued && system < inner.clock.max_seen {
                inner.clock.max_seen = system;
                inner.clock.reset_issued = lic.issued_at;
                self.save_clock(&mut inner);
            } else if lic.issued_at > inner.clock.reset_issued {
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
    use jbj_licence::{rome_midnight, Company};

    fn key() -> (SigningKey, &'static [PublicKey]) {
        let sk = SigningKey::from_bytes(&[3u8; 32]);
        let pk: &'static [PublicKey] = Box::leak(vec![PublicKey { kid: "t1", key: sk.verifying_key().to_bytes() }].into_boxed_slice());
        (sk, pk)
    }

    fn licence(sk: &SigningKey, id: &str, from: &str, until: &str, issued: i64) -> String {
        let l = jbj_licence::new_licence(id, Kind::Full, Company { name: "Tipografia Prova".into(), vat: "IT01234567890".into() }, vec![], from, until, issued).unwrap();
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
}
