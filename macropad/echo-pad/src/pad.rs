use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::{mtime_ns, App};

pub const OPS: &[&str] = &[
    "play-pause",
    "previous",
    "next",
    "like",
    "volume-down",
    "volume-up",
    "mute",
    "shuffle",
    "repeat",
    "show",
];

const PC_SIMPLE: &[&str] = &[
    "mute",
    "unmute",
    "mute-toggle",
    "vol-down",
    "vol-up",
    "mic-mute",
    "mic-unmute",
    "mic-toggle",
    "status",
    "malvo",
];

pub fn icons() -> Value {
    json!({
        "vol-down": ["M11 5 6 9H3v6h3l5 4V5z", "M15.5 9.5a3.5 3.5 0 0 1 0 5"],
        "vol-up": ["M11 5 6 9H3v6h3l5 4V5z", "M16 8a5 5 0 0 1 0 8", "M19 5a8 8 0 0 1 0 14"],
        "mute": ["M11 5 6 9H3v6h3l5 4V5z", "M16 10l5 5", "M21 10l-5 5"],
        "unmute": ["M11 5 6 9H3v6h3l5 4V5z", "M16 8a5 5 0 0 1 0 8"],
        "mic": ["M12 3a3 3 0 0 0-3 3v6a3 3 0 0 0 6 0V6a3 3 0 0 0-3-3z", "M5 11a7 7 0 0 0 14 0", "M12 18v3"],
        "mic-off": ["M9 5a3 3 0 0 1 6 0v5", "M5 11a7 7 0 0 0 11 5", "M12 18v3", "M4 4l16 16"],
        "music": ["M9 18V6l12-2v12", "M6 21a3 3 0 1 0 0-6 3 3 0 0 0 0 6z", "M18 19a3 3 0 1 0 0-6 3 3 0 0 0 0 6z"],
        "chat": ["M5 6h14v9H8l-3 3V6z"],
        "globe": ["M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z", "M3 12h18", "M12 3c2.5 3 2.5 15 0 18", "M12 3c-2.5 3-2.5 15 0 18"],
        "folder": ["M3 7h6l2 2h10v9H3V7z"],
        "game": ["M6 10h12a4 4 0 0 1 4 4v1a3 3 0 0 1-3 3h-1l-2-2H8l-2 2H5a3 3 0 0 1-3-3v-1a4 4 0 0 1 4-4z", "M8 14v3", "M6.5 15.5h3"],
        "spark": ["M12 3l1.6 5.4L19 10l-5.4 1.6L12 17l-1.6-5.4L5 10l5.4-1.6L12 3z"],
        "play": ["M8 5v14l11-7L8 5z"],
        "pause": ["M8 5v14", "M16 5v14"],
        "prev": ["M6 6v12", "M18 6 8 12l10 6V6z"],
        "next": ["M18 6v12", "M6 6l10 6-10 6V6z"],
        "heart": ["M12 19s-7-4.4-7-9a4 4 0 0 1 7-2 4 4 0 0 1 7 2c0 4.6-7 9-7 9z"],
        "shuffle": ["M4 7h3l10 10h3", "M14 7h6v4", "M4 17h3l4-4"],
        "repeat": ["M17 2l3 3-3 3", "M4 12a6 6 0 0 1 6-6h10", "M7 22l-3-3 3-3", "M20 12a6 6 0 0 1-6 6H4"],
        "window": ["M4 5h16v14H4V5z", "M4 9h16"]
    })
}

fn id_ok(id: &str, max: usize) -> bool {
    !id.is_empty()
        && id.len() <= max
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn span(raw: &Value, key: &str) -> i64 {
    let n = raw.get(key).and_then(as_i64).unwrap_or(1);
    n.clamp(1, 3)
}

fn as_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.parse::<f64>().ok().map(|f| f as i64),
        _ => None,
    }
}

pub fn load_launch_allow(root: &Path) -> std::collections::HashSet<String> {
    let mut names = std::collections::HashSet::new();
    let text = fs::read_to_string(root.join("launch.allow")).unwrap_or_default();
    for line in text.lines() {
        let name = line.split('#').next().unwrap_or("").trim();
        if !name.is_empty() {
            names.insert(name.to_string());
        }
    }
    names
}

