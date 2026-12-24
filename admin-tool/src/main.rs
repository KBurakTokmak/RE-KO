//! RE-KO admin tool: a local web UI for browsing and editing a save.
//!
//! Binds a free port on 127.0.0.1 only, opens the default browser at it and
//! serves one embedded page plus a JSON API. Usage:
//! `reko-admin [--db PATH] [--port N] [--no-open]`.

mod app;
mod bots;
mod drops;
mod finder;
mod icons;
mod log;
mod ops;
mod picker;
mod points;
mod prices;

use std::{
    io::Read,
    path::{Path, PathBuf},
};

const PAGE: &str = include_str!("index.html");

/// The repository root: the current folder when it holds the workspace
/// manifest (the starter runs from there), else the folder above this crate.
fn repo_root() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_default();
    if cwd.join("Cargo.toml").is_file() && cwd.join("admin-tool").is_dir() {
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
                "unknown argument {other}; usage: reko-admin [--db PATH] [--port N] [--no-open]"
            ),
        }
    }
    let repo = repo_root();
    let game_dir = reko_common::game_dir();
    let app = app::App::new(&repo, &game_dir)?;
    if let Some(path) = &db {
        app.open(path)?;
    }
    let server = tiny_http::Server::http(("127.0.0.1", port))
        .map_err(|e| anyhow::anyhow!("cannot listen on 127.0.0.1: {e}"))?;
    let port = server
        .server_addr()
        .to_ip()
        .map(|a| a.port())
        .ok_or_else(|| anyhow::anyhow!("no listening port"))?;
    let url = format!("http://127.0.0.1:{port}/");
    println!("RE-KO admin tool listening on {url} (close this window to stop)");
    if open {
        open_browser(&url);
    }
    for mut request in server.incoming_requests() {
        let header = |name: &'static str| header_of(&request, name);
        // Refuse other hosts (DNS rebinding) and cross-site pages.
        let host_ok = header("Host")
            .is_some_and(|h| h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}"));
        let origin_ok = header("Origin").is_none_or(|o| {
            o == format!("http://127.0.0.1:{port}") || o == format!("http://localhost:{port}")
        });
        if !host_ok || !origin_ok {
            let _ = request
                .respond(tiny_http::Response::from_string("forbidden").with_status_code(403));
            continue;
        }
        let method = request.method().as_str().to_string();
        let full = request.url().to_string();
        let (path, query) = full.split_once('?').unwrap_or((full.as_str(), ""));
        let (path, query) = (path.to_string(), query.to_string());
        let mut body = String::new();
        let _ = request.as_reader().take(4 << 20).read_to_string(&mut body);
        let response = if method == "GET" && (path == "/" || path == "/index.html") {
            tiny_http::Response::from_string(PAGE).with_header(
                tiny_http::Header::from_bytes("Content-Type", "text/html; charset=utf-8").unwrap(),
            )
        } else if let Some(icon) = path.strip_prefix("/icon/").filter(|_| method == "GET") {
            let picture = icon
                .parse()
                .map_err(anyhow::Error::from)
                .and_then(|icon| icons::picture(&game_dir, icon));
            match picture {
                Ok(bytes) => tiny_http::Response::from_data(bytes)
                    .with_header(
                        tiny_http::Header::from_bytes("Content-Type", "image/bmp").unwrap(),
                    )
                    .with_header(
                        tiny_http::Header::from_bytes("Cache-Control", "max-age=86400").unwrap(),
                    ),
                Err(_) => tiny_http::Response::from_string("not found").with_status_code(404),
            }
        } else if path.starts_with("/api/") {
            let reply = app.handle(&method, &path, &query, &body);
            tiny_http::Response::from_string(reply.body.to_string())
                .with_status_code(reply.status)
                .with_header(
                    tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap(),
                )
                .with_header(tiny_http::Header::from_bytes("Cache-Control", "no-store").unwrap())
        } else {
            tiny_http::Response::from_string("not found").with_status_code(404)
        };
        let _ = request.respond(response);
    }
    Ok(())
}
