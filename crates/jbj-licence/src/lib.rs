//! JBJ licence file (`.jbjlic`): a JSON envelope holding the exact payload bytes (Base64url)
//! and an Ed25519 signature over `DOMAIN + payload`. The payload is read only after the
//! signature is verified, so there is no canonical JSON to get wrong.
//!
//! ```json
//! {"jbjLicence":1,"kid":"k1","payload":"<base64url>","sig":"<base64url>"}
//! ```
//!
//! A licence belongs to a company (identified by its VAT number), may name other companies
//! of the same group, and starts at 00:00 of `validFrom` (Italian time). Its kind decides the end:
//!
//! - `full` (annual) and `trial`: valid to the end of `validUntil` (Italian time, included);
//!   there is no grace period: the end is the end;
//! - `perpetual`: no end, for the JBJ versions released up to the end of `updatesUntil` (one year
//!   of updates by default); a later version refuses it, the earlier ones keep working forever;
//! - `master`: no end, every version, only on the computers listed in `machines` (codes from
//!   [`machine_code`]): the licensor's own development licence.
//!
//! Shared by the app (verification only) and the generator (`sign` feature), so the two can
//! never disagree on the format.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Payload format understood by this build.
pub const FORMAT: u32 = 1;
/// File extension of licence files.
pub const EXTENSION: &str = "jbjlic";
/// Signed bytes start with this, so a JBJ signature is never valid for anything else.
const DOMAIN: &[u8] = b"JBJ-LICENCE-v1\0";
/// Largest licence file accepted.
pub const MAX_LEN: usize = 16 * 1024;