pub fn normalize_cmd(app: &App, cmd: &str) -> String {
    let cmd = cmd.trim();
    let prefix = format!("{} ", app.pc_sh().display());
    if let Some(rest) = cmd.strip_prefix(&prefix) {
        format!("{{pc}} {rest}")
    } else {
        cmd.to_string()
    }
}

pub fn command_argv(app: &App, cmd: &str) -> Result<(Vec<String>, bool), String> {
    let cmd = normalize_cmd(app, cmd);
    if cmd == "{pc}" || cmd.starts_with("{pc} ") {
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        if parts.len() == 2 && PC_SIMPLE.contains(&parts[1]) && parts[1] != "status" {
            return Ok((vec![app.pc_sh().display().to_string(), parts[1].to_string()], false));
        }
        if parts.len() == 3 && parts[1] == "launch" && load_launch_allow(&app.root).contains(parts[2]) {
            return Ok((
                vec![app.pc_sh().display().to_string(), "launch".into(), parts[2].to_string()],
                false,
            ));
        }
        return Err("unknown PC action".into());
    }
    if app.allow_shell() {
        if cmd.is_empty() || cmd.len() > 400 || cmd.contains('\n') || cmd.contains('\0') {
            return Err("shell command must be one line, up to 400 characters".into());
        }
        return Ok((vec![cmd], true));
    }
    Err("free-form commands are off".into())
}

pub fn normalize_button(app: &App, raw: &Value) -> Result<Value, String> {
    let raw = raw.as_object().ok_or("button must be an object")?;
    let has_cmd = raw.get("cmd").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    let has_op = raw.get("op").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
    let kind = raw
        .get("kind")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| if has_cmd && !has_op { "command".into() } else { "spotifast".into() });
    if kind != "spotifast" && kind != "command" {
        return Err("bad button kind".into());
    }
    let label = raw.get("label").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if label.is_empty() || label.chars().count() > 24 {
        return Err("button label must be 1-24 characters".into());
    }
    let bid = raw.get("id").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if !id_ok(&bid, 40) {
        return Err("bad button id".into());
    }
    let mut item = Map::new();
    item.insert("id".into(), json!(bid));
    item.insert("label".into(), json!(label));
    item.insert("kind".into(), json!(kind));
    item.insert("w".into(), json!(span(&Value::Object(raw.clone()), "w")));
    item.insert("h".into(), json!(span(&Value::Object(raw.clone()), "h")));
    let icon = raw.get("icon").and_then(Value::as_str).unwrap_or("").trim();
    if !icon.is_empty()
        && icon.len() <= 24
        && icon.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        item.insert("icon".into(), json!(icon));
    }
    if item["kind"] == "spotifast" {
        let op = raw.get("op").and_then(Value::as_str).unwrap_or("");
        if !OPS.contains(&op) {
            return Err("unknown Spotifast action".into());
        }
        item.insert("op".into(), json!(op));
    } else {
        let cmd = normalize_cmd(app, raw.get("cmd").and_then(Value::as_str).unwrap_or(""));
        command_argv(app, &cmd)?;
        item.insert("cmd".into(), json!(cmd));
    }
    Ok(Value::Object(item))
}

pub fn normalize_page(app: &App, raw: &Value, index: usize) -> Result<Value, String> {
    let raw = raw.as_object().ok_or("page must be an object")?;
    let fallback = format!("Page {}", index + 1);
    let mut name = raw.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if name.is_empty() {
        name = fallback.clone();
    }
    name = name.chars().take(20).collect();
    if name.is_empty() {
        name = fallback;
    }
    let pid = raw
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("page-{}", index + 1));
    if !id_ok(&pid, 40) {
        return Err("bad page id".into());
    }
    let buttons = raw.get("buttons").cloned().unwrap_or_else(|| json!([]));
    let buttons = buttons.as_array().ok_or("a page needs 0-24 buttons")?;
    if buttons.len() > 24 {
        return Err("a page needs 0-24 buttons".into());
    }
    let columns = raw.get("columns").and_then(as_i64).unwrap_or(4).clamp(2, 6);
    let mut clean = Vec::new();
    for button in buttons {
        clean.push(normalize_button(app, button)?);
    }
    Ok(json!({"id": pid, "name": name, "columns": columns, "buttons": clean}))
}

