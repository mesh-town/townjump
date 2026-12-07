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

#[cfg(unix)]
#[test]
fn superuser_reads_mode_000() {
    assert!(can_read_as(&st(0), 0, 5, &[]));
    assert!(!can_read_as(&st(0), 7, 5, &[]));
}

#[cfg(unix)]
#[test]
fn effective_group_grants_group_bit() {
    // owner uid is 1; the caller is 7 with effective group 2 (the gid of the entry)
    assert!(can_read_as(&st(0o040), 7, 2, &[]));
}

#[cfg(unix)]
#[test]
fn supplementary_group_grants_group_bit() {
    assert!(can_read_as(&st(0o040), 7, 5, &[9, 2]));
    assert!(!can_read_as(&st(0o040), 7, 5, &[9]));
}

#[cfg(unix)]
#[test]
fn non_member_gets_other_bit() {
    assert!(!can_read_as(&st(0o040), 7, 5, &[]));
    assert!(can_read_as(&st(0o004), 7, 5, &[]));
}
