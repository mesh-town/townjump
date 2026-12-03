use super::*;

#[test]
fn host_allowed_cases() {
    for h in [
        "127.0.0.1:5409",
        "[::1]:80",
        "[::1]",
        "LOCALHOST",
        "localhost",
        "app.localhost:5409",
        "Host.Local:8989",
        "nas",
        "NAS:80",
    ] {
        assert!(host_allowed(h), "{h}");
    }
    for h in [
        "evil.example",
        "evil.example:5409",
        "127.0.0.1.nip.io",
        "localhost.evil.example",
        "host.local.",
        "localhost:abc",
        "localhost:",
        "::1",
        "",
        "[::1",
    ] {
        assert!(!host_allowed(h), "{h}");
    }
}

#[test]
fn same_origin_cases() {
    assert!(same_origin("http://localhost:5409", Some("localhost:5409")));
    assert!(same_origin("http://LOCALHOST:5409", Some("localhost:5409")));
    assert!(!same_origin("http://evil.example", Some("localhost")));
    assert!(!same_origin("null", Some("localhost")));
    assert!(!same_origin("http://localhost", None));
}

#[test]
fn disposition_cases() {
    assert_eq!(
        disposition("a\"; filename*=UTF-8''evil.html"),
        "attachment; filename=\"a__ filename*=UTF-8''evil.html\"; filename*=UTF-8''a%22%3B%20filename%2A%3DUTF-8%27%27evil.html"
    );
    assert_eq!(
        disposition("φαηλ.txt"),
        "attachment; filename=\"____.txt\"; filename*=UTF-8''%CF%86%CE%B1%CE%B7%CE%BB.txt"
    );
    let d = disposition("a\\b");
    assert!(
        d.contains("filename=\"a_b\"") && d.ends_with("a%5Cb"),
        "{d}"
    );
}

#[test]
fn location_cases() {
    assert_eq!(location("/παπκα/"), "/%CF%80%CE%B1%CF%80%CE%BA%CE%B1/");
    assert_eq!(location("/a b/"), "/a%20b/");
    assert_eq!(location("/100%/"), "/100%25/");
    assert_eq!(location("/a?b=1#c"), "/a%3Fb=1%23c");
    assert_eq!(location("/a#b/"), "/a%23b/");
}

#[test]
fn html_cases() {
    assert_eq!(html(false, "\"><"), "\"><");
    assert_eq!(html(true, "\"><"), "&quot;&gt;&lt;");
}

#[cfg(any(unix, windows))]
mod common {
    use std::path::PathBuf;

    pub struct Dirs(PathBuf);
    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub fn setup(tag: &str) -> (Dirs, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("hs-safe-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        let out = base.join("out");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(root.join("f.txt"), "x").unwrap();
        std::fs::write(out.join("s.txt"), "S").unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        (Dirs(base), root, out)
    }

    pub fn s(p: &std::path::Path) -> String {
        p.to_string_lossy().into_owned()
    }
}

/// Tests without links: they run on unix and on Windows.
#[cfg(any(unix, windows))]
mod open {
    use super::super::*;
    use super::common::{s, setup};

    #[tokio::test]
    async fn open_confined_opens_a_file_inside_the_root() {
        use tokio::io::AsyncReadExt;
        let (_g, root, _out) = setup("open-in");
        let mut file = open_confined(&root, &s(&root.join("f.txt"))).await.unwrap();
        let mut text = String::new();
        file.read_to_string(&mut text).await.unwrap();
        assert_eq!(text, "x");
    }

    #[tokio::test]
    async fn verify_accepts_the_unchanged_path() {
        let (_g, root, _out) = setup("verify-ok");
        let path = s(&root.join("f.txt"));
        let file = tokio::fs::File::open(&path).await.unwrap();
        assert!(verify(&root, &path, &file).await);
    }

    #[tokio::test]
    async fn verify_refuses_another_file_swapped_in_inside_the_root() {
        let (_g, root, _out) = setup("verify-file");
        std::fs::write(root.join("other.txt"), "y").unwrap();
        let path = s(&root.join("f.txt"));
        let file = tokio::fs::File::open(&path).await.unwrap();
        std::fs::rename(root.join("other.txt"), &path).unwrap();
        assert!(!verify(&root, &path, &file).await);
    }

    #[tokio::test]
    async fn verify_refuses_a_file_moved_out_after_open() {
        let (_g, root, out) = setup("verify-out");
        let path = s(&root.join("f.txt"));
        let file = tokio::fs::File::open(&path).await.unwrap();
        std::fs::rename(&path, out.join("moved.txt")).unwrap();
        assert!(!verify(&root, &path, &file).await);
    }

    #[tokio::test]
    async fn fd_path_accepts_a_file_in_the_root() {
        let (_g, root, _out) = setup("fd-in");
        let file = tokio::fs::File::open(root.join("f.txt")).await.unwrap();
        assert!(fd_path_inside(&root, &file).is_some());
    }
}

#[cfg(unix)]
mod fs {
    use super::super::*;
    use super::common::{s, setup};
    use std::os::unix::fs::symlink;