pub fn parse_pad(app: &App, data: &Value) -> Result<Value, String> {
    let data = data.as_object().ok_or("pad must be an object")?;
    let raw_pages = if let Some(pages) = data.get("pages") {
        pages.clone()
    } else if data.get("buttons").and_then(Value::as_array).is_some() {
        json!([{
            "id": "main",
            "name": "Main",
            "columns": data.get("columns").cloned().unwrap_or(json!(4)),
            "buttons": data.get("buttons").cloned().unwrap_or(json!([]))
        }])
    } else {
        return Err("need 1-8 pages".into());
    };
    let raw_pages = raw_pages.as_array().ok_or("need 1-8 pages")?;
    if raw_pages.is_empty() || raw_pages.len() > 8 {
        return Err("need 1-8 pages".into());
    }
    let mut pages = Vec::new();
    for (i, page) in raw_pages.iter().enumerate() {
        pages.push(normalize_page(app, page, i)?);
    }
    let mut ids = Vec::new();
    for page in &pages {
        for button in page["buttons"].as_array().unwrap_or(&Vec::new()) {
            ids.push(button["id"].as_str().unwrap_or("").to_string());
        }
    }
    if ids.len() != ids.iter().collect::<std::collections::HashSet<_>>().len() {
        return Err("button ids must be unique".into());
    }
    let pids: Vec<&str> = pages.iter().filter_map(|p| p["id"].as_str()).collect();
    if pids.len() != pids.iter().collect::<std::collections::HashSet<_>>().len() {
        return Err("page ids must be unique".into());
    }
    let title = data
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Spotifast")
        .chars()
        .take(40)
        .collect::<String>();
    let title = if title.is_empty() { "Spotifast".into() } else { title };
    Ok(json!({"title": title, "pages": pages}))
}

pub fn pad_version(path: &Path) -> String {
    match fs::metadata(path) {
        Ok(meta) => {
            let ns = mtime_ns(path).unwrap_or(0);
            format!("{ns}:{}", meta.len())
        }
        Err(_) => "0".into(),
    }
}

pub fn load_pad(app: &App) -> Result<Value, String> {
    let mtime = mtime_ns(&app.pad_path).ok_or("pad.json is missing")?;
    {
        let cache = app.pad_cache.lock().unwrap();
        if cache.mtime == Some(mtime) {
            if let Some(pad) = &cache.pad {
                return Ok(pad.clone());
            }
        }
    }
    let text = fs::read_to_string(&app.pad_path).map_err(|_| "pad.json is missing".to_string())?;
    let data: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let pad = parse_pad(app, &data)?;
    let mut cache = app.pad_cache.lock().unwrap();
    cache.mtime = Some(mtime);
    cache.pad = Some(pad.clone());
    Ok(pad)
}

pub fn public_pad(app: &App) -> Result<(Value, String), String> {
    let pad = load_pad(app)?;
    let body = json!({
        "title": pad["title"],
        "pages": pad["pages"],
        "version": pad_version(&app.pad_path),
    });
    let raw = crate::util::sorted_compact(&body);
    let etag = format!("\"{}\"", crate::util::sha256_20(raw.as_bytes()));
    Ok((body, etag))
}

pub fn all_buttons(pad: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    for page in pad["pages"].as_array().unwrap_or(&Vec::new()) {
        for button in page["buttons"].as_array().unwrap_or(&Vec::new()) {
            out.push(button.clone());
        }
    }
    out
}

#[derive(Debug)]
pub enum SaveError {
    Bad(String),
    Conflict(String),
}

