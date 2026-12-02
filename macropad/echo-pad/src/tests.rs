use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::audio::parse_wpctl_devices;
use crate::lyrics::{self, fetch_lyrics};
use crate::notify::NotifyParser;
use crate::pad::command_argv;
use crate::util::{load_token, query_first};
use crate::App;

fn temp_app() -> (tempfile_dir, Arc<App>) {
    let dir = std::env::temp_dir().join(format!("echo-pad-test-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("desk.html"), "<html>{{TOKEN}} {{CATALOG}}</html>").unwrap();
    std::fs::write(dir.join("edit.html"), "<html>edit {{TOKEN}}</html>").unwrap();
    std::fs::write(dir.join("launch.allow"), "spotifast\nhelium\norg.kde.dolphin\nhorizon\nhermes\ncom.discordapp.Discord\n").unwrap();
    std::fs::write(dir.join("pc.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    let pad = json!({
        "title": "Spotifast",
        "pages": [{
            "id": "play",
            "name": "Spotify",
            "columns": 4,
            "buttons": [{"id": "play", "label": "Play", "kind": "spotifast", "op": "play-pause", "w": 1, "h": 1}]
        }]
    });
    std::fs::write(dir.join("pad.json"), serde_json::to_string_pretty(&pad).unwrap()).unwrap();
    let app = Arc::new(App::for_test(dir.clone(), "a".repeat(64)));
    std::thread::spawn({
        let app = Arc::clone(&app);
        move || {
            let _ = crate::http::serve(app);
        }
    });
    for _ in 0..50 {
        if app.port() != 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    (TempDir(dir), app)
}

struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
type tempfile_dir = TempDir;

fn req(port: u16, method: &str, path: &str, body: Option<&[u8]>, token: Option<&str>, host: Option<&str>, ctype: Option<&str>, origin: Option<&str>, extra: &str) -> (u16, Vec<u8>, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let fallback = format!("127.0.0.1:{port}");
    let host = host.unwrap_or(fallback.as_str());
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\n");
    if let Some(token) = token {
        head.push_str(&format!("X-Echo-Token: {token}\r\n"));
    }
    if let Some(origin) = origin {
        head.push_str(&format!("Origin: {origin}\r\n"));
    }
    if method == "POST" && !extra.to_ascii_lowercase().contains("content-length:") {
        if let Some(ctype) = ctype {
            head.push_str(&format!("Content-Type: {ctype}\r\n"));
        }
        let len = body.map(|b| b.len()).unwrap_or(0);
        head.push_str(&format!("Content-Length: {len}\r\n"));
    } else if method == "POST" {
        if let Some(ctype) = ctype {
            head.push_str(&format!("Content-Type: {ctype}\r\n"));
        }
    }
    head.push_str(extra);
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    if let Some(body) = body {
        stream.write_all(body).unwrap();
    }
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    }
    let text = String::from_utf8_lossy(&data);
    let status = text.split_whitespace().nth(1).unwrap_or("0").parse().unwrap_or(0);
    let header_end = data.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(0);
    let headers = String::from_utf8_lossy(&data[..header_end]).to_string();
    let cookie = headers.lines().find(|l| l.to_ascii_lowercase().starts_with("set-cookie:")).unwrap_or("").to_string();
    let etag = headers.lines().find(|l| l.to_ascii_lowercase().starts_with("etag:")).unwrap_or("").split(':').nth(1).unwrap_or("").trim().to_string();
    let raw = if header_end == 0 { data } else { data[header_end + 4..].to_vec() };
    (status, raw, cookie, etag)
}

#[test]
fn host_token_and_content_type() {
    let (_dir, app) = temp_app();
    let port = app.port();
    let token = app.token.clone();
    let (status, _, _, _) = req(port, "POST", "/press/play", None, Some(&token), Some("evil.example"), Some("application/json"), None, "");
    assert_eq!(status, 403);
    let (status, _, _, _) = req(port, "POST", "/press/play", None, None, None, Some("application/json"), None, "");
    assert_eq!(status, 401);
    let body = br#"{"title":"X","pages":[]}"#;
    let (status, raw, _, _) = req(port, "POST", "/api/pad", Some(body), Some(&token), None, Some("text/plain"), None, "");
    assert_eq!(status, 400);
    assert!(raw.windows(12).any(|w| w == b"content-type") || String::from_utf8_lossy(&raw).contains("content-type"));
    let (status, raw, _, _) = req(port, "POST", "/api/pad", None, Some(&token), None, Some("application/json"), None, "Content-Length: 9999999\r\n");
    assert_eq!(status, 400, "{}", String::from_utf8_lossy(&raw));
    assert!(String::from_utf8_lossy(&raw).contains("too large"));
}

#[test]
fn origin_rejected() {
    let (_dir, app) = temp_app();
    let (status, _, _, _) = req(app.port(), "POST", "/press/play", None, Some(&app.token), None, Some("application/json"), Some("http://evil.example"), "");
    assert_eq!(status, 403);
}

#[test]
fn shell_rejected_and_pc_placeholder_kept() {
    let (dir, app) = temp_app();
    let bad = json!({"title":"T","pages":[{"id":"p","name":"P","buttons":[{"id":"x","label":"X","kind":"command","cmd":"rm -rf /"}]}]});
    let (status, raw, _, _) = req(app.port(), "POST", "/api/pad", Some(bad.to_string().as_bytes()), Some(&app.token), None, Some("application/json"), None, "");
    assert_eq!(status, 400);
    assert!(String::from_utf8_lossy(&raw).contains("free-form"));
    let pc = dir.0.join("pc.sh");
    let good = json!({"title":"T","pages":[{"id":"p","name":"P","buttons":[{"id":"v","label":"Up","kind":"command","cmd": format!("{} vol-up", pc.display())}]}]});
    let (status, raw, _, _) = req(app.port(), "POST", "/api/pad", Some(good.to_string().as_bytes()), Some(&app.token), None, Some("application/json"), None, "");
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.0.join("pad.json")).unwrap()).unwrap();
    assert_eq!(saved["pages"][0]["buttons"][0]["cmd"], "{pc} vol-up");
    let (argv, shell) = command_argv(&app, "{pc} vol-up").unwrap();
    assert!(!shell);
    assert_eq!(argv[1], "vol-up");
}

