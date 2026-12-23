//! RE-KO drop tool: a local, read-only web UI for the loot rules of a save.
//!
//! Binds a free port on 127.0.0.1 only, opens the default browser at it and
//! serves one embedded page plus a JSON API and CSV/PDF exports. Usage:
//! `reko-drops [--db PATH] [--port N] [--no-open]`.

mod app;
mod export;
mod pdf;
#[cfg(test)]
mod real_tests;

use reko_drops::data;
use std::path::{Path, PathBuf};

const PAGE: &str = include_str!("index.html");

/// The repository root: the current folder when it holds the workspace
/// manifest (the starter runs from there), else the folder above this crate.
fn repo_root() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_default();
    if cwd.join("Cargo.toml").is_file() && cwd.join("drop-tool").is_dir() {
        return cwd;
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()
        .unwrap_or(cwd)
}

fn header_of(request: &tiny_http::Request, name: &'static str) -> Option<String> {
    request
        .headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str().to_string())
}

fn open_browser(url: &str) {
    #[cfg(windows)]
    let _ = std::process::Command::new("cmd")
        .args(["/c", "start", "", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

fn header(name: &str, value: &str) -> tiny_http::Header {
    tiny_http::Header::from_bytes(name, value).expect("valid header")
}

fn main() -> anyhow::Result<()> {
    let mut port = 0u16;
    let mut db: Option<PathBuf> = None;
    let mut open = true;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => port = args.next().and_then(|p| p.parse().ok()).unwrap_or(0),
            "--db" => db = args.next().map(PathBuf::from),
            "--no-open" => open = false,
            other => anyhow::bail!(
                "unknown argument {other}; usage: reko-drops [--db PATH] [--port N] [--no-open]"
            ),
        }
    }
    let repo = repo_root();
    let game_dir = reko_common::game_dir();
    let app = app::App::new(&repo, &game_dir)?;
    let default_db = repo.join("reko.db");
    if let Some(path) = db
        .as_ref()
        .or_else(|| default_db.is_file().then_some(&default_db))
        && let Err(e) = app.open(path)
    {
        if db.is_some() {
            return Err(e);
        }
        eprintln!("Could not load {}: {e:#}", path.display());
    }
    let server = tiny_http::Server::http(("127.0.0.1", port))
        .map_err(|e| anyhow::anyhow!("cannot listen on 127.0.0.1: {e}"))?;
    let port = server
        .server_addr()
        .to_ip()
        .map(|a| a.port())
        .ok_or_else(|| anyhow::anyhow!("no listening port"))?;
    let url = format!("http://127.0.0.1:{port}/");
    println!("RE-KO drop tool listening on {url} (close this window to stop)");
    if open {
        open_browser(&url);
    }
    for request in server.incoming_requests() {
        let h = |name: &'static str| header_of(&request, name);
        // Refuse other hosts (DNS rebinding) and cross-site pages.
        let host_ok = h("Host")
            .is_some_and(|v| v == format!("127.0.0.1:{port}") || v == format!("localhost:{port}"));
        let same_origin = |o: &String| {
            *o == format!("http://127.0.0.1:{port}") || *o == format!("http://localhost:{port}")
        };
        // POST (switching the save) must come from the page itself.
        let origin_ok = if request.method().as_str() == "POST" {
            h("Origin").is_some_and(|o| same_origin(&o))
        } else {
            h("Origin").is_none_or(|o| same_origin(&o))
        };
        if !host_ok || !origin_ok {
            let _ = request
                .respond(tiny_http::Response::from_string("forbidden").with_status_code(403));
            continue;
        }
        let method = request.method().as_str().to_string();
        let full = request.url().to_string();
        let (path, query) = full.split_once('?').unwrap_or((full.as_str(), ""));
        let _ = if method == "GET" && (path == "/" || path == "/index.html") {
            request.respond(
                tiny_http::Response::from_string(PAGE)
                    .with_header(header("Content-Type", "text/html; charset=utf-8")),
            )
        } else if path.starts_with("/api/") {
            let reply = app.handle(&method, path, query);
            let mut response = tiny_http::Response::from_data(reply.body)
                .with_status_code(reply.status)
                .with_header(header("Content-Type", reply.content_type))
                .with_header(header("Cache-Control", "no-store"));
            if let Some(name) = reply.filename {
                response = response.with_header(header(
                    "Content-Disposition",
                    &format!("attachment; filename=\"{name}\""),
                ));
            }
            request.respond(response)
        } else {
            request.respond(tiny_http::Response::from_string("not found").with_status_code(404))
        };
    }
    Ok(())
}
