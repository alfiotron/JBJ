//! Disk helpers for the output: free space on its volume and a free numbered name.

use std::path::{Path, PathBuf};

/// Bytes the current user can still write on the volume holding `dir` (None if unknown).
#[cfg(unix)]
pub fn available_space(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a valid NUL-terminated path and `st` a writable statvfs.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)] // the field types differ between platforms
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

#[cfg(windows)]
pub fn available_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut free: u64 = 0;
    // SAFETY: `wide` is NUL-terminated; the other out-pointers may be null.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut())
    };
    (ok != 0).then_some(free)
}

#[cfg(not(any(unix, windows)))]
pub fn available_space(_dir: &Path) -> Option<u64> {
    None
}

/// `path` if nothing is there, else the first free `name (2).pdf`, `name (3).pdf`…
pub fn free_output_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2u32..)
        .map(|n| path.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("a free name")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_the_name_when_taken() {
        let dir = std::env::temp_dir().join(format!("jbj-disk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("Processed_libro.pdf");
        let _ = std::fs::remove_file(&p);
        assert_eq!(free_output_path(&p), p);
        std::fs::write(&p, b"x").unwrap();
        assert_eq!(free_output_path(&p), dir.join("Processed_libro (2).pdf"));
        std::fs::write(dir.join("Processed_libro (2).pdf"), b"x").unwrap();
        assert_eq!(free_output_path(&p), dir.join("Processed_libro (3).pdf"));
        assert!(available_space(&dir).is_some_and(|b| b > 0));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
