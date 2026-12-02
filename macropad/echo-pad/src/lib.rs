//! Echo Show desk pad. Localhost only; the Show reaches it over adb reverse.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU16;
use std::sync::{Condvar, Mutex};
use std::time::{Instant, SystemTime};

pub mod actions;
pub mod audio;
pub mod discord;
pub mod http;
pub mod lyrics;
pub mod notify;
pub mod pad;
pub mod util;

#[cfg(test)]
mod tests;

pub struct PadCache {
    pub mtime: Option<i64>,
    pub pad: Option<serde_json::Value>,
}

pub struct TimedBody {
    pub at: Instant,
    pub body: Option<serde_json::Value>,
    pub running: bool,
}

pub struct ArtHit {
    pub at: Instant,
    pub data: Vec<u8>,
    pub ctype: String,
}

pub struct App {
    pub root: PathBuf,
    pub pad_path: PathBuf,
    pub token_path: PathBuf,
    pub token: String,
    pub port: AtomicU16,
    pub lyrics_on: bool,
    pub pad_cache: Mutex<PadCache>,
    pub now: Mutex<TimedBody>,
    pub now_cv: Condvar,
    pub lyric_cache: Mutex<HashMap<lyrics::LyricKey, lyrics::LyricHit>>,
    pub art_cache: Mutex<HashMap<String, ArtHit>>,
    pub pc_cache: Mutex<TimedBody>,
    pub notes: notify::NotificationHub,
    pub calls: discord::CallHub,
}

impl App {
    pub fn boot() -> Result<Self, String> {
        let root = std::env::var_os("ECHO_PAD_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let token_path = std::env::var_os("ECHO_PAD_TOKEN_PATH")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("token"));
        let token = util::load_token(&token_path, std::env::var("ECHO_PAD_TOKEN").ok().as_deref())?;
        let port = std::env::var("ECHO_PAD_PORT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(8765);
        Ok(Self::new(root, token_path, token, port))
    }

    pub fn for_test(root: PathBuf, token: String) -> Self {
        let token_path = root.join("token");
        Self::new(root, token_path, token, 0)
    }

    fn new(root: PathBuf, token_path: PathBuf, token: String, port: u16) -> Self {
        let lyrics_on = std::env::var("ECHO_PAD_LYRICS").ok().as_deref() != Some("0");
        Self {
            pad_path: root.join("pad.json"),
            root,
            token_path,
            token,
            port: AtomicU16::new(port),
            lyrics_on,
            pad_cache: Mutex::new(PadCache { mtime: None, pad: None }),
            now: Mutex::new(TimedBody { at: Instant::now(), body: None, running: false }),
            now_cv: Condvar::new(),
            lyric_cache: Mutex::new(HashMap::new()),
            art_cache: Mutex::new(HashMap::new()),
            pc_cache: Mutex::new(TimedBody { at: Instant::now(), body: None, running: false }),
            notes: notify::NotificationHub::new(),
            calls: discord::CallHub::new(),
        }
    }

    pub fn port(&self) -> u16 {
        self.port.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn allow_shell(&self) -> bool {
        std::env::var("ECHO_PAD_ALLOW_SHELL").ok().as_deref() == Some("1")
            || self.root.join("allow-shell").is_file()
    }

    pub fn pc_sh(&self) -> PathBuf {
        self.root.join("pc.sh")
    }
}

pub fn run() -> Result<(), String> {
    let app = std::sync::Arc::new(App::boot()?);
    if util::which("spotifast").is_none() {
        eprintln!("warning: spotifast is not on PATH; the pad will show it as not running");
    }
    if audio::ensure_pad_sink() {
        eprintln!("echo pad speaker sink is available");
    }
    app.notes.start();
    app.calls.start(app.root.clone());
    let port = app.port();
    eprintln!("echo pad on http://127.0.0.1:{port}/edit");
    http::serve(app).map_err(|err| err.to_string())
}

pub fn mtime_ns(path: &Path) -> Option<i64> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let ns = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos();
    i64::try_from(ns).ok()
}