/// A public key compiled into the app, selected by the `kid` of the licence.
#[derive(Clone, Copy, Debug)]
pub struct PublicKey {
    pub kid: &'static str,
    pub key: [u8; 32],
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Company {
    pub name: String,
    /// VAT number (Partita IVA), with its country prefix, e.g. `IT01234567890`.
    pub vat: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Bought licence.
    Full,
    /// Evaluation licence (short validity, no warranty).
    Trial,
    /// Bought once: no end, for the versions released up to `updatesUntil`.
    Perpetual,
    /// The licensor's development licence: no end, every version, listed computers only.
    Master,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Full => "full",
            Kind::Trial => "trial",
            Kind::Perpetual => "perpetual",
            Kind::Master => "master",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Licence {
    pub format: u32,
    /// Unique per issued file, e.g. `JBJ-2026-0001`.
    pub id: String,
    pub kind: Kind,
    /// The company the licence is issued to.
    pub licensee: Company,
    /// Other companies of the group named in the order.
    #[serde(default)]
    pub also_covers: Vec<Company>,
    /// When the file was signed (seconds since the epoch, UTC).
    pub issued_at: i64,
    /// First day of validity (`YYYY-MM-DD`, Italian time), as written in the order.
    pub valid_from: String,
    /// Last day of validity (`YYYY-MM-DD`, Italian time, included), as written in the order.
    /// `full` and `trial` only: perpetual and master licences have no end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_until: Option<String>,
    /// 00:00 of `valid_from` in Rome (seconds since the epoch, UTC).
    pub starts_at: i64,
    /// 00:00 of the day after `valid_until` in Rome (exclusive end); `full` and `trial` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// `perpetual` only: the last day (`YYYY-MM-DD`, Italian time, included) of the updates
    /// covered: JBJ versions released after it refuse the licence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updates_until: Option<String>,
    /// `master` only: the computers it works on ([`machine_code`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub machines: Vec<String>,
}

impl Licence {
    /// Exclusive end of validity; perpetual and master licences never end.
    pub fn end(&self) -> i64 {
        self.expires_at.unwrap_or(i64::MAX)
    }

    /// `perpetual`: 00:00 (Rome) of the day after `updatesUntil`; versions released from then on
    /// are not covered.
    pub fn updates_end(&self) -> Option<i64> {
        self.updates_until.as_deref().and_then(parse_date).map(|d| rome_midnight(next_day(d)))
    }
}

/// How a licence ends, given when it is made: `full` / `trial` → [`End::Until`],
/// `perpetual` → [`End::UpdatesUntil`], `master` → [`End::Machines`].
#[derive(Clone, Debug)]
pub enum End {
    /// Last day of validity (`YYYY-MM-DD`, included).
    Until(String),
    /// No end; last day of the updates covered (`YYYY-MM-DD`, included).
    UpdatesUntil(String),
    /// No end; the computers it works on.
    Machines(Vec<String>),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    #[serde(rename = "jbjLicence")]
    marker: u32,
    kid: String,
    payload: String,
    sig: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    TooLarge,
    /// Not a licence file, or damaged.
    Malformed(String),
    /// Signed with a key this build does not know.
    UnknownKey(String),
    BadSignature,
    /// Written for a newer JBJ.
    UnsupportedFormat(u32),
    /// Signed, but its fields do not agree with each other.
    Inconsistent(&'static str),
}

impl Error {
    /// Short code for the UI.
    pub fn code(&self) -> &'static str {
        match self {
            Error::TooLarge | Error::Malformed(_) => "malformed",
            Error::UnknownKey(_) | Error::BadSignature => "signature",
            Error::UnsupportedFormat(_) => "newer",
            Error::Inconsistent(_) => "inconsistent",
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::TooLarge => write!(f, "file too large for a licence"),
            Error::Malformed(e) => write!(f, "not a JBJ licence file: {e}"),
            Error::UnknownKey(k) => write!(f, "signed with an unknown key ({k})"),
            Error::BadSignature => write!(f, "the signature is not valid"),
            Error::UnsupportedFormat(v) => write!(f, "licence format {v} needs a newer JBJ"),
            Error::Inconsistent(why) => write!(f, "inconsistent licence: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// Verifies a licence file and returns its payload. Nothing of the payload is trusted before
/// the signature is checked.
pub fn verify(text: &str, keys: &[PublicKey]) -> Result<Licence, Error> {
    if text.len() > MAX_LEN {
        return Err(Error::TooLarge);
    }
    let env: Envelope = serde_json::from_str(text.trim_start_matches('\u{feff}').trim()).map_err(|e| Error::Malformed(e.to_string()))?;
    if env.marker != 1 {
        return Err(Error::UnsupportedFormat(env.marker));
    }
    let key = keys.iter().find(|k| k.kid == env.kid).ok_or_else(|| Error::UnknownKey(env.kid.clone()))?;
    let payload = B64.decode(env.payload.trim()).map_err(|e| Error::Malformed(format!("payload: {e}")))?;
    let sig: [u8; 64] = B64.decode(env.sig.trim()).ok().and_then(|s| s.try_into().ok()).ok_or_else(|| Error::Malformed("signature".into()))?;
    let vk = VerifyingKey::from_bytes(&key.key).map_err(|_| Error::UnknownKey(env.kid.clone()))?;
    vk.verify_strict(&signed_message(&payload), &Signature::from_bytes(&sig)).map_err(|_| Error::BadSignature)?;
    let lic: Licence = serde_json::from_slice(&payload).map_err(|e| Error::Malformed(format!("payload: {e}")))?;
    if lic.format != FORMAT {
        return Err(Error::UnsupportedFormat(lic.format));
    }
    check(&lic)?;
    Ok(lic)
}

fn signed_message(payload: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(DOMAIN.len() + payload.len());
    m.extend_from_slice(DOMAIN);
    m.extend_from_slice(payload);
    m
}

/// The fields agree with each other (also used by the generator before signing).
pub fn check(lic: &Licence) -> Result<(), Error> {
    let filled = |c: &Company| !c.name.trim().is_empty() && !c.vat.trim().is_empty();
    if lic.id.trim().is_empty() {
        return Err(Error::Inconsistent("empty id"));
    }
    if !filled(&lic.licensee) || !lic.also_covers.iter().all(filled) {
        return Err(Error::Inconsistent("company without name or VAT number"));
    }
    let from = parse_date(&lic.valid_from).ok_or(Error::Inconsistent("validFrom is not a date"))?;
    if lic.starts_at != rome_midnight(from) {
        return Err(Error::Inconsistent("dates and times differ"));
    }
    match lic.kind {
        Kind::Full | Kind::Trial => {
            let until = lic.valid_until.as_deref().and_then(parse_date).ok_or(Error::Inconsistent("validUntil is missing or not a date"))?;
            if lic.expires_at != Some(rome_midnight(next_day(until))) {
                return Err(Error::Inconsistent("dates and times differ"));
            }
            if lic.end() <= lic.starts_at {
                return Err(Error::Inconsistent("ends before it starts"));
            }
            if lic.updates_until.is_some() || !lic.machines.is_empty() {
                return Err(Error::Inconsistent("fields of another kind of licence"));
            }
        }
        Kind::Perpetual => {
            let updates = lic.updates_until.as_deref().and_then(parse_date).ok_or(Error::Inconsistent("updatesUntil is missing or not a date"))?;
            if updates < from {
                return Err(Error::Inconsistent("updates end before the licence starts"));
            }
            if lic.valid_until.is_some() || lic.expires_at.is_some() || !lic.machines.is_empty() {
                return Err(Error::Inconsistent("fields of another kind of licence"));
            }
        }
        Kind::Master => {
            if lic.machines.is_empty() || !lic.machines.iter().all(|m| is_machine_code(m)) {
                return Err(Error::Inconsistent("a master licence needs valid computer codes"));
            }
            if lic.valid_until.is_some() || lic.expires_at.is_some() || lic.updates_until.is_some() {
                return Err(Error::Inconsistent("fields of another kind of licence"));
            }
        }
    }
    Ok(())
}

/// Builds a licence starting on `valid_from` (Italian time) and ending as `end` says, which
/// must suit the kind (see [`End`]).
pub fn new_licence(id: &str, kind: Kind, licensee: Company, also_covers: Vec<Company>, valid_from: &str, end: End, issued_at: i64) -> Result<Licence, Error> {
    let from = parse_date(valid_from).ok_or(Error::Inconsistent("validFrom is not a date (YYYY-MM-DD)"))?;
    let mut lic = Licence {
        format: FORMAT,
        id: id.trim().to_string(),
        kind,
        licensee,
        also_covers,
        issued_at,
        valid_from: format_date(from),
        valid_until: None,
        starts_at: rome_midnight(from),
        expires_at: None,
        updates_until: None,
        machines: Vec::new(),
    };
    match end {
        End::Until(until) => {
            let until = parse_date(&until).ok_or(Error::Inconsistent("validUntil is not a date (YYYY-MM-DD)"))?;
            lic.valid_until = Some(format_date(until));
            lic.expires_at = Some(rome_midnight(next_day(until)));
        }
        End::UpdatesUntil(updates) => {
            let updates = parse_date(&updates).ok_or(Error::Inconsistent("updatesUntil is not a date (YYYY-MM-DD)"))?;
            lic.updates_until = Some(format_date(updates));
        }
        End::Machines(machines) => lic.machines = machines.iter().map(|m| m.trim().to_ascii_uppercase()).collect(),
    }
    check(&lic)?;
    Ok(lic)
}

/// The day before the same date one year later: the last day of one year of updates
/// starting on `from` (2026-12-02 → 2027-12-01).
pub fn one_year_later(from: &str) -> Option<String> {
    let (y, m, d) = parse_date(from)?;
    if d > days_in_month(y + 1, m) {
        // from 29 February: the anniversary is 1 March, so the year ends on 28 February
        return Some(format_date((y + 1, m, days_in_month(y + 1, m))));
    }
    Some(format_date(prev_day((y + 1, m, d))))
}

/// Signs a licence (generator only).
#[cfg(feature = "sign")]
pub fn sign(lic: &Licence, kid: &str, key: &ed25519_dalek::SigningKey) -> Result<String, Error> {
    use ed25519_dalek::Signer;
    check(lic)?;
    let payload = serde_json::to_vec(lic).map_err(|e| Error::Malformed(e.to_string()))?;
    let sig = key.sign(&signed_message(&payload));
    let env = Envelope { marker: 1, kid: kid.to_string(), payload: B64.encode(&payload), sig: B64.encode(sig.to_bytes()) };
    let mut text = serde_json::to_string_pretty(&env).map_err(|e| Error::Malformed(e.to_string()))?;
    text.push('\n');
    Ok(text)
}

// ───────────────────────────── validity at a moment ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    NotYet,
    Valid,
    Expired,
}

pub fn state_at(lic: &Licence, now: i64) -> State {
    if now < lic.starts_at {
        State::NotYet
    } else if now < lic.end() {
        State::Valid
    } else {
        State::Expired
    }
}

/// The licence that decides: a valid one ending last (a perpetual or master licence never
/// ends); else the next one to start; else the one that expired last (for the message).
pub fn best(lics: &[Licence], now: i64) -> Option<&Licence> {
    let valid = lics.iter().filter(|l| state_at(l, now) == State::Valid).max_by_key(|l| (l.end(), l.issued_at));
    let next = || lics.iter().filter(|l| state_at(l, now) == State::NotYet).min_by_key(|l| l.starts_at);
    let last = || lics.iter().max_by_key(|l| (l.end(), l.issued_at));
    valid.or_else(next).or_else(last)
}

/// Why a licence, valid in time, does not cover this copy of JBJ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Uncovered {
    /// Perpetual licence: this version was built after the end of its updates.
    NewerVersion,
    /// Master licence for other computers.
    OtherMachine,
}

/// Whether a licence covers this copy of JBJ: released at `release_time` (seconds, UTC; pass
/// `i64::MAX` when unknown, so that no perpetual licence covers it), running on the computer
/// with code `machine`.
pub fn covers(lic: &Licence, release_time: i64, machine: Option<&str>) -> Result<(), Uncovered> {
    match lic.kind {
        Kind::Perpetual if lic.updates_end().is_some_and(|end| release_time >= end) => Err(Uncovered::NewerVersion),
        Kind::Master if !machine.is_some_and(|m| lic.machines.iter().any(|x| x.eq_ignore_ascii_case(m))) => Err(Uncovered::OtherMachine),
        _ => Ok(()),
    }
}

// ───────────────────────────── computer code ─────────────────────────────

/// The code of this computer for master licences: `XXXX-XXXX-XXXX-XXXX`, derived (one-way)
/// from the system's own identifier (macOS hardware UUID, Windows MachineGuid, Linux
/// machine-id), so it says nothing about the computer. None when the identifier is unreadable.
pub fn machine_code() -> Option<String> {
    system_machine_id().map(|raw| machine_code_from(&raw))
}

/// The code for a system identifier (see [`machine_code`]).
pub fn machine_code_from(raw: &str) -> String {
    let digest = Sha256::new().chain_update(b"JBJ-MACHINE-v1\0").chain_update(raw.trim().to_ascii_lowercase().as_bytes()).finalize();
    let hex: String = digest[..8].iter().map(|b| format!("{b:02X}")).collect();
    format!("{}-{}-{}-{}", &hex[0..4], &hex[4..8], &hex[8..12], &hex[12..16])
}

/// `XXXX-XXXX-XXXX-XXXX`, upper-case hexadecimal.
pub fn is_machine_code(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    parts.len() == 4 && parts.iter().all(|p| p.len() == 4 && p.chars().all(|c| c.is_ascii_digit() || ('A'..='F').contains(&c)))
}

fn system_machine_id() -> Option<String> {
    let id = if cfg!(target_os = "macos") {
        // "IOPlatformUUID" = "XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX"
        run("/usr/sbin/ioreg", &["-rd1", "-c", "IOPlatformExpertDevice"])?.lines().find(|l| l.contains("\"IOPlatformUUID\"")).and_then(|l| l.rsplit('"').nth(1)).map(str::to_string)
    } else if cfg!(windows) {
        // MachineGuid    REG_SZ    xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx
        // the system's own reg.exe by full path: never a program found in the PATH
        let root = std::env::var_os("SystemRoot").map(std::path::PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| r"C:\Windows".into());
        let reg = root.join("System32").join("reg.exe");
        run(reg.to_str()?, &["query", r"HKLM\SOFTWARE\Microsoft\Cryptography", "/v", "MachineGuid", "/reg:64"])?.lines().find(|l| l.contains("MachineGuid")).and_then(|l| l.split_whitespace().last()).map(str::to_string)
    } else {
        // the first identifier that is really there (a fresh image may hold an empty one)
        ["/etc/machine-id", "/var/lib/dbus/machine-id"].iter().filter_map(|p| std::fs::read_to_string(p).ok()).map(|t| t.trim().to_string()).find(|t| t.len() >= 16 && t != "uninitialized")
    }?;
    let id = id.trim().to_string();
    (!id.is_empty()).then_some(id)
}

/// Output of a system command given by full path, or None if it fails or takes more than
/// two seconds (a stuck tool must never stop the licence check).
fn run(cmd: &str, args: &[&str]) -> Option<String> {
    use std::io::Read;
    let mut c = std::process::Command::new(cmd);
    c.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flashing from the app
    }
    let mut child = c.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        stdout.take(64 * 1024).read_to_end(&mut out).ok().map(|_| out)
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
    reader.join().ok()?.map(|o| String::from_utf8_lossy(&o).into_owned())
}

// ───────────────────────────── Italian dates ─────────────────────────────

/// `YYYY-MM-DD` → (year, month, day), checked.
pub fn parse_date(s: &str) -> Option<(i32, u32, u32)> {
    let mut it = s.trim().split('-');
    let y: i32 = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let d: u32 = it.next()?.parse().ok()?;
    if it.next().is_some() || !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }
    Some((y, m, d))
}

pub fn format_date((y, m, d): (i32, u32, u32)) -> String {
    format!("{y:04}-{m:02}-{d:02}")
}

fn is_leap(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if is_leap(y) => 29,
        _ => 28,
    }
}

fn prev_day((y, m, d): (i32, u32, u32)) -> (i32, u32, u32) {
    if d > 1 {
        (y, m, d - 1)
    } else if m > 1 {
        (y, m - 1, days_in_month(y, m - 1))
    } else {
        (y - 1, 12, 31)
    }
}

fn next_day((y, m, d): (i32, u32, u32)) -> (i32, u32, u32) {
    if d < days_in_month(y, m) {
        (y, m, d + 1)
    } else if m < 12 {
        (y, m + 1, 1)
    } else {
        (y + 1, 1, 1)
    }
}

/// Days since 1970-01-01 (proleptic Gregorian).
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y } as i64;
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Day of the last Sunday of a month.
fn last_sunday(y: i32, m: u32) -> u32 {
    let last = days_in_month(y, m);
    // 1970-01-01 was a Thursday: weekday 0 = Sunday
    let wd = (days_from_civil(y, m, last) + 4).rem_euclid(7) as u32;
    last - wd
}

