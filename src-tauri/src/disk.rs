//! Disk helpers for the output: free space on its volume, free numbered names, safe moves.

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

/// The first stem free in `dir` for every extension in `exts` together: `stem`, `stem (2)`,
/// `stem (3)`… so that `Libro (2).pdf` and `Libro (2).log` (and `Libro (2)_jbj_debug`) always
/// share their number and never overwrite anything. An extension is written with its dot
/// (".pdf") or as a suffix ("_jbj_debug").
pub fn free_paired_stem(dir: &Path, stem: &str, exts: &[&str]) -> String {
    let taken = |s: &str| exts.iter().any(|e| dir.join(format!("{s}{e}")).exists());
    if !taken(stem) {
        return stem.to_string();
    }
    (2u32..).map(|n| format!("{stem} ({n})")).find(|s| !taken(s)).expect("a free name")
}

/// Moves a file: an atomic rename when possible, else (another volume) copy, `sync_all` and
/// remove the source. The destination must not exist: never overwritten.
pub fn move_file_safe(src: &Path, dst: &Path) -> std::io::Result<()> {
    if dst.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("{} already exists", dst.display())));
    }
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if src.exists() && !dst.exists() && cross_device(&e) => {
            let mut from = std::fs::File::open(src)?;
            let mut to = std::fs::OpenOptions::new().write(true).create_new(true).open(dst)?;
            let copied = std::io::copy(&mut from, &mut to).and_then(|_| to.sync_all());
            if let Err(e) = copied {
                drop(to);
                let _ = std::fs::remove_file(dst);
                return Err(e);
            }
            std::fs::remove_file(src)
        }
        Err(e) => Err(e),
    }
}

/// A rename that failed because source and destination are on different volumes.
fn cross_device(e: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        e.raw_os_error() == Some(libc::EXDEV)
    }
    #[cfg(windows)]
    {
        e.raw_os_error() == Some(17) // ERROR_NOT_SAME_DEVICE
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = e;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_stem_keeps_pdf_and_log_numbers_together() {
        let dir = std::env::temp_dir().join(format!("jbj-paired-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exts = [".pdf", ".log", "_jbj_debug"];
        assert_eq!(free_paired_stem(&dir, "Libro", &exts), "Libro");
        std::fs::write(dir.join("Libro.pdf"), b"x").unwrap();
        assert_eq!(free_paired_stem(&dir, "Libro", &exts), "Libro (2)");
        // only the log of number 2 exists: number 2 is taken for both
        std::fs::write(dir.join("Libro (2).log"), b"x").unwrap();
        assert_eq!(free_paired_stem(&dir, "Libro", &exts), "Libro (3)");
        std::fs::create_dir_all(dir.join("Libro (3)_jbj_debug")).unwrap();
        assert_eq!(free_paired_stem(&dir, "Libro", &exts), "Libro (4)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("jbj-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.pdf"), dir.join("b.pdf"));
        std::fs::write(&a, b"one").unwrap();
        move_file_safe(&a, &b).unwrap();
        assert!(!a.exists() && std::fs::read(&b).unwrap() == b"one");
        std::fs::write(&a, b"two").unwrap();
        assert!(move_file_safe(&a, &b).is_err());
        assert_eq!(std::fs::read(&b).unwrap(), b"one");
        assert!(a.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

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
