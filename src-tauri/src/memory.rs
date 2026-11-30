//! Memory limits of a job: the physical RAM of the computer, the share the image engine may
//! use at once, and the largest decoded stream accepted from a PDF. Sizes declared in a PDF
//! are checked against these before anything is allocated, so a huge or malicious file stops
//! the job with a message instead of aborting the app (a failed allocation cannot be caught).

/// Largest decoded stream (page content, form, image samples) accepted from a PDF.
pub const MAX_STREAM_BYTES: u64 = 1 << 30;

/// Share of the physical RAM the images being resampled at the same time may use.
const ENGINE_SHARE: f64 = 0.5;
/// Engine budget when the RAM cannot be read.
const FALLBACK_BUDGET: u64 = 4 << 30;
/// Never below this, also on small machines (a single large page must still work).
const MIN_BUDGET: u64 = 1 << 30;

/// Bytes of physical RAM (None if unknown).
#[cfg(target_os = "macos")]
pub fn physical_memory() -> Option<u64> {
    let mut size: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    // SAFETY: the name is NUL-terminated; `size` / `len` describe a writable u64.
    let rc = unsafe { libc::sysctlbyname(c"hw.memsize".as_ptr(), (&mut size as *mut u64).cast(), &mut len, std::ptr::null_mut(), 0) };
    (rc == 0 && size > 0).then_some(size)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn physical_memory() -> Option<u64> {
    // SAFETY: sysconf has no preconditions.
    let (pages, page) = unsafe { (libc::sysconf(libc::_SC_PHYS_PAGES), libc::sysconf(libc::_SC_PAGESIZE)) };
    (pages > 0 && page > 0).then(|| pages as u64 * page as u64)
}

#[cfg(windows)]
pub fn physical_memory() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: MEMORYSTATUSEX is plain data; dwLength must be set before the call.
    let mut st: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    st.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let ok = unsafe { GlobalMemoryStatusEx(&mut st) };
    (ok != 0 && st.ullTotalPhys > 0).then_some(st.ullTotalPhys)
}

#[cfg(not(any(unix, windows)))]
pub fn physical_memory() -> Option<u64> {
    None
}

/// Bytes the images resampled at the same time may use together.
pub fn engine_budget() -> u64 {
    budget_for(physical_memory())
}

fn budget_for(ram: Option<u64>) -> u64 {
    match ram {
        Some(r) => ((r as f64 * ENGINE_SHARE) as u64).max(MIN_BUDGET),
        None => FALLBACK_BUDGET,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_ram_of_this_computer() {
        let ram = physical_memory().expect("physical RAM");
        assert!(ram >= 1 << 30, "{ram}");
    }

    #[test]
    fn budget_is_half_the_ram_with_a_floor() {
        assert_eq!(budget_for(Some(16 << 30)), 8 << 30);
        assert_eq!(budget_for(Some(1 << 30)), MIN_BUDGET);
        assert_eq!(budget_for(None), FALLBACK_BUDGET);
    }
}
