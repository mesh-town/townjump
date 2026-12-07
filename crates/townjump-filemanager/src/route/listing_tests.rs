use super::*;
use crate::http::response::Body;
use townjump_jsval::JsValue;

fn cfg(root: &str, admin: bool) -> Config {
    Config {
        root: root.to_owned(),
        admin,
        username: JsValue::String("admin".into()),
        password: JsValue::String("admin".into()),
        host: JsValue::String("127.0.0.1".into()),
        port: JsValue::Number(0.0),
        on_fatal: None,
        safe_root: None,
        win_rules: false,
        limits: crate::limits::Limits::plain(),
        auth_gate: tokio::sync::Mutex::new(()),
        auth_inside: std::sync::atomic::AtomicUsize::new(0),
    }
}

static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Unique fixture directory; removed on drop.
struct Fixture(std::path::PathBuf);

impl Fixture {
    fn root(&self) -> String {
        self.0.join("root").to_string_lossy().into_owned()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture() -> Fixture {
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!("fm-list-{}-{n}", std::process::id()));
    let root = p.join("root");
    std::fs::create_dir_all(root.join("a")).unwrap();
    std::fs::write(root.join("a/x.bin"), [0u8; 10]).unwrap();
    std::fs::write(root.join("b.txt"), "abc").unwrap();
    Fixture(p)
}

async fn html(admin: bool) -> String {
    let fx = fixture();
    html_of(&fx.root(), admin).await
}

async fn html_of(root: &str, admin: bool) -> String {
    let Outcome::Reply(r) = render_listing(&cfg(root, admin), root, "/").await else {
        panic!("not Reply")
    };
    let Body::Bytes(b) = r.body else {
        panic!("not Bytes")
    };
    String::from_utf8(b).unwrap()
}

#[tokio::test]
async fn folders_first_with_sizes() {
    let h = html(false).await;
    let a = h.find("<a href=\"/a\">a</a>").unwrap();
    let b = h.find("<a href=\"/b.txt\">b.txt</a>").unwrap();
    assert!(a < b);
    assert!(h.contains("10 Bytes") && h.contains("3 Bytes"));
}

#[tokio::test]
async fn form_only_for_admin() {
    assert!(!html(false).await.contains("item_type"));
    assert!(html(true).await.contains("item_type"));
}

#[tokio::test]
async fn dir_size_counts_direct_files_only() {
    let fx = fixture();
    assert_eq!(dir_size(&fx.root(), None).await, 3);
    assert_eq!(dir_size("/nonexistent-fm-dir", None).await, 0);
}

/// JS: `fs.access(R_OK)` does not block on a FIFO, the entry lands in the list (index.js:243).
#[cfg(unix)]
#[tokio::test]
async fn listing_with_fifo_does_not_hang() {
    let fx = fixture();
    let root = fx.root();
    let fifo = std::path::Path::new(&root).join("pipe");
    let ok = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(ok, "mkfifo did not create a FIFO");
    let h = tokio::time::timeout(std::time::Duration::from_secs(2), html_of(&root, false))
        .await
        .expect("listing with a FIFO hung");
    assert!(h.contains("<a href=\"/pipe\">pipe</a>"));
}

#[tokio::test]
async fn win_unsafe_names_left_out_of_safe_listing() {
    let fx = fixture();
    let root = std::path::PathBuf::from(fx.root());
    // Create what the OS accepts; keep only names `read_dir` returns exactly as given
    // (Windows strips the trailing dot of `secret.txt.` and may refuse `CON`).
    for f in ["ok.txt", "nul.txt", "secret.txt."] {
        let _ = std::fs::write(root.join(f), "x");
    }
    let _ = std::fs::create_dir(root.join("CON"));
    let present: Vec<String> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    let names: Vec<&str> = ["ok.txt", "nul.txt", "secret.txt.", "CON"]
        .into_iter()
        .filter(|n| present.iter().any(|p| p == n))
        .collect();
    assert!(names.contains(&"ok.txt"), "ok.txt missing: {present:?}");
    assert!(names.len() >= 2, "no unsafe name was created: {present:?}");
    for rules in [true, false] {
        let mut c = cfg(&fx.root(), false);
        c.safe_root = Some(std::fs::canonicalize(&root).unwrap());
        c.win_rules = rules;
        let Outcome::Reply(r) = render_listing(&c, &fx.root(), "/").await else {
            panic!("not Reply")
        };
        let Body::Bytes(b) = r.body else {
            panic!("not Bytes")
        };
        let h = String::from_utf8(b).unwrap();
        for n in &names {
            let shown = h.contains(&format!(">{n}<"));
            assert_eq!(shown, !rules || *n == "ok.txt", "rules={rules} name={n}");
        }
    }
}

fn safe_cfg(root: &str, admin: bool, entries: usize) -> Config {
    let mut c = cfg(root, admin);
    c.safe_root = Some(std::fs::canonicalize(root).unwrap());
    c.limits.listing_entries = entries;
    c
}

async fn html_cfg(c: &Config) -> (u16, String) {
    let Outcome::Reply(r) = render_listing(c, &c.root, "/").await else {
        panic!("not Reply")
    };
    let Body::Bytes(b) = r.body else {
        panic!("not Bytes")
    };
    (r.status, String::from_utf8(b).unwrap())
}

const NOTICE: &str = "Showing the first";

#[tokio::test]
async fn safe_listing_over_budget_shows_first_entries_and_a_notice() {
    let fx = fixture();
    let root = std::path::PathBuf::from(fx.root());
    std::fs::remove_dir_all(root.join("a")).unwrap();
    for f in ["a", "b", "c", "d", "e"] {
        std::fs::write(root.join(f), "1").unwrap();
    }
    let (status, h) = html_cfg(&safe_cfg(&fx.root(), false, 3)).await;
    assert_eq!(status, 200);
    assert_eq!(h.matches("<td class=\"file--name\">").count(), 3, "{h}");
    assert_eq!(h.matches(NOTICE).count(), 1);
    assert!(h.contains("Showing the first 3 entries. The folder has more entries."));
    assert!(h.find(NOTICE).unwrap() < h.find("<table>").unwrap());
}

#[tokio::test]
async fn listing_without_safe_mode_has_no_notice() {
    let fx = fixture();
    let h = html_of(&fx.root(), false).await;
    assert!(!h.contains(NOTICE));
    // Safe mode with a budget that fits: no notice either.
    let (status, h) = html_cfg(&safe_cfg(&fx.root(), false, 1000)).await;
    assert_eq!(status, 200);
    assert!(!h.contains(NOTICE));
}

#[cfg(unix)]
fn set_mode(p: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
fn fake_stat(mode: u32, len: u64) -> Stat {
    Stat {
        len,
        mode,
        uid: rustix::process::geteuid().as_raw(),
        gid: rustix::process::getegid().as_raw(),
    }
}

#[cfg(unix)]
fn plain_entry(name: &str, stat: Stat) -> Entry {
    Entry {
        name: name.into(),
        is_dir: false,
        is_link: false,
        stat: Some(stat),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn safe_entry_row_takes_size_and_read_bit_from_statat() {
    let fx = fixture();
    let root = fx.root();
    std::fs::write(std::path::Path::new(&root).join("f"), "1").unwrap();
    let big = 3 * 1024 * 1024;
    let e = plain_entry("f", fake_stat(0o100_600, big));
    let row = entry_row(&root, "/", &e, None).await.expect("row");
    assert!(row.contains(&format_bytes(big as f64)), "{row}");
    if !rustix::process::geteuid().is_root() {
        let e = plain_entry("f", fake_stat(0o100_000, 1));
        assert!(entry_row(&root, "/", &e, None).await.is_none());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn safe_fifo_keeps_the_permission_bit_rule() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let fx = fixture();
    let root = std::path::PathBuf::from(fx.root());
    let fifo = root.join("pipe");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    if !made.is_ok_and(|st| st.success()) {
        eprintln!("skipped: mkfifo unavailable");
        return;
    }
    set_mode(&fifo, 0o044);
    let (status, h) = html_cfg(&safe_cfg(&fx.root(), false, 100)).await;
    assert_eq!(status, 200);
    // The permission-bit rule (`mode & 0o444`) shows it; the owner class (no bits) would hide it.
    assert!(h.contains(">pipe<"), "{h}");
}

#[cfg(unix)]
#[tokio::test]
async fn safe_listing_read_error_is_500() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let fx = fixture();
    let root = std::path::PathBuf::from(fx.root());
    let c = safe_cfg(&fx.root(), false, 100);
    set_mode(&root, 0o000);
    let (status, _) = html_cfg(&c).await;
    set_mode(&root, 0o755);
    assert_eq!(status, 500);
}

#[cfg(unix)]
#[tokio::test]
async fn safe_entry_size_and_readable_come_from_statat() {
    let fx = fixture();
    let root = std::path::PathBuf::from(fx.root());
    std::fs::write(root.join("big.bin"), vec![0u8; 2048]).unwrap();
    std::fs::write(root.join("locked.txt"), "secret").unwrap();
    set_mode(&root.join("locked.txt"), 0o000);
    let (status, h) = html_cfg(&safe_cfg(&fx.root(), false, 100)).await;
    assert_eq!(status, 200);
    assert!(h.contains(">big.bin<") && h.contains("2 KB"), "{h}");
    let root_user = rustix::process::geteuid().is_root();
    assert_eq!(h.contains(">locked.txt<"), root_user, "{h}");
}

#[tokio::test]
async fn safe_option_tree_stops_at_budget() {
    let fx = fixture();
    let root = std::path::PathBuf::from(fx.root());
    for d in ["a/b", "c", "c/d"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    let all = html_cfg(&safe_cfg(&fx.root(), true, 1000)).await.1;
    // Root listing: a, c, b.txt = 3 entries; the rest of the budget is for sizes and the tree.
    let (status, part) = html_cfg(&safe_cfg(&fx.root(), true, 8)).await;
    assert_eq!(status, 200);
    let count = |h: &str| h.matches("<option value=\"/").count();
    assert_eq!(count(&all), 4);
    assert!(count(&part) < count(&all), "{part}");
}

fn options(h: &str) -> String {
    let from = h.find("<option value=\"/").unwrap();
    let to = h.rfind("</option>").unwrap() + "</option>".len();
    h[from..to].to_owned()
}

#[tokio::test]
async fn option_values_with_normal_root_unchanged() {
    let fx = fixture();
    std::fs::create_dir(std::path::Path::new(&fx.root()).join("a/b")).unwrap();
    let h = html_of(&fx.root(), true).await;
    assert_eq!(
        options(&h),
        "<option value=\"/a\">a</option><option value=\"/a/b\">&nbsp;&nbsp;&nbsp;&nbsp;b</option>"
    );
}

#[tokio::test]
async fn option_values_with_abnormal_roots_are_relative() {
    let fx = fixture();
    let tmp = fx.0.to_string_lossy().into_owned();
    let real = std::path::Path::new(&tmp).join("root");
    std::fs::create_dir(real.join("a/b")).unwrap();
    std::fs::create_dir(real.join("a.b")).unwrap();
    std::fs::create_dir(std::path::Path::new(&tmp).join("x")).unwrap();
    for root in [
        format!("{tmp}/./root"),
        format!("{tmp}/x/../root"),
        format!("{tmp}//root"),
        format!("{tmp}/root/"),
    ] {
        let h = html_of(&root, true).await;
        assert!(h.contains("<option value=\"/a\">a</option>"), "{root}");
        assert!(h.contains("<option value=\"/a/b\">"), "{root}");
        assert!(h.contains("<option value=\"/a.b\">a.b</option>"), "{root}");
        assert!(!h.contains(&format!("value=\"{tmp}")), "{root}");
    }
}
