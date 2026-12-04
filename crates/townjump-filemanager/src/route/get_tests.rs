use super::disposition_value;

/// A Latin Extended-A character (U+0130..U+014F) in the name is truncated to its low byte, as Node does with non-Latin-1 characters.
#[test]
fn latin1_truncation_of_latin_ext_name() {
    assert_eq!(
        disposition_value("ŀŃŁŁĺĸĹ ńİĹĻ.txt", 3).as_deref(),
        Some("attachment; filename=\"@CAA:89 D09;.txt\"")
    );
    assert_eq!(
        disposition_value("ńİĹĻ.txt", 19).as_deref(),
        Some("attachment; filename=\"D09;.txt\"")
    );
}

#[test]
fn ascii_name_unchanged() {
    assert_eq!(
        disposition_value("q\"uote.txt", 2).as_deref(),
        Some("attachment; filename=\"q\"uote.txt\"")
    );
}

/// Empty file (`_contentLength` = 0): no truncation, the non-Latin-1 letter U+0444 fails the regexp.
#[test]
fn empty_file_keeps_cyrillic_and_fails() {
    assert_eq!(disposition_value("φ.txt", 0), None);
    // A Latin-1 character at len = 0 passes (written as byte 0xE9).
    assert_eq!(
        disposition_value("é", 0).as_deref(),
        Some("attachment; filename=\"é\"")
    );
}

/// Truncated bytes that do not form utf8 give U+FFFD -> not allowed (`é` at len > 0).
#[test]
fn truncated_invalid_utf8_fails() {
    assert_eq!(disposition_value("é", 5), None);
}

/// A control character in the name is not allowed at any `len`.
#[test]
fn control_char_fails() {
    assert_eq!(disposition_value("a\nb", 5), None);
}

#[cfg(unix)]
mod safe {
    use super::super::{Config, Outcome, serve_file};
    use crate::http::response::Body;
    use townjump_jsval::JsValue;

    /// `--safe-mode`: `serve_file` itself refuses a link that leaves the root (the early check of `handle_get` is not run).
    #[tokio::test]
    async fn serve_file_refuses_a_link_out_of_the_root_in_safe_mode() {
        let base = std::env::temp_dir().join(format!("hs-serve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (root, out) = (base.join("root"), base.join("out"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("s.txt"), "S").unwrap();
        std::os::unix::fs::symlink(out.join("s.txt"), root.join("peek")).unwrap();
        let canon = std::fs::canonicalize(&root).unwrap();
        let cfg = Config {
            root: root.to_string_lossy().into_owned(),
            admin: false,
            username: JsValue::String("admin".into()),
            password: JsValue::String("admin".into()),
            host: JsValue::String("127.0.0.1".into()),
            port: JsValue::Number(0.0),
            on_fatal: None,
            safe_root: Some(canon),
            win_rules: false,
            limits: crate::limits::Limits::plain(),
            auth_gate: tokio::sync::Mutex::new(()),
            auth_inside: std::sync::atomic::AtomicUsize::new(0),
        };
        let got = serve_file(&root.join("peek").to_string_lossy(), None, &cfg).await;
        let _ = std::fs::remove_dir_all(&base);
        let Outcome::Reply(r) = got else {
            panic!("not Reply")
        };
        assert_eq!(r.status, 403);
        assert!(matches!(&r.body, Body::Bytes(b) if b == b"Forbidden"));
    }
}
