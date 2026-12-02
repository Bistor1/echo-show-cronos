use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::util::{bin, run_timeout};

pub const FAIL_TTL: Duration = Duration::from_secs(45);
pub const MISS_TTL: Duration = Duration::from_secs(6 * 3600);
pub const HIT_TTL: Duration = Duration::from_secs(24 * 3600);
const CACHE_MAX: usize = 48;

pub type LyricKey = (String, String, String, i64);

pub struct LyricHit {
    pub until: Instant,
    pub body: Value,
}

pub fn lrc_lines(text: &str) -> Vec<Value> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let raw = raw.trim();
        if !raw.starts_with('[') {
            continue;
        }
        // One line often carries several stamps: [00:12.00][00:15.50]Line
        let mut rest = raw;
        let mut stamps = Vec::new();
        while rest.starts_with('[') {
            let Some((stamp, after)) = rest.split_once(']') else { break };
            let bits: Vec<&str> = stamp[1..].split(':').collect();
            if bits.len() < 2 {
                break;
            }
            let Ok(mins) = bits[0].parse::<f64>() else { break };
            let Ok(sec) = bits[1].parse::<f64>() else { break };
            stamps.push(((mins * 60.0 + sec) * 1000.0) as i64);
            rest = after;
        }
        let text = rest.trim();
        if text.is_empty() {
            continue;
        }
        for at_ms in stamps {
            lines.push(json!({"at_ms": at_ms, "text": text}));
        }
    }
    lines.sort_by_key(|row| row["at_ms"].as_i64().unwrap_or(0));
    lines
}

pub fn fetch_lyrics(
    cache: &std::sync::Mutex<HashMap<LyricKey, LyricHit>>,
    title: &str,
    artists: &str,
    album: &str,
    duration_ms: i64,
    enabled: bool,
    fetch: &mut dyn FnMut(&str, &[(&str, &str)]) -> Result<Value, String>,
) -> Value {
    let title = title.trim();
    let artists = artists.trim();
    let album = album.trim();
    if !enabled {
        return json!({"ok": false, "title": title, "lines": [], "plain": "", "disabled": true});
    }
    let duration_s = (duration_ms.max(0) / 1000) as i64;
    let key = (title.to_lowercase(), artists.to_lowercase(), album.to_lowercase(), duration_s);
    let empty = json!({"ok": false, "title": title, "lines": [], "plain": ""});
    if title.is_empty() {
        return empty;
    }
    if let Some(hit) = cache.lock().unwrap().get(&key) {
        if hit.until > Instant::now() {
            return hit.body.clone();
        }
    }
    let mut body = empty.clone();
    let mut net_fail = false;
    let duration_text = duration_s.to_string();
    let artist_name = artists.split(',').next().unwrap_or("").trim().to_string();
    let got = match fetch(
        "https://lrclib.net/api/get",
        &[
            ("track_name", title),
            ("artist_name", artist_name.as_str()),
            ("album_name", album),
            ("duration", duration_text.as_str()),
        ],
    ) {
        Ok(value) => Some(value),
        Err(_) => {
            net_fail = true;
            None
        }
    };
    let mut got = got.filter(|item| item.get("syncedLyrics").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) || item.get("plainLyrics").and_then(Value::as_str).is_some_and(|s| !s.is_empty()));
    if got.is_none() {
        match fetch("https://lrclib.net/api/search", &[("track_name", title)]) {
            Ok(found) => {
                net_fail = false;
                got = pick_search(title, artists, duration_s, &found);
            }
            Err(_) => {
                net_fail = true;
            }
        }
    }
    if let Some(got) = got.as_ref() {
        let mut lines = lrc_lines(got.get("syncedLyrics").and_then(Value::as_str).unwrap_or(""));
        let mut plain = got.get("plainLyrics").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if !lines.is_empty() || !plain.is_empty() {
            let last = lines.last().and_then(|row| row["at_ms"].as_i64()).unwrap_or(0);
            let source_ms = got
                .get("duration")
                .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
                .unwrap_or(0.0) as i64
                * 1000;
            // A short synced set is the wrong song. Do not keep its plain text either.
            if !lines.is_empty() && source_ms > 0 && last < source_ms / 2 {
                lines.clear();
                plain.clear();
            }
            if !lines.is_empty() || !plain.is_empty() {
                body = json!({"ok": true, "title": title, "lines": lines, "plain": plain, "source_ms": source_ms});
            }
        }
    }
    let ttl = if body["ok"] == true {
        HIT_TTL
    } else if net_fail {
        FAIL_TTL
    } else {
        MISS_TTL
    };
    let mut map = cache.lock().unwrap();
    map.insert(key, LyricHit { until: Instant::now() + ttl, body: body.clone() });
    if map.len() > CACHE_MAX {
        let mut keys: Vec<LyricKey> = map.keys().cloned().collect();
        keys.sort_by_key(|k| map.get(k).map(|h| h.until).unwrap_or(Instant::now()));
        let drop_n = map.len() - CACHE_MAX;
        for key in keys.into_iter().take(drop_n) {
            map.remove(&key);
        }
    }
    body
}

fn pick_search(title: &str, artists: &str, duration_s: i64, found: &Value) -> Option<Value> {
    let artist_bits: Vec<String> = artists
        .replace(',', " ")
        .split_whitespace()
        .map(|part| part.trim().to_lowercase())
        .filter(|part| part.chars().count() > 2)
        .collect();
    let mut best = None;
    let mut best_score = -1i64;
    for item in found.as_array().into_iter().flatten() {
        let artist = item.get("artistName").and_then(Value::as_str).unwrap_or("").to_lowercase();
        if !artist_bits.is_empty() && !artist_bits.iter().any(|bit| artist.contains(bit)) {
            continue;
        }
        let item_dur = item.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let delta = (item_dur - duration_s as f64).abs();
        if duration_s > 0 && delta > 8.0 {
            continue;
        }
        let mut score = 0i64;
        if item.get("syncedLyrics").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
            score += 20;
        } else if item.get("plainLyrics").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
            score += 5;
        }
        if delta <= 3.0 {
            score += 40;
        } else if delta <= 8.0 {
            score += 15;
        }
        score += 12 * artist_bits.iter().filter(|bit| artist.contains(bit.as_str())).count() as i64;
        if item.get("trackName").and_then(Value::as_str).unwrap_or("").eq_ignore_ascii_case(title) {
            score += 25;
        }
        if score > best_score {
            best = Some(item.clone());
            best_score = score;
        }
    }
    if best_score >= 40 { best } else { None }
}

pub fn lrclib(url: &str, query: &[(&str, &str)]) -> Result<Value, String> {
    let mut full = String::from(url);
    full.push('?');
    for (i, (k, v)) in query.iter().enumerate() {
        if i > 0 {
            full.push('&');
        }
        full.push_str(&urlencoding_min(k));
        full.push('=');
        full.push_str(&urlencoding_min(v));
    }
    let out = run_timeout(
        std::process::Command::new(bin("curl")).args([
            "-fsS",
            "--max-time",
            "4",
            "-A",
            "EchoPad/1.0 (local desk pad)",
            &full,
        ]),
        Duration::from_secs(5),
    )?;
    if !out.status.success() {
        return Err(format!("lyrics lookup failed ({})", out.status));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())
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

pub const ART_HOSTS: &[&str] = &[
    "i.scdn.co",
    "mosaic.scdn.co",
    "image-cdn-ak.spotifycdn.com",
    "image-cdn-fa.spotifycdn.com",
];

pub fn art_host_ok(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.split('@').next_back().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    ART_HOSTS.contains(&host)
}
