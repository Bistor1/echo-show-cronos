use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::actions::{self, finite_seconds};
use crate::audio;
use crate::lyrics::{self, fetch_lyrics};
use crate::pad::{self, SaveError};
use crate::util::{self, ct_eq, query_first};
use crate::App;

const MAX_BODY: i64 = 64 * 1024;
const QUIET: &[&str] = &[
    "/api/now",
    "/api/pad",
    "/api/pc",
    "/api/lyrics",
    "/api/audio",
    "/api/notify",
    "/api/call",
    "/api/speaker",
    "/art",
];

struct Req {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    leftover: Vec<u8>,
}

pub fn serve(app: Arc<App>) -> std::io::Result<()> {
    let listener = TcpListener::bind(format!("127.0.0.1:{}", app.port()))?;
    let port = listener.local_addr()?.port();
    app.port.store(port, std::sync::atomic::Ordering::SeqCst);
    for conn in listener.incoming() {
        let Ok(stream) = conn else { continue };
        let app = Arc::clone(&app);
        std::thread::spawn(move || {
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(app, stream)));
        });
    }
    Ok(())
}

fn handle(app: Arc<App>, mut stream: TcpStream) {
    let req = match read_headers(&mut stream) {
        Ok(req) => req,
        Err(_) => {
            let _ = write_bytes(&mut stream, 400, "Bad Request", Some("text/plain"), b"bad request", None, None);
            return;
        }
    };
    let path = req.target.split('?').next().unwrap_or("/");
    let quiet = QUIET.contains(&path);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dispatch(&app, &req, &mut stream)));
    if result.is_err() {
        let _ = write_bytes(&mut stream, 500, "Internal Server Error", Some("application/json"), br#"{"error":"internal"}"#, None, None);
    }
    if !quiet {
        let _ = result;
    }
    let _ = stream.shutdown(Shutdown::Both);
}

fn dispatch(app: &App, req: &Req, stream: &mut TcpStream) -> bool {
    if !host_ok(app, header(req, "host")) {
        let _ = write_bytes(stream, 403, "Forbidden", Some("text/plain"), b"forbidden", None, None);
        return true;
    }
    if req.method == "GET" {
        return get(app, req, stream);
    }
    if req.method == "POST" {
        return post(app, req, stream);
    }
    let _ = write_bytes(stream, 404, "Not Found", Some("text/plain"), b"no", None, None);
    true
}

fn get(app: &App, req: &Req, stream: &mut TcpStream) -> bool {
    let path = path_only(&req.target);
    if path == "/" || path == "/index.html" {
        return send_page(app, stream, "desk.html");
    }
    if path == "/edit" {
        return send_page(app, stream, "edit.html");
    }
    if path == "/api/actions" {
        return send_json(stream, 200, &pad::catalog(app), None);
    }
    if path == "/api/pad" {
        return match pad::public_pad(app) {
            Ok((body, etag)) => {
                if header(req, "if-none-match") == etag {
                    write_bytes(stream, 304, "Not Modified", None, b"", Some(&etag), None).is_ok()
                } else {
                    send_json(stream, 200, &body, Some(&etag))
                }
            }
            Err(_) => send_json(stream, 500, &json!({"error": "could not load the pad"}), None),
        };
    }
    if path == "/api/now" {
        return send_json(stream, 200, &actions::spotifast_now(app), None);
    }
    if path == "/api/pc" {
        return send_json(stream, 200, &actions::pc_status(app), None);
    }
    if path == "/api/audio" {
        let _ = audio::ensure_pad_sink();
        let body = audio::audio_devices().unwrap_or_else(|_| json!({"ok": false, "sinks": [], "sources": []}));
        return send_json(stream, 200, &body, None);
    }
    if path == "/api/notify" {
        return send_json(stream, 200, &json!({"notes": app.notes.history(), "banner": app.notes.banner()}), None);
    }
    if path == "/api/call" {
        let snap = app.calls.snapshot();
        let body = if snap.get("in_call") == Some(&Value::Bool(true)) {
            snap
        } else {
            crate::discord::malvo_call().unwrap_or(snap)
        };
        return send_json(stream, 200, &body, None);
    }
    if path == "/api/speaker.mp3" {
        if !ct_eq(&query_first(&req.target, "t"), &app.token) {
            let _ = send_json(stream, 401, &json!({"error": "unauthorized"}), None);
            return true;
        }
        stream_speaker(stream);
        return true;
    }
    if path == "/api/speaker" {
        if !authed(app, req) {
            let _ = send_json(stream, 401, &json!({"error": "unauthorized"}), None);
            return true;
        }
        let _ = write_bytes(stream, 204, "No Content", Some("application/octet-stream"), b"", None, None);
        return true;
    }
    if path == "/api/lyrics" {
        return send_json(stream, 200, &lyrics_for(app, &req.target), None);
    }
    if path == "/art" {
        return send_art(app, stream, &req.target);
    }
    let _ = write_bytes(stream, 404, "Not Found", Some("text/plain"), b"no", None, None);
    true
}

