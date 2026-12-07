use super::*;

fn st(mode: u32) -> Stat {
    Stat {
        len: 0,
        mode: S_IFREG | mode,
        uid: 1,
        gid: 2,
    }
}

#[cfg(unix)]
#[test]
fn owner_class_wins_over_other_class() {
    assert!(!decide(&st(0o044), true, || false));
    assert!(decide(&st(0o400), true, || false));
}

#[cfg(unix)]
#[test]
fn group_class_applies_to_group_members_only() {
    assert!(decide(&st(0o040), false, || true));
    assert!(!decide(&st(0o040), false, || false));
    assert!(decide(&st(0o004), false, || false));
}

#[test]
fn regular_file_is_told_from_other_types() {
    assert!(is_regular(&st(0)));
    let fifo = Stat {
        mode: 0o010_644,
        ..st(0)
    };
    assert!(!is_regular(&fifo));
}
