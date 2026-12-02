use std::process::Command;
use std::time::Duration;

use serde_json::{json, Value};

use crate::util::{bin, run_timeout};

pub const PAD_SINK_NAME: &str = "Echo_Pad";
pub const PAD_NODE: &str = "echo_pad";

pub fn parse_wpctl_devices(text: &str) -> Value {
    let mut sinks = Vec::new();
    let mut sources = Vec::new();
    let mut section = "";
    for raw in text.lines() {
        if raw.contains("Sinks:") && !raw.contains("Sources:") {
            section = "sink";
            continue;
        }
        if raw.contains("Sources:") {
            section = "source";
            continue;
        }
        if ["Filters:", "Streams:", "Devices:", "Settings"]
            .iter()
            .any(|label| raw.contains(label))
        {
            section = "";
            continue;
        }
        if section != "sink" && section != "source" {
            continue;
        }
        let Some(item) = parse_device_line(raw) else {
            continue;
        };
        if section == "sink" {
            sinks.push(item);
        } else {
            sources.push(item);
        }
    }
    json!({"ok": true, "sinks": sinks, "sources": sources})
}

fn parse_device_line(raw: &str) -> Option<Value> {
    let vol_at = raw.rfind("[vol:")?;
    let left = raw[..vol_at].trim_end();
    let bracket = raw[vol_at..].trim();
    if !bracket.starts_with("[vol:") || !bracket.ends_with(']') {
        return None;
    }
    let inner = bracket.trim_start_matches("[vol:").trim_end_matches(']').trim();
    let mut parts = inner.split_whitespace();
    let volume: f64 = parts.next()?.parse().ok()?;
    let muted = parts.next() == Some("MUTED");
    let star = left.contains('*');
    let cleaned: String = left.chars().filter(|c| !matches!(c, '│' | '├' | '└' | '─' | '*')).collect();
    let cleaned = cleaned.trim();
    let (id, name) = cleaned.split_once('.')?;
    let id = id.trim();
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    Some(json!({
        "id": id,
        "name": name,
        "default": star,
        "volume": volume,
        "muted": muted,
        "pad": name == PAD_SINK_NAME || name == PAD_NODE,
    }))
}

pub fn audio_devices() -> Result<Value, String> {
    let out = run_timeout(
        Command::new(bin("wpctl")).arg("status"),
        Duration::from_secs(3),
    )?;
    if !out.status.success() {
        return Err("wpctl status failed".into());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(parse_wpctl_devices(&text))
}

pub fn ensure_pad_sink() -> bool {
    let devices = match audio_devices() {
        Ok(v) => v,
        Err(_) => return false,
    };
    if devices["sinks"]
        .as_array()
        .is_some_and(|items| items.iter().any(|item| item["pad"] == true))
    {
        return true;
    }
    let out = run_timeout(
        Command::new(bin("pactl")).args([
            "load-module",
            "module-null-sink",
            "sink_name=echo_pad",
            "sink_properties=device.description=Echo_Pad",
        ]),
        Duration::from_secs(4),
    );
    matches!(out, Ok(output) if output.status.success())
}

pub fn set_audio_default(kind: &str, node_id: &str) -> Result<(), String> {
    if kind != "sink" && kind != "source" {
        return Err("bad audio kind".into());
    }
    if node_id.is_empty() || node_id.len() > 6 || !node_id.chars().all(|c| c.is_ascii_digit()) {
        return Err("bad audio device".into());
    }
    let out = run_timeout(
        Command::new(bin("wpctl")).args(["set-default", node_id]),
        Duration::from_secs(3),
    )?;
    if out.status.success() {
        Ok(())
    } else {
        Err("could not set the audio device".into())
    }
}

pub fn show_serial(root: &std::path::Path) -> Result<String, String> {
    let text = std::fs::read_to_string(root.join("device.env")).map_err(|_| "no show serial".to_string())?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("SERIAL=") {
            let serial = rest.trim().trim_matches(|c| c == '"' || c == '\'');
            if !serial.is_empty() && serial.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Ok(serial.to_string());
            }
        }
    }
    Err("no show serial".into())
}

pub fn show_volume(root: &std::path::Path, direction: &str) -> Result<(), String> {
    let key = match direction {
        "up" => "24",
        "down" => "25",
        _ => return Err("bad direction".into()),
    };
    let serial = show_serial(root)?;
    let out = run_timeout(
        Command::new(bin("adb")).args(["-s", &serial, "shell", "input", "keyevent", key]),
        Duration::from_secs(4),
    )?;
    if out.status.success() {
        Ok(())
    } else {
        Err("could not change the Show volume".into())
    }
}

const LAUNCHER: &str = "com.android.launcher3/com.android.launcher3.uioverrides.QuickstepLauncher";
const KIOSK: &str = "uk.nktnet.webviewkiosk/.HomeActivity";

fn adb_shell(root: &std::path::Path, args: &[&str]) -> Result<(), String> {
    let serial = show_serial(root)?;
    let mut cmd = Command::new(bin("adb"));
    cmd.arg("-s").arg(&serial).arg("shell");
    cmd.args(args);
    let out = run_timeout(&mut cmd, Duration::from_secs(6))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Leave the pad in the background and show Lineage, or bring the pad back.
/// A hold file tells attach.sh not to steal focus while Lineage is in front.
pub fn lineage_switch(root: &std::path::Path, action: &str) -> Result<(), String> {
    let hold = root.join("lineage.hold");
    match action {
        "leave" => {
            if let Some(parent) = hold.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&hold, "1\n").map_err(|e| e.to_string())?;
            let _ = adb_shell(root, &["settings", "delete", "global", "policy_control"]);
            if let Err(err) = adb_shell(root, &["am", "start", "-n", LAUNCHER]) {
                let _ = std::fs::remove_file(&hold);
                return Err(if err.is_empty() { "could not open Lineage".into() } else { err });
            }
            Ok(())
        }
        "return" => {
            let _ = std::fs::remove_file(&hold);
            let _ = adb_shell(root, &["settings", "put", "global", "policy_control", "immersive.full=*"]);
            adb_shell(root, &["am", "start", "-n", KIOSK]).map_err(|err| {
                if err.is_empty() { "could not open the pad".into() } else { err }
            })
        }
        _ => Err("bad lineage action".into()),
    }
}

pub fn parse_volume(line: &str) -> Value {
    let muted = line.contains("MUTED");
    let bits: Vec<&str> = line.split_whitespace().collect();
    let vol = bits.get(1).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
    json!({"volume": vol, "percent": (vol * 100.0).round() as i64, "muted": muted})
}

pub fn chosen_is_pad(devices: &Value, id: &str) -> bool {
    devices["sinks"].as_array().is_some_and(|items| {
        items.iter().any(|item| item["id"].as_str() == Some(id) && item["pad"] == true)
    })
}