fn post(app: &App, req: &Req, stream: &mut TcpStream) -> bool {
    let length = match content_length(req) {
        Ok(n) => n,
        Err(msg) => return send_json(stream, 400, &json!({"error": msg}), None),
    };
    if !authed(app, req) {
        let _ = send_json(stream, 401, &json!({"error": "unauthorized"}), None);
        return true;
    }
    if !origin_ok(app, header(req, "origin")) {
        let _ = send_json(stream, 403, &json!({"error": "bad origin"}), None);
        return true;
    }
    let path = path_only(&req.target);
    if path == "/api/pad" {
        let body = match read_json(req, stream, length) {
            Ok(v) => v,
            Err(msg) => return send_json(stream, 400, &json!({"error": msg}), None),
        };
        return match pad::save_pad(app, &body) {
            Ok(saved) => {
                let body = json!({"title": saved["title"], "pages": saved["pages"], "version": pad::pad_version(&app.pad_path)});
                send_json(stream, 200, &body, None)
            }
            Err(SaveError::Conflict(msg)) => send_json(stream, 409, &json!({"error": msg}), None),
            Err(SaveError::Bad(msg)) => send_json(stream, 400, &json!({"error": msg}), None),
        };
    }
    if path == "/api/seek" {
        let seconds = (|| {
            let body = read_json(req, stream, length)?;
            let seconds = finite_seconds(&body)?;
            actions::seek_to(app, seconds)?;
            Ok::<i64, String>(seconds)
        })();
        return match seconds {
            Ok(seconds) => send_json(stream, 200, &json!({"ok": true, "seconds": seconds}), None),
            Err(_) => send_json(stream, 400, &json!({"error": "could not seek"}), None),
        };
    }
    if path == "/api/audio" {
        let body = match read_json(req, stream, length) {
            Ok(v) => v,
            Err(msg) => return send_json(stream, 400, &json!({"error": msg}), None),
        };
        let kind = body.get("kind").and_then(Value::as_str).unwrap_or("");
        let id = match body.get("id") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        if let Err(msg) = audio::set_audio_default(kind, &id) {
            return send_json(stream, 400, &json!({"error": msg}), None);
        }
        return send_json(stream, 200, &json!({"ok": true}), None);
    }
    if path == "/api/show-volume" {
        let body = match read_json(req, stream, length) {
            Ok(v) => v,
            Err(msg) => return send_json(stream, 400, &json!({"error": msg}), None),
        };
        let direction = body.get("direction").and_then(Value::as_str).unwrap_or("");
        return match audio::show_volume(&app.root, direction) {
            Ok(()) => send_json(stream, 200, &json!({"ok": true}), None),
            Err(msg) => send_json(stream, 400, &json!({"error": msg}), None),
        };
    }
    if path == "/api/lineage" {
        let body = match read_json(req, stream, length) {
            Ok(v) => v,
            Err(msg) => return send_json(stream, 400, &json!({"error": msg}), None),
        };
        let action = body.get("action").and_then(Value::as_str).unwrap_or("");
        return match audio::lineage_switch(&app.root, action) {
            Ok(()) => send_json(stream, 200, &json!({"ok": true}), None),
            Err(msg) => send_json(stream, 400, &json!({"error": msg}), None),
        };
    }
    if path == "/api/notify" {
        let body = match read_json(req, stream, length) {
            Ok(v) => v,
            Err(msg) => return send_json(stream, 400, &json!({"error": msg}), None),
        };
        let removed = if body.get("all") == Some(&Value::Bool(true)) {
            app.notes.remove(&json!("all"))
        } else {
            app.notes.remove(body.get("id").unwrap_or(&Value::Null))
        };
        return match removed {
            Ok(()) => send_json(stream, 200, &json!({"ok": true, "notes": app.notes.history()}), None),
            Err(msg) => send_json(stream, 400, &json!({"error": msg}), None),
        };
    }
    if path == "/api/call" {
        let body = match read_json(req, stream, length) {
            Ok(v) => v,
            Err(msg) => return send_json(stream, 400, &json!({"error": msg}), None),
        };
        let op = body.get("op").and_then(Value::as_str).unwrap_or("");
        if op != "auth" && app.calls.snapshot().get("in_call") != Some(&Value::Bool(true)) {
            if let Some(result) = crate::discord::malvo_control(op) {
                return match result {
                    Ok(body) => send_json(stream, 200, &body, None),
                    Err(msg) => send_json(stream, 400, &json!({"error": msg}), None),
                };
            }
        }
        return match app.calls.ask(op) {
            Ok(body) => send_json(stream, 200, &body, None),
            Err(msg) => send_json(stream, 400, &json!({"error": msg}), None),
        };
    }
    if let Some(id) = path.strip_prefix("/press/") {
        let id = util::decode_qs(id);
        let pad = match pad::load_pad(app) {
            Ok(pad) => pad,
            Err(_) => return send_json(stream, 500, &json!({"error": "could not load the pad"}), None),
        };
        let Some(button) = pad::all_buttons(&pad).into_iter().find(|b| b["id"].as_str() == Some(id.as_str())) else {
            let _ = write_bytes(stream, 404, "Not Found", Some("text/plain"), b"unknown", None, None);
            return true;
        };
        return match actions::run_button(app, &button) {
            Ok(()) => write_bytes(stream, 204, "No Content", Some("text/plain"), b"", None, None).is_ok(),
            Err(_) => send_json(stream, 500, &json!({"error": "action failed"}), None),
        };
    }
    let _ = write_bytes(stream, 404, "Not Found", Some("text/plain"), b"no", None, None);
    true
}