/// 00:00 of a day in Rome (CET, CEST from the last Sunday of March to the last Sunday of
/// October; on both change days midnight still has the old offset), in UTC seconds.
pub fn rome_midnight((y, m, d): (i32, u32, u32)) -> i64 {
    let after_start = (m, d) > (3, last_sunday(y, 3));
    let until_end = (m, d) <= (10, last_sunday(y, 10));
    let offset_h = if after_start && until_end { 2 } else { 1 };
    days_from_civil(y, m, d) * 86_400 - offset_h * 3_600
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rome_midnight_follows_summer_time() {
        // winter: UTC+1
        assert_eq!(rome_midnight((2027, 1, 1)), 1_798_758_000); // 2026-12-31T23:00:00Z
        // summer: UTC+2
        assert_eq!(rome_midnight((2027, 7, 1)), 1_814_392_800); // 2027-06-30T22:00:00Z
        // change days keep the old offset at midnight
        assert_eq!(last_sunday(2027, 3), 28);
        assert_eq!(last_sunday(2027, 10), 31);
        assert_eq!(rome_midnight((2027, 3, 28)) % 86_400, 23 * 3_600);
        assert_eq!(rome_midnight((2027, 3, 29)) % 86_400, 22 * 3_600);
        assert_eq!(rome_midnight((2027, 10, 31)) % 86_400, 22 * 3_600);
        assert_eq!(rome_midnight((2027, 11, 1)) % 86_400, 23 * 3_600);
    }

    #[test]
    fn dates_are_checked() {
        assert_eq!(parse_date("2028-02-29"), Some((2028, 2, 29)));
        assert_eq!(parse_date("2027-02-29"), None);
        assert_eq!(parse_date("2027-13-01"), None);
        assert_eq!(parse_date("27-1-1"), None);
        assert_eq!(next_day((2027, 12, 31)), (2028, 1, 1));
    }

    fn sample() -> Licence {
        new_licence(
            "JBJ-2026-0001",
            Kind::Full,
            Company { name: "Tipografia Rossi S.r.l.".into(), vat: "IT01234567890".into() },
            vec![],
            "2026-12-01",
            End::Until("2027-11-30".into()),
            1_796_000_000,
        )
        .unwrap()
    }

    #[test]
    fn validity_includes_the_last_day_until_midnight_in_rome() {
        let l = sample();
        let end = rome_midnight((2027, 12, 1));
        assert_eq!(l.expires_at, Some(end));
        assert_eq!(state_at(&l, end - 1), State::Valid);
        assert_eq!(state_at(&l, end), State::Expired);
        assert_eq!(state_at(&l, l.starts_at - 1), State::NotYet);
    }

    #[test]
    fn best_prefers_the_valid_licence_ending_last() {
        let a = sample();
        let mut b = new_licence("JBJ-2027-0002", Kind::Full, a.licensee.clone(), vec![], "2027-12-01", End::Until("2028-11-30".into()), 1_820_000_000).unwrap();
        let now = a.starts_at + 10;
        assert_eq!(best(&[a.clone(), b.clone()], now).unwrap().id, a.id, "renewal not started yet");
        assert_eq!(best(&[a.clone(), b.clone()], b.starts_at + 10).unwrap().id, b.id);
        b.expires_at = Some(a.end() - 1); // pretend
        assert_eq!(best(std::slice::from_ref(&a), a.end() + 5).unwrap().id, a.id, "expired: still the one to show");
        assert!(best(&[], now).is_none());
    }

    #[test]
    fn inconsistent_fields_are_refused() {
        let mut l = sample();
        l.expires_at = Some(l.end() + 3_600);
        assert!(matches!(check(&l), Err(Error::Inconsistent(_))));
        let mut l = sample();
        l.licensee.vat = " ".into();
        assert!(matches!(check(&l), Err(Error::Inconsistent(_))));
        assert!(new_licence("x", Kind::Trial, sample().licensee, vec![], "2027-02-01", End::Until("2027-01-31".into()), 0).is_err());
        // the end must suit the kind
        assert!(new_licence("x", Kind::Full, sample().licensee, vec![], "2027-01-01", End::UpdatesUntil("2027-12-31".into()), 0).is_err());
        assert!(new_licence("x", Kind::Perpetual, sample().licensee, vec![], "2027-01-01", End::Until("2027-12-31".into()), 0).is_err());
        assert!(new_licence("x", Kind::Master, sample().licensee, vec![], "2027-01-01", End::Machines(vec![]), 0).is_err());
        assert!(new_licence("x", Kind::Master, sample().licensee, vec![], "2027-01-01", End::Machines(vec!["nope".into()]), 0).is_err());
        assert!(new_licence("x", Kind::Perpetual, sample().licensee, vec![], "2027-01-01", End::UpdatesUntil("2026-12-31".into()), 0).is_err());
    }

    #[test]
    fn one_year_of_updates_ends_the_day_before() {
        assert_eq!(one_year_later("2026-12-02").as_deref(), Some("2027-12-01"));
        assert_eq!(one_year_later("2027-01-01").as_deref(), Some("2027-12-31"));
        assert_eq!(one_year_later("2028-02-29").as_deref(), Some("2029-02-28"));
        assert_eq!(prev_day((2027, 3, 1)), (2027, 2, 28));
    }

    #[test]
    fn perpetual_never_ends_but_covers_only_versions_built_during_its_updates() {
        let l = new_licence("JBJ-P-1", Kind::Perpetual, sample().licensee, vec![], "2026-12-02", End::UpdatesUntil("2027-12-01".into()), 1).unwrap();
        assert_eq!(state_at(&l, i64::MAX - 1), State::Valid, "no end");
        let updates_end = rome_midnight((2027, 12, 2));
        assert_eq!(l.updates_end(), Some(updates_end));
        assert_eq!(covers(&l, updates_end - 1, None), Ok(()), "built on the last day of the updates");
        assert_eq!(covers(&l, updates_end, None), Err(Uncovered::NewerVersion));
        assert_eq!(covers(&l, i64::MAX, None), Err(Uncovered::NewerVersion), "unknown release time: not covered");
        // a perpetual licence wins over an annual one
        let annual = sample();
        assert_eq!(best(&[annual.clone(), l.clone()], annual.starts_at + 10 + DAY_TEST).unwrap().id, "JBJ-P-1");
    }

    const DAY_TEST: i64 = 400 * 86_400;

    #[test]
    fn master_works_only_on_its_computers() {
        let code = machine_code_from("ABCDEF00-1111-2222-3333-444455556666");
        assert!(is_machine_code(&code), "{code}");
        assert_eq!(code, machine_code_from("  abcdef00-1111-2222-3333-444455556666\n"), "case and spaces do not matter");
        assert_ne!(code, machine_code_from("ABCDEF00-1111-2222-3333-444455556667"));
        let l = new_licence("JBJ-M-1", Kind::Master, sample().licensee, vec![], "2026-12-02", End::Machines(vec![code.to_lowercase()]), 1).unwrap();
        assert_eq!(l.machines, vec![code.clone()], "codes stored in upper case");
        assert_eq!(covers(&l, i64::MAX, Some(&code)), Ok(()), "every version");
        assert_eq!(covers(&l, 0, Some("0000-0000-0000-0000")), Err(Uncovered::OtherMachine));
        assert_eq!(covers(&l, 0, None), Err(Uncovered::OtherMachine), "unknown computer");
        assert_eq!(state_at(&l, i64::MAX - 1), State::Valid);
    }

    #[test]
    fn this_computer_has_a_code() {
        // on the development and CI machines the system identifier is readable
        if let Some(code) = machine_code() {
            assert!(is_machine_code(&code), "{code}");
            assert_eq!(machine_code(), Some(code), "stable");
        }
    }
}

