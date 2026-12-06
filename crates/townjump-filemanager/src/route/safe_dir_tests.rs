use super::*;
use std::os::unix::fs::symlink;

struct Tmp(PathBuf);

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

static N: AtomicUsize = AtomicUsize::new(0);

/// `root` (canonical) and a sibling `out` that holds `secret`.
fn setup() -> (Tmp, PathBuf, PathBuf) {
    let n = N.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("fm-sdir-{}-{n}", std::process::id()));
    let (root, out) = (base.join("root"), base.join("out"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("secret"), "0123456789").unwrap();
    let root = std::fs::canonicalize(&root).unwrap();
    (Tmp(base), root, out)
}

fn guard(root: &Path, entries: usize) -> Guard {
    Guard {
        root: root.to_owned(),
        budget: Budget::new(entries),
    }
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[tokio::test]
async fn read_refuses_a_dir_swapped_for_a_link_out() {
    let (_g, root, out) = setup();
    symlink(&out, root.join("l")).unwrap();
    let r = read(&guard(&root, 100), &s(&root.join("l"))).await;
    assert!(r.is_err());
}

#[tokio::test]
async fn read_follows_a_link_inside_the_root() {
    let (_g, root, _out) = setup();
    std::fs::create_dir(root.join("real")).unwrap();
    std::fs::write(root.join("real/f"), "x").unwrap();
    symlink(root.join("real"), root.join("l")).unwrap();
    let (e, over) = read(&guard(&root, 100), &s(&root.join("l"))).await.unwrap();
    assert!(!over);
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].name, "f");
}

#[tokio::test]
async fn read_reports_types_without_following_links() {
    let (_g, root, out) = setup();
    std::fs::create_dir(root.join("d")).unwrap();
    symlink(&out, root.join("l")).unwrap();
    let (mut e, _) = read(&guard(&root, 100), &s(&root)).await.unwrap();
    e.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(e.len(), 2);
    assert!(e[0].is_dir && !e[0].is_link);
    assert!(e[1].is_link && !e[1].is_dir);
}

#[tokio::test]
async fn read_stops_at_budget() {
    let (_g, root, _out) = setup();
    for i in 0..5 {
        std::fs::write(root.join(format!("f{i}")), "x").unwrap();
    }
    let g = guard(&root, 3);
    let (e, over) = read(&g, &s(&root)).await.unwrap();
    assert_eq!((e.len(), over), (3, true));
    let (e, over) = read(&g, &s(&root)).await.unwrap();
    assert_eq!((e.len(), over), (0, true));
}

#[tokio::test]
async fn read_with_exact_budget_is_not_over() {
    let (_g, root, _out) = setup();
    for i in 0..3 {
        std::fs::write(root.join(format!("f{i}")), "x").unwrap();
    }
    let (e, over) = read(&guard(&root, 3), &s(&root)).await.unwrap();
    assert_eq!((e.len(), over), (3, false));
}

#[tokio::test]
async fn size_sums_files_and_confined_links() {
    let (_g, root, out) = setup();
    std::fs::write(root.join("a"), "abc").unwrap();
    std::fs::create_dir(root.join("d")).unwrap();
    std::fs::write(root.join("in"), "12345").unwrap();
    symlink(root.join("in"), root.join("lin")).unwrap();
    symlink(out.join("secret"), root.join("lout")).unwrap();
    assert_eq!(size(&guard(&root, 100), &s(&root)).await, 3 + 5 + 5);
}

#[tokio::test]
async fn size_refuses_a_dir_swapped_for_a_link_out() {
    let (_g, root, out) = setup();
    symlink(&out, root.join("l")).unwrap();
    assert_eq!(size(&guard(&root, 100), &s(&root.join("l"))).await, 0);
}

#[tokio::test]
async fn size_stops_at_budget() {
    let (_g, root, _out) = setup();
    for i in 0..4 {
        std::fs::write(root.join(format!("f{i}")), "xy").unwrap();
    }
    assert_eq!(size(&guard(&root, 2), &s(&root)).await, 4);
}

#[tokio::test]
async fn dir_open_refuses_a_link_out() {
    let (_g, root, out) = setup();
    symlink(&out, root.join("l")).unwrap();
    assert!(!dir_ok(&root, &s(&root.join("l"))).await);
    assert!(dir_ok(&root, &s(&root)).await);
    assert!(!dir_ok(&root, &s(&root.join("missing"))).await);
}

#[test]
fn open_dir_in_tells_outside_from_error() {
    let (_g, root, out) = setup();
    symlink(&out, root.join("l")).unwrap();
    assert!(matches!(open_dir_in(&root, &root.join("l")), Ok(None)));
    assert!(matches!(open_dir_in(&root, &root), Ok(Some(_))));
    assert!(open_dir_in(&root, &root.join("missing")).is_err());
}
