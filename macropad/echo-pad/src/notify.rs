use std::collections::VecDeque;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::util::bin;

const NOTE_TTL: f64 = 6.0;
const HISTORY: usize = 40;

fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn dbus_string(line: &str) -> Option<String> {
    let stripped = line.trim();
    let raw = stripped.strip_prefix("string \"")?;
    let raw = raw.strip_suffix('"').unwrap_or(raw);
    Some(raw.replace("\\\"", "\"").replace("\\\\", "\\"))
}

pub fn clean_note(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in text.chars() {
        if ch == '<' {
            in_tag = true;
            continue;
        }
        if ch == '>' && in_tag {
            in_tag = false;
            continue;
        }
        if !in_tag {
            out.push(ch);
        }
    }
    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(limit).collect()
}

#[derive(Default)]
pub struct NotifyParser {
    in_call: bool,
    count: usize,
    app: String,
    summary: String,
    body: String,
}

impl NotifyParser {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn feed(&mut self, line: &str) -> Option<Value> {
        if line.contains("method call") && line.contains("member=Notify") {
            self.reset();
            self.in_call = true;
            return None;
        }
        if !self.in_call {
            return None;
        }
        if line.trim().starts_with("array [") {
            let note = self.finish();
            self.reset();
            return note;
        }
        let value = dbus_string(line)?;
        self.count += 1;
        if self.count == 1 {
            self.app = value;
        } else if self.count == 3 {
            self.summary = value;
        } else if self.count == 4 {
            self.body = value;
        }
        None
    }

    fn finish(&self) -> Option<Value> {
        let summary = clean_note(&self.summary, 80);
        let body = clean_note(&self.body, 140);
        if summary.is_empty() && body.is_empty() {
            return None;
        }
        let app = clean_note(&self.app, 40);
        Some(json!({
            "app": if app.is_empty() { "PC".into() } else { app },
            "summary": summary,
            "body": body,
        }))
    }
}

pub(crate) struct NoteState {
    pub(crate) notes: VecDeque<Value>,
    next_id: i64,
}

#[derive(Clone)]
pub struct NotificationHub {
    pub(crate) inner: Arc<Mutex<NoteState>>,
}

impl NotificationHub {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(NoteState { notes: VecDeque::new(), next_id: 1 })),
        }
    }

    pub fn add(&self, mut note: Value) -> Value {
        let mut state = self.inner.lock().unwrap();
        let id = state.next_id;
        state.next_id += 1;
        let now = now_secs();
        if let Some(obj) = note.as_object_mut() {
            obj.insert("id".into(), json!(id));
            obj.insert("at".into(), json!(now));
            obj.insert("until".into(), json!(now + NOTE_TTL));
        }
        state.notes.push_back(note.clone());
        while state.notes.len() > HISTORY {
            state.notes.pop_front();
        }
        note
    }

    pub fn history(&self) -> Vec<Value> {
        let state = self.inner.lock().unwrap();
        state.notes.iter().rev().cloned().collect()
    }

    pub fn banner(&self) -> Option<Value> {
        let now = now_secs();
        let state = self.inner.lock().unwrap();
        state.notes.iter().rev().find(|note| note["until"].as_f64().unwrap_or(0.0) > now).cloned()
    }

    pub fn remove(&self, note_id: &Value) -> Result<(), String> {
        let mut state = self.inner.lock().unwrap();
        if note_id.as_str() == Some("all") {
            state.notes.clear();
            return Ok(());
        }
        let target = note_id.as_i64().or_else(|| note_id.as_u64().map(|n| n as i64)).ok_or("bad notification")?;
        state.notes.retain(|note| note["id"].as_i64() != Some(target));
        Ok(())
    }

    pub fn start(&self) {
        let hub = self.clone();
        std::thread::Builder::new()
            .name("echo-pad-notify".into())
            .spawn(move || hub.run())
            .ok();
    }

    fn run(&self) {
        loop {
            let child = Command::new(bin("dbus-monitor"))
                .args(["--session", "interface=org.freedesktop.Notifications,member=Notify"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            let Ok(mut child) = child else {
                std::thread::sleep(std::time::Duration::from_secs(2));
                continue;
            };
            let Some(stdout) = child.stdout.take() else {
                std::thread::sleep(std::time::Duration::from_secs(2));
                continue;
            };
            let reader = std::io::BufReader::new(stdout);
            let mut parser = NotifyParser::default();
            for line in std::io::BufRead::lines(reader) {
                let Ok(line) = line else { break };
                if let Some(note) = parser.feed(&line) {
                    self.add(note);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }
}
