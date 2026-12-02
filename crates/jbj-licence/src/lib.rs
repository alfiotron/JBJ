//! JBJ licence file (`.jbjlic`): a JSON envelope holding the exact payload bytes (Base64url)
//! and an Ed25519 signature over `DOMAIN + payload`. The payload is read only after the
//! signature is verified, so there is no canonical JSON to get wrong.
//!
//! ```json
//! {"jbjLicence":1,"kid":"k1","payload":"<base64url>","sig":"<base64url>"}
//! ```
//!
//! A licence belongs to a company (identified by its VAT number), may name other companies
//! of the same group, and is valid from 00:00 of `validFrom` to the end of `validUntil`
//! (Italian time, both included). There is no grace period: the end is the end.
//!
//! Shared by the app (verification only) and the generator (`sign` feature), so the two can
//! never disagree on the format.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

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
    pub valid_until: String,
    /// 00:00 of `valid_from` in Rome (seconds since the epoch, UTC).
    pub starts_at: i64,
    /// 00:00 of the day after `valid_until` in Rome (exclusive end).
    pub expires_at: i64,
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
    let until = parse_date(&lic.valid_until).ok_or(Error::Inconsistent("validUntil is not a date"))?;
    if lic.starts_at != rome_midnight(from) || lic.expires_at != rome_midnight(next_day(until)) {
        return Err(Error::Inconsistent("dates and times differ"));
    }
    if lic.expires_at <= lic.starts_at {
        return Err(Error::Inconsistent("ends before it starts"));
    }
    Ok(())
}

/// Builds a licence for the given days (Italian time, both included).
#[allow(clippy::too_many_arguments)]
pub fn new_licence(id: &str, kind: Kind, licensee: Company, also_covers: Vec<Company>, valid_from: &str, valid_until: &str, issued_at: i64) -> Result<Licence, Error> {
    let from = parse_date(valid_from).ok_or(Error::Inconsistent("validFrom is not a date (YYYY-MM-DD)"))?;
    let until = parse_date(valid_until).ok_or(Error::Inconsistent("validUntil is not a date (YYYY-MM-DD)"))?;
    let lic = Licence {
        format: FORMAT,
        id: id.trim().to_string(),
        kind,
        licensee,
        also_covers,
        issued_at,
        valid_from: format_date(from),
        valid_until: format_date(until),
        starts_at: rome_midnight(from),
        expires_at: rome_midnight(next_day(until)),
    };
    check(&lic)?;
    Ok(lic)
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
    } else if now < lic.expires_at {
        State::Valid
    } else {
        State::Expired
    }
}

/// The licence that decides: a valid one ending last; else the next one to start; else the
/// one that expired last (for the message).
pub fn best(lics: &[Licence], now: i64) -> Option<&Licence> {
    let valid = lics.iter().filter(|l| state_at(l, now) == State::Valid).max_by_key(|l| (l.expires_at, l.issued_at));
    let next = || lics.iter().filter(|l| state_at(l, now) == State::NotYet).min_by_key(|l| l.starts_at);
    let last = || lics.iter().max_by_key(|l| (l.expires_at, l.issued_at));
    valid.or_else(next).or_else(last)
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
            "2027-11-30",
            1_796_000_000,
        )
        .unwrap()
    }

    #[test]
    fn validity_includes_the_last_day_until_midnight_in_rome() {
        let l = sample();
        let end = rome_midnight((2027, 12, 1));
        assert_eq!(l.expires_at, end);
        assert_eq!(state_at(&l, end - 1), State::Valid);
        assert_eq!(state_at(&l, end), State::Expired);
        assert_eq!(state_at(&l, l.starts_at - 1), State::NotYet);
    }

    #[test]
    fn best_prefers_the_valid_licence_ending_last() {
        let a = sample();
        let mut b = new_licence("JBJ-2027-0002", Kind::Full, a.licensee.clone(), vec![], "2027-12-01", "2028-11-30", 1_820_000_000).unwrap();
        let now = a.starts_at + 10;
        assert_eq!(best(&[a.clone(), b.clone()], now).unwrap().id, a.id, "renewal not started yet");
        assert_eq!(best(&[a.clone(), b.clone()], b.starts_at + 10).unwrap().id, b.id);
        b.expires_at = a.expires_at - 1; // pretend
        assert_eq!(best(&[a.clone()], a.expires_at + 5).unwrap().id, a.id, "expired: still the one to show");
        assert!(best(&[], now).is_none());
    }

    #[test]
    fn inconsistent_fields_are_refused() {
        let mut l = sample();
        l.expires_at += 3_600;
        assert!(matches!(check(&l), Err(Error::Inconsistent(_))));
        let mut l = sample();
        l.licensee.vat = " ".into();
        assert!(matches!(check(&l), Err(Error::Inconsistent(_))));
        assert!(new_licence("x", Kind::Trial, sample().licensee, vec![], "2027-02-01", "2027-01-31", 0).is_err());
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
        new_licence("JBJ-T-1", Kind::Trial, Company { name: "Prova".into(), vat: "IT1".into() }, vec![Company { name: "Gruppo".into(), vat: "IT2".into() }], "2026-12-01", "2026-12-31", 1).unwrap()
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
}