fn lyrics_for(app: &App, target: &str) -> Value {
    let title = query_first(target, "title");
    if !title.is_empty() {
        let artists = query_first(target, "artists");
        let album = query_first(target, "album");
        let dur = query_first(target, "duration_ms").parse::<f64>().map(|n| n as i64).unwrap_or(0);
        return fetch_lyrics(&app.lyric_cache, &title, &artists, &album, dur, app.lyrics_on, &mut lyrics::lrclib);
    }
    let now = actions::spotifast_now(app);
    if now.get("ok") != Some(&Value::Bool(true)) {
        return json!({"ok": false, "title": "", "lines": [], "plain": ""});
    }
    fetch_lyrics(
        &app.lyric_cache,
        now.get("title").and_then(Value::as_str).unwrap_or(""),
        now.get("artists").and_then(Value::as_str).unwrap_or(""),
        now.get("album").and_then(Value::as_str).unwrap_or(""),
        now.get("duration_ms").and_then(Value::as_i64).unwrap_or(0),
        app.lyrics_on,
        &mut lyrics::lrclib,
    )
}

fn send_art(app: &App, stream: &mut TcpStream, target: &str) -> bool {
    let url = query_first(target, "u");
    match fetch_art(app, &url) {
        Some((data, ctype)) => write_bytes(stream, 200, "OK", Some(&ctype), &data, None, Some("public, max-age=300")).is_ok(),
        None => write_bytes(stream, 404, "Not Found", Some("text/plain"), b"", None, None).is_ok(),
    }
}

fn fetch_art(app: &App, url: &str) -> Option<(Vec<u8>, String)> {
    if !lyrics::art_host_ok(url) {
        return None;
    }
    if let Some(hit) = app.art_cache.lock().unwrap().get(url) {
        if hit.at.elapsed() < Duration::from_secs(600) {
            return Some((hit.data.clone(), hit.ctype.clone()));
        }
    }
    let (data, ctype) = fetch_url(url, 1)?;
    let mut cache = app.art_cache.lock().unwrap();
    cache.insert(url.to_string(), crate::ArtHit { at: Instant::now(), data: data.clone(), ctype: ctype.clone() });
    if cache.len() > 48 {
        let oldest = cache.iter().min_by_key(|(_, hit)| hit.at).map(|(k, _)| k.clone());
        if let Some(key) = oldest {
            cache.remove(&key);
        }
    }
    Some((data, ctype))
}