#[cfg(all(test, feature = "sign"))]
mod signed_tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    fn keys() -> (SigningKey, Vec<PublicKey>) {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk = PublicKey { kid: "t1", key: sk.verifying_key().to_bytes() };
        (sk, vec![pk])
    }

    fn lic() -> Licence {
        new_licence("JBJ-T-1", Kind::Trial, Company { name: "Prova".into(), vat: "IT1".into() }, vec![Company { name: "Gruppo".into(), vat: "IT2".into() }], "2026-12-01", End::Until("2026-12-31".into()), 1).unwrap()
    }

    #[test]
    fn round_trip_and_tampering() {
        let (sk, pks) = keys();
        let text = sign(&lic(), "t1", &sk).unwrap();
        assert_eq!(verify(&text, &pks).unwrap(), lic());
        // another key id, a changed payload, a changed signature
        assert!(matches!(verify(&text.replace("\"t1\"", "\"k9\""), &pks), Err(Error::UnknownKey(_))));
        let mut env: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut payload: serde_json::Value = serde_json::from_slice(&B64.decode(env["payload"].as_str().unwrap()).unwrap()).unwrap();
        payload["validUntil"] = "2099-12-31".into();
        env["payload"] = B64.encode(serde_json::to_vec(&payload).unwrap()).into();
        assert_eq!(verify(&env.to_string(), &pks), Err(Error::BadSignature));
        let other = SigningKey::from_bytes(&[8u8; 32]);
        let forged = sign(&lic(), "t1", &other).unwrap();
        assert_eq!(verify(&forged, &pks), Err(Error::BadSignature));
        assert!(matches!(verify("{}", &pks), Err(Error::Malformed(_))));
        assert_eq!(verify(&"x".repeat(MAX_LEN + 1), &pks), Err(Error::TooLarge));
    }

    #[test]
    fn perpetual_and_master_round_trip_and_annual_files_keep_their_bytes() {
        let (sk, pks) = keys();
        let p = new_licence("JBJ-P", Kind::Perpetual, lic().licensee, vec![], "2026-12-02", End::UpdatesUntil("2027-12-01".into()), 1).unwrap();
        assert_eq!(verify(&sign(&p, "t1", &sk).unwrap(), &pks).unwrap(), p);
        let m = new_licence("JBJ-M", Kind::Master, lic().licensee, vec![], "2026-12-02", End::Machines(vec!["0123-4567-89AB-CDEF".into()]), 1).unwrap();
        assert_eq!(verify(&sign(&m, "t1", &sk).unwrap(), &pks).unwrap(), m);
        // an annual payload written by the first version of the format (no new fields) still verifies
        let text = sign(&lic(), "t1", &sk).unwrap();
        let env: serde_json::Value = serde_json::from_str(&text).unwrap();
        let payload = String::from_utf8(B64.decode(env["payload"].as_str().unwrap()).unwrap()).unwrap();
        assert!(payload.contains("\"validUntil\":\"2026-12-31\"") && payload.contains("\"expiresAt\":") && !payload.contains("updatesUntil") && !payload.contains("machines"));
    }
}
