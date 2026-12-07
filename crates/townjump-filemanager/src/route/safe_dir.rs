// Port extension (absent in JS): directory reads for `--safe-mode`. On unix the directory is opened first, the open
// descriptor is checked to lie inside the root, and the entries are read from that same descriptor, so a link swapped
// in after a path check cannot send the read outside the root. Every read spends a per-request budget of entries.
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(unix)]
use std::os::fd::OwnedFd;

/// One directory entry; the type is taken without following links.
pub(crate) struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub is_link: bool,
    /// Size and owner data from `statat` on the directory descriptor (unix only; `None` elsewhere).
    pub stat: Option<Stat>,
}

/// What `statat` on the directory descriptor returned for one entry (the entry itself, links not followed).
// Windows builds never fill it: the owner fields are read on unix only.
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Clone, Copy)]
pub(crate) struct Stat {
    pub len: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

/// Entries that one request may still read. Clones share the same counter.
#[derive(Clone)]
pub(crate) struct Budget(Arc<AtomicUsize>);

impl Budget {
    pub(crate) fn new(entries: usize) -> Budget {
        Budget(Arc::new(AtomicUsize::new(entries)))
    }

    /// Takes one entry; `false` when none is left.
    fn spend(&self) -> bool {
        self.0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
            .is_ok()
    }
}

/// What a `--safe-mode` directory read needs: the canonical root and the request budget.
#[derive(Clone)]
pub(crate) struct Guard {
    pub root: PathBuf,
    pub budget: Budget,
}

struct Raw {
    name: String,
    is_dir: bool,
    is_link: bool,
    len: u64,
    stat: Option<Stat>,
}

/// Opens `dir` and checks the open descriptor: `Ok(None)` — it lies outside `root`; `Err` — it cannot be opened.
#[cfg(unix)]
pub(crate) fn open_dir_in(root: &Path, dir: &Path) -> io::Result<Option<OwnedFd>> {
    use rustix::fs::{Mode, OFlags, open};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = open(dir, flags, Mode::empty())?;
    let probe = tokio::fs::File::from_std(std::fs::File::from(fd.try_clone()?));
    Ok(super::safe::fd_path_inside(root, &probe).map(|_| fd))
}

#[cfg(unix)]
fn scan_sync(root: &Path, dir: &str, budget: &Budget) -> io::Result<(Vec<Raw>, bool)> {
    use rustix::fs::{AtFlags, Dir, FileType, statat};
    let Some(fd) = open_dir_in(root, Path::new(dir))? else {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "directory outside the root",
        ));
    };
    let mut rd = Dir::read_from(&fd)?;
    let mut out = Vec::new();
    while let Some(item) = rd.read() {
        let item = item?;
        let name = item.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        if !budget.spend() {
            return Ok((out, true));
        }
        // An entry that vanished or cannot be examined is skipped, as with `file_type` before.
        let Ok(st) = statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW) else {
            continue;
        };
        let kind = FileType::from_raw_mode(st.st_mode);
        // `st_mode` is u16 on macOS and u32 on Linux: the conversion is needed only on macOS.
        #[allow(clippy::useless_conversion)]
        let mode = u32::from(st.st_mode);
        out.push(Raw {
            name: name.to_string_lossy().into_owned(),
            is_dir: kind == FileType::Directory,
            is_link: kind == FileType::Symlink,
            len: u64::try_from(st.st_size).unwrap_or(0),
            stat: Some(Stat {
                len: u64::try_from(st.st_size).unwrap_or(0),
                mode,
                uid: st.st_uid,
                gid: st.st_gid,
            }),
        });
    }
    Ok((out, false))
}

#[cfg(not(unix))]
fn scan_sync(_root: &Path, dir: &str, budget: &Budget) -> io::Result<(Vec<Raw>, bool)> {
    let mut out = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let item = item?;
        if !budget.spend() {
            return Ok((out, true));
        }
        let Ok(meta) = std::fs::symlink_metadata(item.path()) else {
            continue;
        };
        out.push(Raw {
            name: item.file_name().to_string_lossy().into_owned(),
            is_dir: meta.is_dir(),
            is_link: meta.is_symlink(),
            len: meta.len(),
            stat: None,
        });
    }
    Ok((out, false))
}

async fn scan(guard: &Guard, dir: &str) -> io::Result<(Vec<Raw>, bool)> {
    let (root, dir, budget) = (guard.root.clone(), dir.to_owned(), guard.budget.clone());
    tokio::task::spawn_blocking(move || scan_sync(&root, &dir, &budget))
        .await
        .map_err(io::Error::other)?
}

/// Entries of `dir` (unsorted) and whether the budget ran out before the end. `Err` — the directory cannot be
/// read or lies outside the root.
pub(crate) async fn read(guard: &Guard, dir: &str) -> io::Result<(Vec<Entry>, bool)> {
    let (raw, out_of_budget) = scan(guard, dir).await?;
    let all = raw
        .into_iter()
        .map(|r| Entry {
            name: r.name,
            is_dir: r.is_dir,
            is_link: r.is_link,
            stat: r.stat,
        })
        .collect();
    Ok((all, out_of_budget))
}

/// The directory opens inside the root and can be listed.
#[cfg(unix)]
pub(crate) async fn dir_ok(root: &Path, dir: &str) -> bool {
    let (root, dir) = (root.to_owned(), dir.to_owned());
    let check = move || {
        let fd = open_dir_in(&root, Path::new(&dir)).ok().flatten()?;
        rustix::fs::Dir::read_from(&fd).ok().map(|_| ())
    };
    tokio::task::spawn_blocking(check)
        .await
        .is_ok_and(|r| r.is_some())
}

#[cfg(not(unix))]
pub(crate) async fn dir_ok(_root: &Path, dir: &str) -> bool {
    tokio::fs::read_dir(dir).await.is_ok()
}

/// Sum of sizes of direct non-directory children (links count when they stay inside the root); any read error
/// gives 0, an exhausted budget gives the sum so far.
pub(crate) async fn size(guard: &Guard, dir: &str) -> u64 {
    let Ok((raw, _)) = scan(guard, dir).await else {
        return 0;
    };
    let mut total = 0;
    for r in raw.into_iter().filter(|r| !r.is_dir) {
        if !r.is_link {
            total += r.len;
            continue;
        }
        let path = Path::new(dir).join(&r.name);
        if !super::safe::confined(&guard.root, &path.to_string_lossy()).await {
            continue;
        }
        if let Ok(m) = tokio::fs::metadata(&path).await {
            total += m.len();
        }
    }
    total
}

#[cfg(all(test, unix))]
#[path = "safe_dir_tests.rs"]
mod tests;