#[test]
fn pages_must_be_objects_and_corrupt_pad_is_json() {
    let (dir, app) = temp_app();
    let (status, raw, _, _) = req(app.port(), "POST", "/api/pad", Some(br#"{"pages":["x"]}"#), Some(&app.token), None, Some("application/json"), None, "");
    assert_eq!(status, 400);
    assert!(raw.starts_with(b"{"));
    std::fs::write(dir.0.join("pad.json"), "{").unwrap();
    {
        let mut cache = app.pad_cache.lock().unwrap();
        cache.mtime = None;
        cache.pad = None;
    }
    let (status, raw, _, _) = req(app.port(), "GET", "/api/pad", None, None, None, None, None, "");
    assert_eq!(status, 500);
    assert!(raw.starts_with(b"{"));
}

#[test]
fn version_conflict_and_etag() {
    let (_dir, app) = temp_app();
    let (status, raw, _, etag) = req(app.port(), "GET", "/api/pad", None, None, None, None, None, "");
    assert_eq!(status, 200);
    assert!(!etag.is_empty());
    let mut body: Value = serde_json::from_slice(&raw).unwrap();
    let first = body["version"].as_str().unwrap().to_string();
    body["title"] = json!("One");
    let (status, _, _, _) = req(app.port(), "POST", "/api/pad", Some(body.to_string().as_bytes()), Some(&app.token), None, Some("application/json"), None, "");
    assert_eq!(status, 200);
    body["version"] = json!(first);
    body["title"] = json!("Two");
    let (status, _, _, _) = req(app.port(), "POST", "/api/pad", Some(body.to_string().as_bytes()), Some(&app.token), None, Some("application/json"), None, "");
    assert_eq!(status, 409);
    let (status, raw, _, etag) = req(app.port(), "GET", "/api/pad", None, None, None, None, None, "");
    assert_eq!(status, 200);
    let saved: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(saved["title"], "One");
    let (status, _, _, _) = req(app.port(), "GET", "/api/pad", None, None, None, None, None, &format!("If-None-Match: {etag}\r\n"));
    assert_eq!(status, 304);
}

#[test]
fn html_injects_token_and_cookie() {
    let (_dir, app) = temp_app();
    let (status, raw, cookie, _) = req(app.port(), "GET", "/", None, None, None, None, None, "");
    assert_eq!(status, 200);
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains(&app.token));
    assert!(!text.contains("{{TOKEN}}"));
    assert!(!text.contains("{{CATALOG}}"));
    assert!(cookie.contains("SameSite=Strict"));
}

#[test]
fn seek_rejects_bad_numbers() {
    let (_dir, app) = temp_app();
    for body in [br#"{"seconds": -1}"#.as_slice(), br#"{"seconds": 1000000000000}"#] {
        let (status, raw, _, _) = req(app.port(), "POST", "/api/seek", Some(body), Some(&app.token), None, Some("application/json"), None, "");
        assert_eq!(status, 400, "{}", String::from_utf8_lossy(&raw));
    }
    let (status, raw, _, _) = req(app.port(), "POST", "/api/seek", Some(br#"{"seconds": 1e309}"#), Some(&app.token), None, Some("application/json"), None, "");
    assert_eq!(status, 400, "{}", String::from_utf8_lossy(&raw));
    assert!(!String::from_utf8_lossy(&raw).contains("internal"));
}

#[test]
fn rejected_post_does_not_keep_the_body() {
    let (_dir, app) = temp_app();
    let payload = b"GET /api/pad HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
    let mut stream = TcpStream::connect(("127.0.0.1", app.port())).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let head = format!(
        "POST /api/pad HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        app.port(),
        payload.len()
    );
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(payload).unwrap();
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
        }
    }
    let text = String::from_utf8_lossy(&data);
    assert_eq!(text.matches("HTTP/1.1").count(), 1);
    assert!(text.contains("401"));
    assert!(text.contains("Connection: close"));
    assert!(!text.contains("\"pages\""));
}

#[test]
fn art_query_is_decoded_once() {
    let url = query_first("/art?u=https%3A%2F%2Fi.scdn.co%2Fimage%2Fabc%2520", "u");
    assert_eq!(url, "https://i.scdn.co/image/abc%20");
}

#[test]
fn art_refuses_off_list() {
    assert!(!lyrics::art_host_ok("http://i.scdn.co/image/x"));
    assert!(!lyrics::art_host_ok("https://evil.example/x"));
    assert!(lyrics::art_host_ok("https://i.scdn.co/image/x"));
}

#[test]
fn audio_parser_and_id_guard() {
    let sample = "\n ├─ Sinks:\n │  *   57. Built-in Audio Analog Stereo        [vol: 0.00]\n │     107. Echo_Pad                            [vol: 1.00]\n ├─ Sources:\n │      58. Built-in Audio Analog Stereo        [vol: 0.00 MUTED]\n │  *   65. RØDE NT-USB Mini Mono              [vol: 0.51]\n ├─ Filters:\n";
    let parsed = parse_wpctl_devices(sample);
    assert_eq!(parsed["sinks"][0]["id"], "57");
    assert_eq!(parsed["sinks"][0]["default"], true);
    assert_eq!(parsed["sinks"][1]["pad"], true);
    assert_eq!(parsed["sources"][0]["muted"], true);
    assert!(crate::audio::set_audio_default("sink", "57;reboot").is_err());
    assert!(crate::audio::set_audio_default("camera", "57").is_err());
}

#[test]
fn notify_parser_and_notes() {
    let sample = "method call time=1 sender=:1.1 -> destination=:1.2 serial=9 path=/org/freedesktop/Notifications; interface=org.freedesktop.Notifications; member=Notify\n   string \"Echo pad\"\n   uint32 0\n   string \"\"\n   string \"Pad link\"\n   string \"Notifications can show here.\"\n   array [\n";
    let mut parser = NotifyParser::default();
    let mut got = None;
    for line in sample.lines() {
        if let Some(note) = parser.feed(line) {
            got = Some(note);
        }
    }
    let got = got.unwrap();
    assert_eq!(got["app"], "Echo pad");
    assert_eq!(got["summary"], "Pad link");
    assert!(got["body"].as_str().unwrap().contains("Notifications"));
    let hub = crate::notify::NotificationHub::new();
    hub.add(json!({"app": "PC", "summary": "Old", "body": ""}));
    {
        let mut state = hub.inner.lock().unwrap();
        state.notes[0]["until"] = json!(0.0);
    }
    assert!(hub.banner().is_none());
    assert_eq!(hub.history().len(), 1);
    let id = hub.history()[0]["id"].clone();
    hub.remove(&id).unwrap();
    assert!(hub.history().is_empty());
    hub.add(json!({"app": "PC", "summary": "Stay", "body": ""}));
    hub.remove(&json!("all")).unwrap();
    assert!(hub.history().is_empty());
}

#[test]
fn repeated_lrc_stamps_are_separate_lines() {
    let lines = lyrics::lrc_lines("[00:12.00][00:15.50]Line\n[00:20.00]Next\n");
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["at_ms"], 12000);
    assert_eq!(lines[0]["text"], "Line");
    assert_eq!(lines[1]["at_ms"], 15500);
    assert_eq!(lines[1]["text"], "Line");
    assert_eq!(lines[2]["text"], "Next");
}

