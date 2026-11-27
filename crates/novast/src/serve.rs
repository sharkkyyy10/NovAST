//! Local bridge for editors and browser userscripts.
//!
//! Bound to 127.0.0.1 only. Every request except `/health` needs the token stored in
//! the user's config directory, no CORS headers are sent (so web pages cannot read
//! responses), and the Host header is checked against DNS rebinding.

use anyhow::{Context as _, Result};
use novast_engine::context::{self, Request};
use novast_engine::Workspace;
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};

pub fn token_path() -> Result<PathBuf> {
    Ok(dirs::config_dir().context("no config directory")?.join("novast").join("token"))
}

/// Read the bridge token, creating a random one on first use.
pub fn token() -> Result<String> {
    let p = token_path()?;
    if let Ok(t) = std::fs::read_to_string(&p) {
        let t = t.trim().to_string();
        if t.len() >= 32 {
            return Ok(t);
        }
    }
    let mut bytes = [0u8; 24];
    getrandom::getrandom(&mut bytes).map_err(|e| anyhow::anyhow!("no randomness: {e}"))?;
    let t: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(&p, &t)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(t)
}

fn eq_ct(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn respond(req: tiny_http::Request, status: u16, body: Value) {
    let header = tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap();
    let _ = req.respond(tiny_http::Response::from_string(body.to_string()).with_status_code(status).with_header(header));
}

pub fn serve(root: &Path, port: u16) -> Result<()> {
    let token = token()?;
    let mut ws = Workspace::open(root, true)?;
    let addr = format!("127.0.0.1:{port}");
    let server = tiny_http::Server::http(&addr).map_err(|e| anyhow::anyhow!("cannot listen on {addr}: {e}"))?;
    eprintln!("novast bridge on http://{addr} for {}", ws.root.display());
    eprintln!("token: {}", token_path()?.display());
    let allowed_hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    let mut focus: Option<(String, u32)> = None;

    for mut req in server.incoming_requests() {
        let host = req.headers().iter().find(|h| h.field.equiv("Host")).map(|h| h.value.as_str().to_string()).unwrap_or_default();
        if !allowed_hosts.contains(&host) {
            respond(req, 403, json!({"error": "bad host"}));
            continue;
        }
        let url = req.url().to_string();
        let (path, query) = url.split_once('?').unwrap_or((&url, ""));
        if path == "/health" {
            respond(req, 200, json!({"ok": true, "version": env!("CARGO_PKG_VERSION")}));
            continue;
        }
        let presented = req
            .headers()
            .iter()
            .find(|h| h.field.equiv("Authorization") || h.field.equiv("X-NovAST-Token"))
            .map(|h| h.value.as_str().trim_start_matches("Bearer ").trim().to_string())
            .unwrap_or_default();
        if !eq_ct(&presented, &token) {
            respond(req, 401, json!({"error": "missing or wrong token"}));
            continue;
        }
        let method = req.method().clone();
        match (method, path) {
            (tiny_http::Method::Post, "/focus") => {
                let mut body = String::new();
                let _ = req.as_reader().take(64 * 1024).read_to_string(&mut body);
                let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                match (v.get("file").and_then(Value::as_str), v.get("line").and_then(Value::as_u64)) {
                    (Some(f), Some(l)) => {
                        focus = Some((ws.rel(f), l.max(1) as u32));
                        respond(req, 200, json!({"ok": true}));
                    }
                    _ => respond(req, 400, json!({"error": "expected {\"file\": string, \"line\": number}"})),
                }
            }
            (tiny_http::Method::Get, "/context") => {
                let Some((file, line)) = focus.clone() else {
                    respond(req, 409, json!({"error": "no focus yet: the editor has not reported a cursor"}));
                    continue;
                };
                let budget = query
                    .split('&')
                    .find_map(|kv| kv.strip_prefix("budget="))
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(4000)
                    .clamp(200, 200_000);
                let _ = ws.refresh();
                match context::build(&ws, &Request::new(file.clone(), line, budget)) {
                    Ok(c) => {
                        respond(req, 200, json!({"context": c.text, "tokens": c.tokens, "file": file, "line": line, "target": c.target}))
                    }
                    Err(e) => respond(req, 422, json!({"error": e.to_string()})),
                }
            }
            _ => respond(req, 404, json!({"error": "not found"})),
        }
    }
    Ok(())
}