pub fn save_pad(app: &App, payload: &Value) -> Result<Value, SaveError> {
    if !payload.is_object() {
        return Err(SaveError::Bad("pad must be an object".into()));
    }
    let expected = payload.get("version");
    let clean = parse_pad(app, payload).map_err(SaveError::Bad)?;
    let text = serde_json::to_string_pretty(&clean).map_err(|e| SaveError::Bad(e.to_string()))? + "\n";
    let _guard = app.pad_cache.lock().unwrap();
    if let Some(expected) = expected {
        if !expected.is_null() && expected.as_str() != Some("") {
            let got = match expected {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            if got != pad_version(&app.pad_path) {
                return Err(SaveError::Conflict("the pad was changed somewhere else".into()));
            }
        }
    }
    let parent = app.pad_path.parent().unwrap_or_else(|| Path::new("."));
    let tmp_name = parent.join(format!(".pad-{}.tmp", std::process::id()));
    let write = (|| -> Result<(), String> {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o644)
            .open(&tmp_name)
            .map_err(|e| e.to_string())?;
        file.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        fs::rename(&tmp_name, &app.pad_path).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if write.is_err() {
        let _ = fs::remove_file(&tmp_name);
    }
    write.map_err(SaveError::Bad)?;
    drop(_guard);
    {
        let mut cache = app.pad_cache.lock().unwrap();
        cache.mtime = None;
        cache.pad = None;
    }
    Ok(clean)
}

pub fn catalog(app: &App) -> Value {
    let mut actions = vec![
        json!({"label": "Play or pause", "kind": "spotifast", "op": "play-pause", "icon": "play"}),
        json!({"label": "Previous song", "kind": "spotifast", "op": "previous", "icon": "prev"}),
        json!({"label": "Next song", "kind": "spotifast", "op": "next", "icon": "next"}),
        json!({"label": "Like this song", "kind": "spotifast", "op": "like", "icon": "heart"}),
        json!({"label": "Spotify volume down", "kind": "spotifast", "op": "volume-down", "icon": "vol-down"}),
        json!({"label": "Spotify volume up", "kind": "spotifast", "op": "volume-up", "icon": "vol-up"}),
        json!({"label": "Spotify mute", "kind": "spotifast", "op": "mute", "icon": "mute"}),
        json!({"label": "Shuffle", "kind": "spotifast", "op": "shuffle", "icon": "shuffle"}),
        json!({"label": "Repeat", "kind": "spotifast", "op": "repeat", "icon": "repeat"}),
        json!({"label": "Show Spotifast", "kind": "spotifast", "op": "show", "icon": "window"}),
        json!({"label": "Mute the computer", "kind": "command", "cmd": "{pc} mute", "icon": "mute"}),
        json!({"label": "Unmute the computer", "kind": "command", "cmd": "{pc} unmute", "icon": "unmute"}),
        json!({"label": "Toggle computer mute", "kind": "command", "cmd": "{pc} mute-toggle", "icon": "mute"}),
        json!({"label": "Computer volume down", "kind": "command", "cmd": "{pc} vol-down", "icon": "vol-down"}),
        json!({"label": "Computer volume up", "kind": "command", "cmd": "{pc} vol-up", "icon": "vol-up"}),
        json!({"label": "Mute the microphone", "kind": "command", "cmd": "{pc} mic-mute", "icon": "mic-off"}),
        json!({"label": "Unmute the microphone", "kind": "command", "cmd": "{pc} mic-unmute", "icon": "mic"}),
        json!({"label": "Toggle microphone", "kind": "command", "cmd": "{pc} mic-toggle", "icon": "mic"}),
    ];
    let allowed = load_launch_allow(&app.root);
    let launches = [
        ("Open Spotifast", "{pc} launch spotifast", "music"),
        ("Open Discord", "{pc} launch com.discordapp.Discord", "chat"),
        ("Open Helium", "{pc} launch helium", "globe"),
        ("Open Files", "{pc} launch org.kde.dolphin", "folder"),
        ("Open Horizon", "{pc} launch horizon", "game"),
        ("Open Hermes", "{pc} launch hermes", "spark"),
    ];
    for (label, cmd, icon) in launches {
        let name = cmd.rsplit(' ').next().unwrap_or("");
        if allowed.contains(name) {
            actions.push(json!({"label": label, "kind": "command", "cmd": cmd, "icon": icon}));
        }
    }
    json!({"icons": icons(), "actions": actions, "shell": app.allow_shell()})
}


