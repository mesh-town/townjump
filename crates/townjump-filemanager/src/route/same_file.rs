// Port extension (absent in JS): where an open descriptor lives, for `--safe-mode`.
use std::path::{Path, PathBuf};

/// Path of the object behind the open `file`, taken from the descriptor itself (not from a second lookup by path).
/// `None` — the OS cannot tell, or the file is deleted.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn path_of(file: &tokio::fs::File) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::AsRawFd;
    let path = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()?;
    (!path.as_os_str().as_bytes().ends_with(b" (deleted)")).then_some(path)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) fn path_of(file: &tokio::fs::File) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let path = rustix::fs::getpath(file).ok()?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(path.to_bytes())))
}

/// `GetFinalPathNameByHandleW` on the descriptor: the `\\?\C:\...` form, the same as `canonicalize` returns.
#[cfg(windows)]
pub(crate) fn path_of(file: &tokio::fs::File) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    let handle = file.as_raw_handle();
    let mut buf = vec![0u16; 512];
    loop {
        let len = final_path(handle, &mut buf) as usize;
        if len == 0 {
            return None;
        }
        if len <= buf.len() {
            return Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..len])));
        }
        buf.resize(len, 0);
    }
}

/// The only FFI call of the crate. Returns the length in `u16` units, or the needed size if `buf` is too small, or 0.
#[cfg(windows)]
#[allow(unsafe_code)]
fn final_path(handle: std::os::windows::io::RawHandle, buf: &mut [u16]) -> u32 {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW, VOLUME_NAME_DOS,
    };
    let size = u32::try_from(buf.len()).unwrap_or(u32::MAX);
    // SAFETY: `buf` is a valid writable buffer of `size` units; the handle is open for the whole call.
    unsafe {
        GetFinalPathNameByHandleW(
            handle,
            buf.as_mut_ptr(),
            size,
            FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
        )
    }
}

/// No way to ask a descriptor for its path on this OS: refuse.
#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    windows
)))]
pub(crate) fn path_of(_file: &tokio::fs::File) -> Option<PathBuf> {
    None
}

/// `path` (taken from the descriptor) still names the object behind `file`. On macOS the kernel can keep the old path
/// of a file that another file replaced, so unix compares device and inode. Any failure counts as "no".
#[cfg(unix)]
pub(crate) async fn names_open_file(file: &tokio::fs::File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(open) = file.metadata().await else {
        return false;
    };
    let Ok(found) = tokio::fs::metadata(path).await else {
        return false;
    };
    open.dev() == found.dev() && open.ino() == found.ino()
}

/// Windows: the path came from the handle itself, there is nothing more to compare.
#[cfg(windows)]
pub(crate) async fn names_open_file(_file: &tokio::fs::File, _path: &Path) -> bool {
    true
}

#[cfg(not(any(unix, windows)))]
pub(crate) async fn names_open_file(_file: &tokio::fs::File, _path: &Path) -> bool {
    false
}
