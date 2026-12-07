// Port extension (absent in JS): the read bit of an entry from the data that `statat` returned on the directory
// descriptor, so the answer and the size in the listing come from one look at the entry, not from a second path walk.
use super::safe_dir::Stat;

const S_IFMT: u32 = 0o170_000;
const S_IFREG: u32 = 0o100_000;

/// The entry is a regular file (the type bits of the mode).
pub(crate) fn is_regular(st: &Stat) -> bool {
    st.mode & S_IFMT == S_IFREG
}

/// Whether the process may read the entry by its mode bits: the owner class, then the group class (effective
/// group or a supplementary group), then the other class. The superuser reads every regular file.
#[cfg(unix)]
pub(crate) fn can_read(st: &Stat) -> bool {
    let euid = rustix::process::geteuid().as_raw();
    let egid = rustix::process::getegid().as_raw();
    let groups: Vec<u32> = rustix::process::getgroups()
        .unwrap_or_default()
        .iter()
        .map(|g| g.as_raw())
        .collect();
    can_read_as(st, euid, egid, &groups)
}

/// `can_read` for a given user: effective user and group, and supplementary groups.
#[cfg(unix)]
pub(crate) fn can_read_as(st: &Stat, euid: u32, egid: u32, groups: &[u32]) -> bool {
    if euid == 0 {
        return true;
    }
    let in_group = || st.gid == egid || groups.contains(&st.gid);
    decide(st, euid == st.uid, in_group)
}

#[cfg(not(unix))]
pub(crate) fn can_read(_st: &Stat) -> bool {
    true
}

#[cfg(unix)]
fn decide(st: &Stat, owner: bool, in_group: impl FnOnce() -> bool) -> bool {
    let bit = if owner {
        0o400
    } else if in_group() {
        0o040
    } else {
        0o004
    };
    st.mode & bit != 0
}

#[cfg(test)]
#[path = "safe_perm_tests.rs"]
mod tests;
