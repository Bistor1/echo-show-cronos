use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::pad::{command_argv, OPS};
use crate::util::{bin, run_timeout};
use crate::App;

const ART_HOSTS: &[&str] = crate::lyrics::ART_HOSTS;

fn num(text: &str) -> i64 {
    text.parse::<f64>().ok().map(|n| n as i64).unwrap_or(0)
}

fn offline(title: &str) -> Value {
    json!({"ok": false, "state": "offline", "title": title, "hint": "Open Spotifast on this PC"})
}

fn now_uncached() -> Value {
    let out = run_timeout(
        Command::new(bin("spotifast")).args(["now-playing", "--raw"]),
        Duration::from_secs(3),
    );
    let Ok(out) = out else {
        return offline("Spotifast isn't running");
    };
    if !out.status.success() {
        return offline("Spotifast isn't running");
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let parts: Vec<&str> = text.trim_end_matches('\n').split('\t').collect();
    if parts.len() < 12 {
        return offline("Spotifast returned an unexpected line");
    }
    let art = if art_host_ok(parts[9]) { parts[9] } else { "" };
    let art_path = if art.is_empty() {
        String::new()
    } else {
        format!("/art?u={}", urlencoding_min(art))
    };
    json!({
        "ok": true,
        "state": parts[0],
        "title": parts[1],
        "artists": parts[2],
        "album": parts[3],
        "position_ms": num(parts[4]),
        "duration_ms": num(parts[5]),
        "volume": num(parts[6]),
        "shuffle": parts[7] == "on",
        "repeat": parts[8],
        "art": art_path,
        "saved": matches!(parts[10], "yes" | "true" | "saved"),
        "device": parts[11],
    })
}

fn art_host_ok(url: &str) -> bool {
    crate::lyrics::art_host_ok(url)
}

fn urlencoding_min(raw: &str) -> String {
    let mut out = String::new();
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn fresh(slot: &crate::TimedBody, window: Duration) -> bool {
    slot.body.is_some() && slot.at.elapsed() < window
}

pub fn spotifast_now(app: &App) -> Value {
    let mut slot = app.now.lock().unwrap();
    loop {
        if fresh(&slot, Duration::from_millis(400)) {
            return slot.body.clone().unwrap();
        }
        if !slot.running {
            slot.running = true;
            break;
        }
        let wait = app.now_cv.wait_timeout(slot, Duration::from_secs(4));
        slot = wait.unwrap().0;
        if fresh(&slot, Duration::from_millis(400)) {
            return slot.body.clone().unwrap();
        }
        if slot.running {
            return slot.body.clone().unwrap_or_else(|| offline("Spotifast isn't running"));
        }
    }
    drop(slot);
    let body = now_uncached();
    let mut slot = app.now.lock().unwrap();
    slot.at = Instant::now();
    slot.body = Some(body.clone());
    slot.running = false;
    app.now_cv.notify_all();
    body
}

pub fn seek_limit(app: &App) -> i64 {
    let now = spotifast_now(app);
    let dur = now.get("duration_ms").and_then(Value::as_i64).unwrap_or(0);
    if now.get("ok") == Some(&Value::Bool(true)) && dur > 0 {
        (dur / 1000 + 2).max(1)
    } else {
        24 * 60 * 60
    }
}

pub fn seek_to(app: &App, seconds: i64) -> Result<(), String> {
    if seconds < 0 || seconds > seek_limit(app) {
        return Err("bad position".into());
    }
    let out = run_timeout(
        Command::new(bin("spotifast")).args(["seek-to", &seconds.to_string()]),
        Duration::from_secs(4),
    )?;
    if !out.status.success() {
        return Err("could not seek".into());
    }
    let mut slot = app.now.lock().unwrap();
    slot.at = Instant::now() - Duration::from_secs(10);
    Ok(())
}

pub fn pc_status(app: &App) -> Value {
    {
        let slot = app.pc_cache.lock().unwrap();
        if fresh(&slot, Duration::from_secs(1)) {
            return slot.body.clone().unwrap();
        }
    }
    let body = match run_timeout(Command::new(app.pc_sh()).arg("status"), Duration::from_secs(3)) {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
            json!({
                "ok": true,
                "sink": crate::audio::parse_volume(lines.first().copied().unwrap_or("")),
                "source": crate::audio::parse_volume(lines.get(1).copied().unwrap_or("")),
            })
        }
        _ => json!({"ok": false}),
    };
    let mut slot = app.pc_cache.lock().unwrap();
    slot.at = Instant::now();
    slot.body = Some(body.clone());
    Ok_body(body)
}

fn Ok_body(body: Value) -> Value {
    body
}

pub fn clear_pc(app: &App) {
    let mut slot = app.pc_cache.lock().unwrap();
    slot.at = Instant::now() - Duration::from_secs(10);
}

pub fn run_button(app: &App, item: &Value) -> Result<(), String> {
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    if kind == "spotifast" {
        let op = item.get("op").and_then(Value::as_str).unwrap_or("");
        if !OPS.contains(&op) {
            return Err("unknown Spotifast action".into());
        }
        let out = run_timeout(Command::new(bin("spotifast")).arg(op), Duration::from_secs(8))?;
        if !out.status.success() {
            return Err("action failed".into());
        }
    } else {
        let cmd = item.get("cmd").and_then(Value::as_str).unwrap_or("");
        let (argv, shell) = command_argv(app, cmd)?;
        let out = if shell {
            if !app.allow_shell() || argv.is_empty() {
                return Err("free-form commands are off".into());
            }
            let mut command = Command::new(bin("sh"));
            command.arg("-c").arg(&argv[0]);
            run_timeout(&mut command, Duration::from_secs(8))?
        } else {
            let mut command = Command::new(&argv[0]);
            command.args(&argv[1..]);
            run_timeout(&mut command, Duration::from_secs(8))?
        };
        if !out.status.success() {
            return Err("action failed".into());
        }
    }
    {
        let mut slot = app.now.lock().unwrap();
        slot.at = Instant::now() - Duration::from_secs(10);
    }
    clear_pc(app);
    Ok(())
}

pub fn finite_seconds(value: &Value) -> Result<i64, String> {
    let raw = value.get("seconds").ok_or("bad position")?;
    let n = match raw {
        Value::Number(num) => num.as_f64().ok_or("bad position")?,
        Value::String(text) => text.parse::<f64>().map_err(|_| "bad position".to_string())?,
        _ => return Err("bad position".into()),
    };
    if !n.is_finite() {
        return Err("bad position".into());
    }
    Ok(n as i64)
}

#[allow(dead_code)]
pub fn art_hosts() -> &'static [&'static str] {
    ART_HOSTS
}
