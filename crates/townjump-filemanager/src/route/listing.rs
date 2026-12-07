// JS: livefiles/index.js:listDirectory (:191-305), calculateDirectorySize (:158-190), getDirectoryOptions (:749-784).
use super::safe_dir::{self, Budget, Entry, Guard, Stat};
use super::{Outcome, plain, safe, safe_perm};
use crate::codec::{
    jspath,
    text::{escape_html, format_bytes},
};
use crate::http::response::{Body, Response};
use crate::opts::Config;
use crate::page;
use std::future::Future;
use std::pin::Pin;

pub(crate) async fn render_listing(cfg: &Config, full: &str, url: &str) -> Outcome {
    let guard = cfg.safe_root.as_ref().map(|root| Guard {
        root: root.clone(),
        budget: Budget::new(cfg.limits.listing_entries),
    });
    // A read error is a 500; a directory that does not fit the budget shows the entries read so far and a notice.
    let Ok((entries, cut)) = read_entries(full, guard.as_ref()).await else {
        return plain(500, "Internal Server Error");
    };
    let (rows, shown) = build_rows(cfg, full, url, &entries, guard.as_ref()).await;
    let form = if cfg.admin {
        page::form(&safe::html(cfg.safe(), url), &dir_options(cfg, guard).await)
    } else {
        String::new()
    };
    let notice = if cut {
        page::cut_notice(shown)
    } else {
        String::new()
    };
    let html = page::page(&escape_html(url), &rows, &form, &notice);
    let headers = vec![("Content-Type".to_owned(), "text/html".to_owned())];
    Outcome::Reply(Response {
        status: 200,
        reason: None,
        headers,
        body: Body::Bytes(html.into_bytes()),
    })
}

/// The table rows and how many were shown (entries left out by the Windows rule, the link filter or the
/// readable check do not count).
async fn build_rows(
    cfg: &Config,
    full: &str,
    url: &str,
    entries: &[Entry],
    guard: Option<&Guard>,
) -> (String, usize) {
    let mut rows = String::new();
    let mut shown = 0usize;
    let safe_root = cfg.safe_root.as_deref();
    for e in entries {
        let path = jspath::join(&[full, &e.name]);
        if safe::win_name_denied(cfg, &path) {
            continue;
        }
        if let Some(root) = safe_root
            && e.is_link
            && !safe::confined(root, &path).await
        {
            continue;
        }
        if let Some(row) = entry_row(full, url, e, guard).await {
            rows.push_str(&row);
            shown += 1;
        }
    }
    (rows, shown)
}

/// Entries sorted by name bytes, directories first; type without following links. The flag: the budget ran out.
async fn read_entries(dir: &str, guard: Option<&Guard>) -> std::io::Result<(Vec<Entry>, bool)> {
    let (mut all, out_of_budget) = match guard {
        Some(g) => safe_dir::read(g, dir).await?,
        None => (read_plain(dir).await?, false),
    };
    all.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    let (mut dirs, files): (Vec<Entry>, Vec<Entry>) = all.into_iter().partition(|e| e.is_dir);
    dirs.extend(files);
    Ok((dirs, out_of_budget))
}

async fn read_plain(dir: &str) -> std::io::Result<Vec<Entry>> {
    let mut rd = tokio::fs::read_dir(dir).await?;
    let mut all = Vec::new();
    while let Some(e) = rd.next_entry().await? {
        let Ok(t) = e.file_type().await else {
            continue;
        };
        let name = e.file_name().to_string_lossy().into_owned();
        all.push(Entry {
            name,
            is_dir: t.is_dir(),
            is_link: t.is_symlink(),
            stat: None,
        });
    }
    Ok(all)
}