fn art_temp_id() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("echo-pad-art-{}-{n}", std::process::id())
}

fn fetch_url(url: &str, hops: u8) -> Option<(Vec<u8>, String)> {
    if !lyrics::art_host_ok(url) {
        return None;
    }
    let dir = std::env::temp_dir();
    let id = art_temp_id();
    let body_path = dir.join(format!("{id}.body"));
    let head_path = dir.join(format!("{id}.head"));
    let out = util::run_timeout(
        Command::new(util::bin("curl")).args([
            "-sS",
            "--max-time",
            "8",
            "--max-redirs",
            "0",
            "-A",
            "echo-pad",
            "-D",
            head_path.to_str()?,
            "-o",
            body_path.to_str()?,
            "-w",
            "%{http_code}",
            url,
        ]),
        Duration::from_secs(9),
    )
    .ok()?;
    let code = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if matches!(code.as_str(), "301" | "302" | "303" | "307" | "308") {
        let headers = std::fs::read_to_string(&head_path).unwrap_or_default();
        let _ = std::fs::remove_file(&body_path);
        let _ = std::fs::remove_file(&head_path);
        if hops == 0 {
            return None;
        }
        let loc = headers.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("location") {
                Some(value.trim().to_string())
            } else {
                None
            }
        })?;
        let next = join_url(url, &loc);
        return fetch_url(&next, hops - 1);
    }
    if code != "200" {
        let _ = std::fs::remove_file(&body_path);
        let _ = std::fs::remove_file(&head_path);
        return None;
    }
    let data = std::fs::read(&body_path).ok()?;
    let headers = std::fs::read_to_string(&head_path).unwrap_or_default();
    let _ = std::fs::remove_file(&body_path);
    let _ = std::fs::remove_file(&head_path);
    if data.len() > 2_000_000 {
        return None;
    }
    let ctype = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("content-type") {
                Some(value.split(';').next().unwrap_or("").trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "image/jpeg".into());
    if !ctype.starts_with("image/") {
        return None;
    }
    Some((data, ctype))
}

fn join_url(base: &str, loc: &str) -> String {
    if loc.starts_with("https://") || loc.starts_with("http://") {
        return loc.to_string();
    }
    if let Some(scheme) = base.find("://") {
        if loc.starts_with('/') {
            let host_end = base[scheme + 3..].find('/').map(|n| scheme + 3 + n).unwrap_or(base.len());
            return format!("{}{}", &base[..host_end], loc);
        }
    }
    loc.to_string()
}

fn stream_speaker(stream: &mut TcpStream) {
    let mut child = match Command::new(util::bin("ffmpeg"))
        .args([
            "-loglevel", "error",
            "-fflags", "nobuffer",
            "-flags", "low_delay",
            "-f", "pulse",
            "-i", "echo_pad.monitor",
            "-f", "mp3",
            "-write_xing", "0",
            "-b:a", "128k",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => {
            let _ = send_json(stream, 500, &json!({"error": "speaker stream failed"}), None);
            return;
        }
    };
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let head = b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nTransfer-Encoding: chunked\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
    if stream.write_all(head).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return;
    }
    let mut stdout = child.stdout.take();
    let mut buf = [0u8; 2048];
    if let Some(out) = stdout.as_mut() {
        loop {
            match out.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let chunk = format!("{:X}\r\n", n);
                    if stream.write_all(chunk.as_bytes()).is_err()
                        || stream.write_all(&buf[..n]).is_err()
                        || stream.write_all(b"\r\n").is_err()
                        || stream.flush().is_err()
                    {
                        break;
                    }
                }
            }
        }
    }
    let _ = stream.write_all(b"0\r\n\r\n");
    let _ = child.kill();
    let _ = child.wait();
}

fn send_page(app: &App, stream: &mut TcpStream, name: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(app.root.join(name)) else {
        return send_json(stream, 500, &json!({"error": "could not load the pad"}), None);
    };
    let catalog = serde_json::to_string(&pad::catalog(app)).unwrap_or_else(|_| "{}".into());
    let text = text.replace("{{TOKEN}}", &app.token).replace("{{CATALOG}}", &catalog);
    let cookie = format!("echo_pad={}; Path=/; HttpOnly; SameSite=Strict", app.token);
    write_with_cookie(stream, text.as_bytes(), &cookie)
}

