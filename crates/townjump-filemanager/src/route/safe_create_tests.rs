use super::*;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Tmp(PathBuf);

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

static N: AtomicUsize = AtomicUsize::new(0);

/// Canonical `root` and a sibling `out`.
fn setup() -> (Tmp, PathBuf, PathBuf) {
    let n = N.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("fm-create-{}-{n}", std::process::id()));
    let (root, out) = (base.join("root"), base.join("out"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    let root = std::fs::canonicalize(&root).unwrap();
    (Tmp(base), root, out)
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[tokio::test]
async fn file_inside_is_created_empty() {
    let (_g, root, _out) = setup();
    let f = root.join("fresh.txt");
    assert!(create_in(&root, &s(&f), false).await.unwrap().is_ok());
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "");
}

#[tokio::test]
async fn existing_file_is_already_exists() {
    let (_g, root, _out) = setup();
    let f = root.join("f.txt");
    std::fs::write(&f, "x").unwrap();
    let e = create_in(&root, &s(&f), false).await.unwrap().unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "x");
}

#[tokio::test]
async fn dangling_link_is_already_exists() {
    let (_g, root, out) = setup();
    symlink(out.join("new.txt"), root.join("dang")).unwrap();
    let r = create_in(&root, &s(&root.join("dang")), false).await;
    assert_eq!(r.unwrap().unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert!(!out.join("new.txt").exists());
    assert!(root.join("dang").symlink_metadata().unwrap().is_symlink());
}

#[tokio::test]
async fn file_under_a_parent_link_out_is_refused() {
    let (_g, root, out) = setup();
    symlink(&out, root.join("l")).unwrap();
    let r = create_in(&root, &s(&root.join("l/f.txt")), false).await;
    assert!(r.is_none());
    assert!(!out.join("f.txt").exists());
}

#[tokio::test]
async fn folder_under_an_ancestor_link_out_is_refused() {
    let (_g, root, out) = setup();
    symlink(&out, root.join("l")).unwrap();
    let r = create_in(&root, &s(&root.join("l/a/b")), true).await;
    assert!(r.is_none());
    assert!(!out.join("a").exists());
}

#[tokio::test]
async fn folder_creates_missing_levels() {
    let (_g, root, _out) = setup();
    let r = create_in(&root, &s(&root.join("a/b/c")), true).await;
    assert!(r.unwrap().is_ok());
    assert!(root.join("a/b/c").is_dir());
}

#[tokio::test]
async fn existing_folder_is_ok() {
    let (_g, root, _out) = setup();
    std::fs::create_dir_all(root.join("a/b")).unwrap();
    assert!(
        create_in(&root, &s(&root.join("a/b")), true)
            .await
            .unwrap()
            .is_ok()
    );
    assert!(create_in(&root, &s(&root), true).await.unwrap().is_ok());
}

#[tokio::test]
async fn folder_through_a_link_inside_is_allowed() {
    let (_g, root, _out) = setup();
    std::fs::create_dir(root.join("real")).unwrap();
    symlink(root.join("real"), root.join("l")).unwrap();
    let r = create_in(&root, &s(&root.join("l/n")), true).await;
    assert!(r.unwrap().is_ok());
    assert!(root.join("real/n").is_dir());
}

#[tokio::test]
async fn file_with_missing_parent_fails() {
    let (_g, root, _out) = setup();
    let r = create_in(&root, &s(&root.join("nope/f.txt")), false).await;
    assert_eq!(r.unwrap().unwrap_err().kind(), io::ErrorKind::NotFound);
}

#[tokio::test]
async fn trailing_slash_file_is_invalid_input() {
    let (_g, root, _out) = setup();
    let r = create_in(&root, &format!("{}/x/", s(&root)), false).await;
    assert_eq!(r.unwrap().unwrap_err().kind(), io::ErrorKind::InvalidInput);
}

#[tokio::test]
async fn folder_over_a_file_fails_and_over_a_dangling_link_fails() {
    let (_g, root, out) = setup();
    std::fs::write(root.join("f"), "x").unwrap();
    assert!(
        create_in(&root, &s(&root.join("f")), true)
            .await
            .unwrap()
            .is_err()
    );
    assert!(
        create_in(&root, &s(&root.join("f/sub")), true)
            .await
            .unwrap()
            .is_err()
    );
    symlink(out.join("nowhere"), root.join("dang")).unwrap();
    assert!(
        create_in(&root, &s(&root.join("dang/sub")), true)
            .await
            .unwrap()
            .is_err()
    );
    assert!(!out.join("nowhere").exists());
}

#[test]
fn enter_refuses_a_link() {
    let (_t, root, out) = setup();
    symlink(&out, root.join("l")).unwrap();
    let dir = std::fs::File::open(&root).unwrap();
    assert!(enter(&dir, std::ffi::OsStr::new("l")).is_err());
}

#[test]
fn enter_follows_nothing_but_enters_a_real_dir() {
    let (_t, root, _out) = setup();
    std::fs::create_dir(root.join("d")).unwrap();
    let dir = std::fs::File::open(&root).unwrap();
    assert!(enter(&dir, std::ffi::OsStr::new("d")).is_ok());
}