async fn entry_row(full: &str, url: &str, e: &Entry, guard: Option<&Guard>) -> Option<String> {
    let path = jspath::join(&[full, &e.name]);
    // Under `--safe-mode` on unix a plain file is judged by the data `statat` gave at the read, not by its path.
    let fd_stat = e
        .stat
        .filter(|st| !e.is_dir && !e.is_link && safe_perm::is_regular(st));
    if !readable(&path, e.is_dir, guard, fd_stat.as_ref()).await {
        return None;
    }
    let href = jspath::join(&[url, &e.name]);
    let href = safe::html(guard.is_some(), &href);
    let size = if e.is_dir {
        dir_size(&path, guard).await
    } else if let Some(st) = fd_stat {
        st.len
    } else {
        tokio::fs::metadata(&path).await.ok()?.len()
    };
    let (icon, button) = if e.is_dir {
        (
            page::FOLDER_ICON,
            format!("<a class=\"open--btn\" href=\"{href}\">Enter</a>"),
        )
    } else {
        (
            page::FILE_ICON,
            format!("<a href=\"{href}\" download>Download</a>"),
        )
    };
    let size = format_bytes(size as f64);
    Some(page::row(
        icon,
        &href,
        &escape_html(&e.name),
        &button,
        &size,
    ))
}

/// A directory is readable if it lists, a regular file if `access(R_OK)` allows it. FIFO, socket and device
/// are not opened (open on a FIFO blocks until a writer appears): permission bits decide.
async fn readable(path: &str, is_dir: bool, guard: Option<&Guard>, st: Option<&Stat>) -> bool {
    if let Some(st) = st {
        return safe_perm::can_read(st);
    }
    if is_dir {
        return match guard {
            Some(g) => safe_dir::dir_ok(&g.root, path).await,
            None => tokio::fs::read_dir(path).await.is_ok(),
        };
    }
    let Ok(meta) = tokio::fs::metadata(path).await else {
        return false;
    };
    if meta.is_file() {
        return file_readable(path).await;
    }
    other_readable(&meta)
}

/// A regular file: `access(R_OK)` on unix (no `open`, so no descriptor and no wait); Windows opens it.
#[cfg(unix)]
async fn file_readable(path: &str) -> bool {
    let path = path.to_owned();
    let check = move || rustix::fs::access(path.as_str(), rustix::fs::Access::READ_OK).is_ok();
    tokio::task::spawn_blocking(check).await.unwrap_or(false)
}

#[cfg(not(unix))]
async fn file_readable(path: &str) -> bool {
    tokio::fs::File::open(path).await.is_ok()
}

#[cfg(unix)]
fn other_readable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o444 != 0
}

#[cfg(not(unix))]
fn other_readable(_meta: &std::fs::Metadata) -> bool {
    true
}

/// Sum of sizes of direct non-directory children; any directory read error gives 0.
pub(crate) async fn dir_size(path: &str, guard: Option<&Guard>) -> u64 {
    if let Some(g) = guard {
        return safe_dir::size(g, path).await;
    }
    let Ok(mut rd) = tokio::fs::read_dir(path).await else {
        return 0;
    };
    let mut total = 0;
    loop {
        let Ok(Some(e)) = rd.next_entry().await else {
            break;
        };
        match e.file_type().await {
            Ok(t) if !t.is_dir() => {}
            _ => continue,
        }
        if let Ok(m) = tokio::fs::metadata(e.path()).await {
            total += m.len();
        }
    }
    total
}

pub(crate) async fn dir_options(cfg: &Config, guard: Option<Guard>) -> String {
    traverse(cfg.root.clone(), String::new(), 0, guard).await
}

type Boxed = Pin<Box<dyn Future<Output = String> + Send>>;

/// Walk of subdirectories, depth < 5; inaccessible directories are skipped. `rel` is the path of `dir` below the
/// walk root (empty for the root); an option value is the path of the folder below the root.
fn traverse(dir: String, rel: String, depth: usize, guard: Option<Guard>) -> Boxed {
    Box::pin(async move {
        let Ok((entries, _)) = read_entries(&dir, guard.as_ref()).await else {
            return String::new();
        };
        let safe = guard.is_some();
        let mut out = String::new();
        for e in entries.iter().filter(|e| e.is_dir) {
            let item = jspath::join(&[&dir, &e.name]);
            let shown = format!("{rel}/{}", e.name);
            let indent = "&nbsp;".repeat(depth * 4);
            out.push_str(&format!(
                "<option value=\"{}\">{indent}{}</option>",
                safe::html(safe, &shown),
                safe::html(safe, &e.name)
            ));
            if depth < 5 {
                out.push_str(&traverse(item, shown, depth + 1, guard.clone()).await);
            }
        }
        out
    })
}

#[cfg(test)]
#[path = "listing_tests.rs"]
mod tests;