fn write_with_cookie(stream: &mut TcpStream, body: &[u8], cookie: &str) -> bool {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: close\r\nSet-Cookie: {cookie}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).is_ok() && stream.write_all(body).is_ok() && stream.flush().is_ok()
}

fn send_json(stream: &mut TcpStream, code: u16, body: &Value, etag: Option<&str>) -> bool {
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| br#"{"error":"internal"}"#.to_vec());
    let reason = reason(code);
    write_bytes(stream, code, reason, Some("application/json"), &bytes, etag, None).is_ok()
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        204 => "No Content",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        500 => "Internal Server Error",
        _ => "OK",
    }
}

fn write_bytes(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    ctype: Option<&str>,
    body: &[u8],
    etag: Option<&str>,
    cache: Option<&str>,
) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {code} {reason}\r\n");
    if code != 304 {
        if let Some(ctype) = ctype {
            head.push_str(&format!("Content-Type: {ctype}\r\n"));
        }
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str(&format!("Cache-Control: {}\r\n", cache.unwrap_or("no-store")));
    head.push_str("X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: close\r\n");
    if let Some(etag) = etag {
        head.push_str(&format!("ETag: {etag}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if code != 304 && !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()
}

fn read_headers(stream: &mut TcpStream) -> std::io::Result<Req> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    let split = loop {
        if buf.len() > 16 * 1024 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "headers"));
        }
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "eof"));
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };
    let head = String::from_utf8_lossy(&buf[..split]).into_owned();
    let leftover = buf[split + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let request = lines.next().unwrap_or("");
    let mut parts = request.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    if method.is_empty() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "request"));
    }
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.entry(name.trim().to_ascii_lowercase()).or_insert_with(|| value.trim().to_string());
        }
    }
    Ok(Req { method, target, headers, leftover })
}

fn content_length(req: &Req) -> Result<i64, String> {
    let Some(raw) = req.headers.get("content-length") else {
        return Ok(0);
    };
    if raw.is_empty() {
        return Ok(0);
    }
    let length: i64 = raw.parse().map_err(|_| "bad content-length".to_string())?;
    if length < 0 || length > MAX_BODY {
        return Err("body too large".into());
    }
    Ok(length)
}

fn read_json(req: &Req, stream: &mut TcpStream, length: i64) -> Result<Value, String> {
    let ctype = req
        .headers
        .get("content-type")
        .map(|v| v.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
        .unwrap_or_default();
    if length > 0 && ctype != "application/json" {
        return Err("content-type must be application/json".into());
    }
    let mut body = req.leftover.clone();
    if (body.len() as i64) > length {
        body.truncate(length as usize);
    }
    while (body.len() as i64) < length {
        let mut tmp = [0u8; 1024];
        let n = stream.read(&mut tmp).map_err(|_| "body must be utf-8".to_string())?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    if (body.len() as i64) > length {
        body.truncate(length as usize);
    }
    if length == 0 {
        return Ok(json!({}));
    }
    let text = std::str::from_utf8(&body).map_err(|_| "body must be utf-8".to_string())?;
    serde_json::from_str(text).map_err(|e| e.to_string())
}

fn header<'a>(req: &'a Req, name: &str) -> &'a str {
    req.headers.get(name).map(String::as_str).unwrap_or("")
}

fn path_only(target: &str) -> &str {
    target.split('?').next().unwrap_or("/")
}

fn host_ok(app: &App, host: &str) -> bool {
    let host = host.split(',').next().unwrap_or("").trim().to_ascii_lowercase();
    let port = app.port();
    host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}") || host == "127.0.0.1" || host == "localhost"
}

fn origin_ok(app: &App, origin: &str) -> bool {
    let origin = origin.trim();
    if origin.is_empty() {
        return true;
    }
    let port = app.port();
    origin == format!("http://127.0.0.1:{port}") || origin == format!("http://localhost:{port}")
}

fn authed(app: &App, req: &Req) -> bool {
    let header_token = header(req, "x-echo-token");
    let given = if !header_token.is_empty() { header_token } else { cookie_token(req) };
    ct_eq(given, &app.token)
}

fn cookie_token(req: &Req) -> &str {
    for part in header(req, "cookie").split(';') {
        let (key, value) = part.trim().split_once('=').unwrap_or((part.trim(), ""));
        if key == "echo_pad" {
            return value;
        }
    }
    ""
}