    #[tokio::test]
    async fn confined_cases() {
        let (_g, root, out) = setup("confined");
        symlink(root.join("sub"), root.join("in")).unwrap();
        symlink(out.join("s.txt"), root.join("peek")).unwrap();
        symlink(&out, root.join("outdir")).unwrap();
        symlink(out.join("none"), root.join("dang")).unwrap();
        assert!(confined(&root, &s(&root.join("f.txt"))).await);
        assert!(confined(&root, &s(&root.join("new/deeper"))).await);
        assert!(confined(&root, &s(&root.join("in"))).await);
        assert!(!confined(&root, &s(&root.join("peek"))).await);
        assert!(!confined(&root, &s(&root.join("outdir/more/deeper"))).await);
        assert!(confined(&root, &s(&root.join("dang"))).await);
        assert!(confined(&root, &s(&root.join("nope"))).await);
    }

    #[tokio::test]
    async fn confined_refuses_on_non_not_found_errors() {
        use std::os::unix::fs::PermissionsExt;
        let (_g, root, _out) = setup("denied");
        let locked = root.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        let mode = |m| std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(m));
        mode(0).unwrap();
        let skip = std::fs::read_dir(&locked).is_ok(); // root bypasses permissions
        let got = confined(&root, &s(&locked.join("x/y"))).await;
        mode(0o755).unwrap();
        assert!(skip || !got);
    }

    #[tokio::test]
    async fn confined_root_symlink_path() {
        let (_g, root, _out) = setup("rootlink");
        let link = root.parent().unwrap().join("rl");
        symlink(&root, &link).unwrap();
        assert!(confined(&root, &s(&link.join("f.txt"))).await);
        assert!(!confined(&root, &s(&link.join("../out/s.txt"))).await);
    }

    #[tokio::test]
    async fn create_new_cases() {
        let (_g, root, out) = setup("create");
        let fresh = s(&root.join("fresh.txt"));
        create_new(&fresh).await.unwrap();
        assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "");
        let old = s(&root.join("f.txt"));
        let e = create_new(&old).await.unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "x");
        symlink(out.join("new.txt"), root.join("dang")).unwrap();
        let e = create_new(&s(&root.join("dang"))).await.unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(!out.join("new.txt").exists());
    }

    #[tokio::test]
    async fn open_confined_refuses_a_link_out_of_the_root() {
        let (_g, root, out) = setup("open-out");
        symlink(out.join("s.txt"), root.join("peek")).unwrap();
        assert!(open_confined(&root, &s(&root.join("peek"))).await.is_none());
    }

    #[tokio::test]
    async fn verify_refuses_a_link_swapped_in_after_open() {
        let (_g, root, out) = setup("verify-link");
        let path = s(&root.join("f.txt"));
        let file = tokio::fs::File::open(&path).await.unwrap();
        std::fs::rename(&path, root.join("moved.txt")).unwrap();
        symlink(out.join("s.txt"), &path).unwrap();
        assert!(!verify(&root, &path, &file).await);
    }

    #[tokio::test]
    async fn fd_path_refuses_a_file_reached_through_a_linked_parent() {
        let (_g, root, out) = setup("fd-link");
        symlink(&out, root.join("dl")).unwrap();
        let file = tokio::fs::File::open(root.join("dl/s.txt")).await.unwrap();
        assert!(fd_path_inside(&root, &file).is_none());
    }

    /// A hard link hides the path: the canonical path is inside the root, but the descriptor lives outside.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn verify_refuses_a_descriptor_opened_through_a_linked_parent() {
        let (_g, root, out) = setup("verify-parent");
        std::fs::hard_link(out.join("s.txt"), root.join("h.txt")).unwrap();
        symlink(&out, root.join("dl")).unwrap();
        let file = tokio::fs::File::open(root.join("dl/s.txt")).await.unwrap();
        assert!(!verify(&root, &s(&root.join("h.txt")), &file).await);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn open_confined_refuses_fifo_without_blocking() {
    let dir = std::env::temp_dir().join(format!("hs-fifo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pipe = dir.join("pipe");
    if !std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .is_ok_and(|s| s.success())
    {
        return;
    }
    let root = std::fs::canonicalize(&dir).unwrap();
    let full = pipe.to_string_lossy().into_owned();
    let got = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        open_confined(&root, &full),
    )
    .await;
    let _ = std::fs::remove_dir_all(&dir);
    assert!(matches!(got, Ok(None)), "FIFO must be refused at once");
}

#[cfg(unix)]
#[tokio::test]
async fn open_confined_refuses_both_names_of_a_hard_link() {
    let dir = std::env::temp_dir().join(format!("hs-hlink-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let root = std::fs::canonicalize(&dir).unwrap();
    let (a, b) = (root.join("a.txt"), root.join("b.txt"));
    std::fs::write(&a, "x").unwrap();
    std::fs::hard_link(&a, &b).unwrap();
    let name = |p: &std::path::Path| p.to_string_lossy().into_owned();
    let both = (
        open_confined(&root, &name(&a)).await.is_none(),
        open_confined(&root, &name(&b)).await.is_none(),
    );
    std::fs::remove_file(&b).unwrap();
    let alone = open_confined(&root, &name(&a)).await.is_some();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(both, (true, true), "a hard-linked name was opened");
    assert!(alone, "the only name of a file was refused");
}
