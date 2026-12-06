// Port extension (absent in JS): creating a file or a folder for POST under `--safe-mode`. On unix the parent is
// opened first and checked to lie inside the root; the new entry is made relative to that descriptor, and a new level
// is entered with `O_NOFOLLOW`, so a link swapped in after the path check cannot send the write outside the root.
use std::io;
use std::path::Path;

/// Creates an empty file (`O_EXCL`: an existing entry, even a dangling link, gives `AlreadyExists`) or a folder with
/// its missing parents (an existing folder is success). `None` — the parent lies outside the root.
#[cfg(unix)]
pub(crate) async fn create_in(root: &Path, new: &str, folder: bool) -> Option<io::Result<()>> {
    let (root, new) = (root.to_owned(), new.to_owned());
    let job = move || {
        if folder {
            make_folder(&root, Path::new(&new))
        } else {
            make_file(&root, Path::new(&new))
        }
    };
    match tokio::task::spawn_blocking(job).await {
        Ok(r) => r,
        Err(e) => Some(Err(io::Error::other(e))),
    }
}

#[cfg(unix)]
fn bad_name() -> Option<io::Result<()>> {
    Some(Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "no entry name",
    )))
}

/// `a/b` -> `a`; `b` -> `.`.
#[cfg(unix)]
fn parent_of(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

#[cfg(unix)]
fn make_file(root: &Path, new: &Path) -> Option<io::Result<()>> {
    use rustix::fs::{Mode, OFlags, openat};
    let Some(name) = new.file_name() else {
        return bad_name();
    };
    if new.as_os_str().as_encoded_bytes().ends_with(b"/") {
        return bad_name();
    }
    let parent = match super::safe_dir::open_dir_in(root, parent_of(new)) {
        Ok(Some(fd)) => fd,
        Ok(None) => return None,
        Err(e) => return Some(Err(e)),
    };
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let made = openat(&parent, name, flags, Mode::from_bits_truncate(0o666));
    Some(made.map(|_| ()).map_err(io::Error::from))
}

/// Opens the folder `name` below `fd`; a link at `name` is refused, never followed.
#[cfg(unix)]
fn enter(fd: impl std::os::fd::AsFd, name: &std::ffi::OsStr) -> io::Result<std::os::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags, openat};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(openat(fd, name, flags, Mode::empty())?)
}

#[cfg(unix)]
fn make_folder(root: &Path, new: &Path) -> Option<io::Result<()>> {
    use rustix::fs::{Mode, mkdirat};
    use rustix::io::Errno;
    // Climb to the nearest existing ancestor; only "does not exist" lets the climb go on.
    let mut missing = Vec::new();
    let mut at = new;
    let mut fd = loop {
        match super::safe_dir::open_dir_in(root, at) {
            Ok(Some(fd)) => break fd,
            Ok(None) => return None,
            Err(e) if e.kind() == io::ErrorKind::NotFound && at != Path::new(".") => {
                let Some(name) = at.file_name() else {
                    return bad_name();
                };
                missing.push(name);
                at = parent_of(at);
            }
            Err(e) => return Some(Err(e)),
        }
    };
    for name in missing.into_iter().rev() {
        match mkdirat(&fd, name, Mode::from_bits_truncate(0o777)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(e) => return Some(Err(e.into())),
        }
        fd = match enter(&fd, name) {
            Ok(next) => next,
            Err(e) => return Some(Err(e)),
        };
    }
    Some(Ok(()))
}

/// No descriptor-relative calls here: the path is used as it is.
#[cfg(not(unix))]
pub(crate) async fn create_in(_root: &Path, new: &str, folder: bool) -> Option<io::Result<()>> {
    let done = if folder {
        tokio::fs::create_dir_all(new).await
    } else {
        tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(new)
            .await
            .map(|_| ())
    };
    Some(done)
}

#[cfg(all(test, unix))]
#[path = "safe_create_tests.rs"]
mod tests;