#[test]
fn short_synced_lyrics_drop_the_plain_text() {
    let app = App::for_test(PathBuf::from("/tmp"), "c".repeat(64));
    let fetch = |url: &str, _: &[(&str, &str)]| -> Result<Value, String> {
        if url.contains("search") {
            return Ok(json!([]));
        }
        Ok(json!({
            "syncedLyrics": "[00:01.00]only\n",
            "plainLyrics": "wrong song words",
            "duration": 200
        }))
    };
    let mut fetch = fetch;
    let body = fetch_lyrics(&app.lyric_cache, "Song", "Artist", "Album", 200000, true, &mut fetch);
    assert_eq!(body["ok"], false);
    assert_eq!(body["plain"], "");
    assert!(body["lines"].as_array().unwrap().is_empty());
}

#[test]
fn allow_shell_runs_the_command() {
    let (dir, app) = temp_app();
    std::fs::write(dir.0.join("allow-shell"), "").unwrap();
    let marker = dir.0.join("shell-ran");
    let item = json!({"kind": "command", "cmd": format!("touch {}", marker.display())});
    crate::actions::run_button(&app, &item).unwrap();
    assert!(marker.is_file());
}

#[test]
fn lyrics_network_failure_is_short() {
    let app = App::for_test(PathBuf::from("/tmp"), "b".repeat(64));
    let mut calls = 0;
    let fetch = |_: &str, _: &[(&str, &str)]| -> Result<Value, String> {
        calls += 1;
        Err("down".into())
    };
    let mut fetch = fetch;
    let first = fetch_lyrics(&app.lyric_cache, "Song", "Artist", "Album", 180000, true, &mut fetch);
    let second = fetch_lyrics(&app.lyric_cache, "Song", "Artist", "Album", 180000, true, &mut fetch);
    assert_eq!(first["ok"], false);
    assert_eq!(second["title"], "Song");
    assert_eq!(calls, 2);
    let key = ("song".into(), "artist".into(), "album".into(), 180i64);
    let until = app.lyric_cache.lock().unwrap().get(&key).unwrap().until;
    assert!(until.saturating_duration_since(std::time::Instant::now()) < Duration::from_secs(60));
}

