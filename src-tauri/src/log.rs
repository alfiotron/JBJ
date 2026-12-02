//! The job log: a plain text file the user can open from Settings › Advanced.
//! Normal runs write a short summary; with Debug on, every image is described.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use crate::LockExt;
use std::sync::Mutex;

/// Keeps the log below ~2 MB: when bigger, the old file becomes `jbj.1.log`.
const MAX_SIZE: u64 = 2 * 1024 * 1024;

pub struct Log {
    file: Mutex<Option<File>>,
    pub path: Option<PathBuf>,
    pub verbose: bool,
    /// Lines of this job alone (hot folders: copied into the `.log` next to a WARNING / ERROR PDF).
    captured: Option<Mutex<Vec<String>>>,
}

impl Log {
    /// Opens (appending) `<dir>/jbj.log`; if the folder cannot be written the log goes to stderr only.
    pub fn open(dir: Option<&Path>, verbose: bool) -> Self {
        let path = dir.map(|d| d.join("jbj.log"));
        let file = path.as_ref().and_then(|p| {
            std::fs::create_dir_all(p.parent()?).ok()?;
            if std::fs::metadata(p).map(|m| m.len() > MAX_SIZE).unwrap_or(false) {
                let _ = std::fs::rename(p, p.with_file_name("jbj.1.log"));
            }
            OpenOptions::new().create(true).append(true).open(p).ok()
        });
        let path = if file.is_some() { path } else { None };
        Self { file: Mutex::new(file), path, verbose, captured: None }
    }

    /// As [`Log::open`], also keeping this job's lines in memory ([`Log::take_lines`]).
    pub fn open_capturing(dir: Option<&Path>, verbose: bool) -> Self {
        Self { captured: Some(Mutex::new(Vec::new())), ..Self::open(dir, verbose) }
    }

    pub fn none() -> Self {
        Self { file: Mutex::new(None), path: None, verbose: false, captured: None }
    }

    /// The lines captured so far (with their time stamps), emptying the buffer.
    pub fn take_lines(&self) -> Vec<String> {
        self.captured.as_ref().map(|c| std::mem::take(&mut *c.lock().unwrap_or_else(|p| p.into_inner()))).unwrap_or_default()
    }

    pub fn line(&self, msg: &str) {
        let stamp = chrono_like_now();
        let text = format!("{stamp}  {msg}\n");
        if let Some(c) = &self.captured {
            c.lock().unwrap_or_else(|p| p.into_inner()).push(format!("{stamp}  {msg}"));
        }
        if let Some(f) = self.file.locked().as_mut() {
            let _ = f.write_all(text.as_bytes());
        }
        if cfg!(debug_assertions) {
            eprint!("{text}");
        }
    }

    /// Detail lines, written only with Debug on.
    pub fn detail(&self, msg: &str) {
        if self.verbose {
            self.line(msg);
        }
    }
}

/// The current local time as the log writes it ("2026-11-27 22:40:05 +01:00").
pub fn now_stamp() -> String {
    chrono_like_now()
}

/// "2026-11-27 22:40:05 +01:00" in local system time without extra dependencies (falls back to UTC).
fn chrono_like_now() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    format_epoch(now, local_offset_seconds(now))
}

fn format_epoch(epoch_secs: i64, offset_secs: Option<i64>) -> String {
    let local_secs = epoch_secs + offset_secs.unwrap_or(0);
    let days = local_secs.div_euclid(86_400);
    let tod = local_secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    match offset_secs {
        Some(off) => {
            let sign = if off < 0 { '-' } else { '+' };
            let abs = off.unsigned_abs();
            let oh = abs / 3600;
            let om = (abs % 3600) / 60;
            format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} {sign}{oh:02}:{om:02}", tod / 3600, tod % 3600 / 60, tod % 60)
        }
        None => format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC", tod / 3600, tod % 3600 / 60, tod % 60),
    }
}

/// Civil calendar date `(year, month 1..=12, day 1..=31)` from days since 1970-01-01 (Howard Hinnant).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[repr(C)]
#[derive(Default)]
struct CTm {
    tm_sec: i32,
    tm_min: i32,
    tm_hour: i32,
    tm_mday: i32,
    tm_mon: i32,
    tm_year: i32,
    tm_wday: i32,
    tm_yday: i32,
    tm_isdst: i32,
    // glibc / macOS / BSD extend `struct tm` with `long tm_gmtoff; const char *tm_zone;`.
    #[cfg(unix)]
    _tm_gmtoff: isize,
    #[cfg(unix)]
    _tm_zone: *const u8,
}

fn offset_from_tm(epoch_secs: i64, tm: &CTm) -> i64 {
    let local_days = days_from_civil(1900 + tm.tm_year as i64, 1 + tm.tm_mon as i64, tm.tm_mday as i64);
    let local_secs = local_days * 86_400 + tm.tm_hour as i64 * 3600 + tm.tm_min as i64 * 60 + tm.tm_sec as i64;
    local_secs - epoch_secs
}

#[cfg(unix)]
fn local_offset_seconds(epoch_secs: i64) -> Option<i64> {
    unsafe extern "C" {
        fn localtime_r(timep: *const isize, result: *mut CTm) -> *mut CTm;
    }
    let t = epoch_secs as isize;
    let mut tm = CTm::default();
    let ptr = unsafe { localtime_r(&t, &mut tm) };
    (!ptr.is_null()).then(|| offset_from_tm(epoch_secs, &tm))
}

#[cfg(windows)]
fn local_offset_seconds(epoch_secs: i64) -> Option<i64> {
    unsafe extern "C" {
        fn _localtime64_s(tm: *mut CTm, time: *const i64) -> i32;
    }
    let t = epoch_secs;
    let mut tm = CTm::default();
    let rc = unsafe { _localtime64_s(&mut tm, &t) };
    (rc == 0).then(|| offset_from_tm(epoch_secs, &tm))
}

#[cfg(not(any(unix, windows)))]
fn local_offset_seconds(_epoch_secs: i64) -> Option<i64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_local_timestamp_with_offset() {
        assert_eq!(format_epoch(0, Some(3600)), "1970-01-01 01:00:00 +01:00");
        assert_eq!(format_epoch(0, Some(-1800)), "1969-12-31 23:30:00 -00:30");
        assert_eq!(format_epoch(0, Some(19_800)), "1970-01-01 05:30:00 +05:30");
        assert_eq!(format_epoch(0, None), "1970-01-01 00:00:00 UTC");
        // Live system call succeeds on unix/windows and matches YYYY-MM-DD HH:MM:SS ±HH:MM (or UTC).
        let now = chrono_like_now();
        assert!(now.len() >= 23, "unexpected timestamp: {now}");
        assert!(now.contains(':') && (now.ends_with("UTC") || now.contains('+') || now[19..].contains('-')));
    }

    #[test]
    fn capturing_log_keeps_the_job_lines() {
        let log = Log::open_capturing(None, false);
        log.line("first");
        log.detail("hidden without Debug");
        log.line("second");
        let lines = log.take_lines();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("  first") && lines[1].ends_with("  second"));
        assert!(log.take_lines().is_empty(), "the buffer is emptied");
        assert!(Log::open(None, false).take_lines().is_empty());
    }
}