#[test]
fn token_file_is_private() {
    let dir = std::env::temp_dir().join(format!("echo-pad-token-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("token");
    std::fs::write(&path, format!("{}\n", "b".repeat(64))).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let got = load_token(&path, None).unwrap();
    assert_eq!(got, "b".repeat(64));
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_token_file_is_refused() {
    let dir = std::env::temp_dir().join(format!("echo-pad-token-missing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("token");
    let err = load_token(&path, None).unwrap_err();
    assert!(err.contains("token file missing"), "{err}");
    assert!(err.contains("ECHO_PAD_TOKEN"), "{err}");
    assert!(err.contains("token.example"), "{err}");
    assert!(!path.exists());
    let from_env = load_token(&path, Some(&"c".repeat(64))).unwrap();
    assert_eq!(from_env, "c".repeat(64));
    assert!(!path.exists());
    std::fs::write(&path, "TOKEN=replace-with-64-hex-characters\n").unwrap();
    let err = load_token(&path, None).unwrap_err();
    assert!(err.contains("placeholder"), "{err}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "TOKEN=replace-with-64-hex-characters\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shell_scripts_keep_their_guards() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let pc = std::fs::read_to_string(root.join("pc.sh")).unwrap();
    assert!(pc.contains("set-volume -l 1.0"));
    assert!(pc.contains("command -v wpctl"));
    assert!(pc.contains("launch.allow"));
    assert!(!pc.contains("spotifast|helium"));
    assert!(pc.contains("XDG_DATA_DIRS"));
    assert!(pc.contains("set -euo pipefail"));
    assert!(pc.contains("unknown action"));
    let editor = std::fs::read_to_string(root.join("open-editor.sh")).unwrap();
    assert!(editor.contains("set -euo pipefail"));
    assert!(editor.contains("xdg-open failed"));
    let attach = std::fs::read_to_string(root.join("attach.sh")).unwrap();
    assert!(attach.contains("set -euo pipefail"));
    assert!(attach.contains("sys.boot_completed"));
    assert!(attach.contains("reverse --list"));
    assert!(attach.contains("device.env"));
    assert!(attach.contains("mWakefulness"));
    assert!(attach.contains("isKeyguardShowing"));
    assert!(attach.contains("LAST_LAUNCH"));
    assert!(attach.contains("FOCUS_MISS"));
    assert!(attach.contains("maybe_kiosk now"));
    assert!(attach.contains("lineage.hold"));
    assert!(attach.contains("boot_id"));
    assert!(attach.contains("boot_is_fresh"));
}

#[test]
fn udev_template_is_the_only_rule() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    assert!(!root.join("99-echo-pad.rules.generated").exists());
    assert!(!root.join("udev-match.sh").exists());
    assert!(!root.join("udev-detach.sh").exists());
    let rule = std::fs::read_to_string(root.join("99-echo-pad.rules")).unwrap();
    assert!(rule.contains("@SERIAL@"));
    assert!(!rule.contains("RUN+="));
    assert!(!rule.contains("PROGRAM="));
    let installer = std::fs::read_to_string(root.join("install-udev.sh")).unwrap();
    assert!(installer.contains("install -m 644 -o root -g root"));
    assert!(installer.contains("refusing a template that runs a program"));
    let env = std::env::temp_dir().join(format!("echo-pad-udev-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&env);
    let good = env.join("device.env");
    std::fs::write(&good, "SERIAL=ABC123\n").unwrap();
    let out = std::process::Command::new("bash")
        .arg(root.join("install-udev.sh"))
        .arg("--dry-run")
        .env("ECHO_PAD_DEVICE_ENV", &good)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("ATTR{serial}==\"ABC123\""));
    assert!(!text.contains("@SERIAL@"));
    assert!(!text.contains("udev-match.sh"));
    std::fs::write(&good, "SERIAL=bad;serial\n").unwrap();
    let bad = std::process::Command::new("bash")
        .arg(root.join("install-udev.sh"))
        .arg("--dry-run")
        .env("ECHO_PAD_DEVICE_ENV", &good)
        .output()
        .unwrap();
    assert!(!bad.status.success());
    let _ = std::fs::remove_dir_all(&env);
}

#[test]
fn discord_roster_and_streams() {
    let runtime = std::path::Path::new("/run/user/1000");
    let paths = crate::discord::socket_candidates(runtime);
    assert!(paths.iter().any(|p| p.ends_with("app/com.discordapp.Discord/discord-ipc-0")));
    assert!(paths.iter().all(|p| !p.starts_with("/tmp")));
    let vs = json!({
        "nick": "Alex",
        "user": {"id": "42", "username": "alex"},
        "voice_state": {"self_mute": true, "self_deaf": false, "suppress": false}
    });
    let member = crate::discord::member_from(&vs, "7").unwrap();
    assert_eq!(member.name, "Alex");
    assert!(member.mute);
    assert!(!member.deaf);
    assert!(!member.self_user);
    let text = "\
 ├─ Streams:\n\
 │      54. Spotify\n\
 │           55. output_FL       [vol: 0.45]\n\
 │      90. WEBRTC VoiceEngine\n\
 │           91. input_MONO      [vol: 1.00 MUTED]\n\
 │           92. output_FL       [vol: 1.00]\n\
 │      80. Discord\n\
 │           81. output_FL       [vol: 1.00]\n\
 ├─ Devices:\n\
";
    let nodes = crate::discord::parse_discord_streams(text);
    assert_eq!(nodes.len(), 2);
    assert!(nodes.iter().any(|n| n.name.contains("WEBRTC") && n.has_input && n.input_muted && n.has_output));
    assert!(nodes.iter().any(|n| n.name == "Discord" && n.has_output && !n.has_input));
    assert!(nodes.iter().all(|n| n.name != "Spotify"));
    let malvo_text = "\
 ├─ Streams:\n\
 │      70. MALVO Chat\n\
 │           71. input_FL        [vol: 1.00]\n\
 │           72. output_FL       [vol: 1.00 MUTED]\n\
 │      80. Discord\n\
 │           81. output_FL       [vol: 1.00]\n\
 ├─ Devices:\n\
";
    let all = crate::discord::parse_streams(malvo_text);
    let malvo = crate::discord::malvo_from_nodes(&all, 4).unwrap();
    assert_eq!(malvo["channel"], "MALVO");
    assert_eq!(malvo["in_call"], true);
    assert_eq!(malvo["mute"], false);
    assert_eq!(malvo["deaf"], true);
    assert_eq!(malvo["leave"], false);
    assert!(crate::discord::malvo_from_nodes(&crate::discord::parse_streams(text), 0).is_none());
    let mut session = crate::discord::Session::from_user(&json!({"id": "7", "username": "me"}), true);
    session.load_channel(&json!({
        "id": "99",
        "name": "Friends",
        "voice_states": [{"user": {"id": "7", "username": "me"}, "voice_state": {"self_mute": false}}, {"user": {"id": "42", "username": "alex"}, "nick": "Alex", "voice_state": {}}]
    }), None);
    assert!(session.snapshot()["in_call"] == true);
    assert_eq!(session.snapshot()["channel"], "Friends");
    session.handle(&json!({"evt": "SPEAKING_START", "data": {"user_id": "42"}}), None);
    assert!(session.snapshot()["members"].as_array().unwrap().iter().any(|m| m["name"] == "Alex" && m["speaking"] == true));
    session.load_channel(&Value::Null, None);
    assert!(session.snapshot()["in_call"] == false);
}

use std::os::unix::fs::PermissionsExt;
