//! Discord call state for the pad.
//!
//! The desktop client speaks local RPC on a unix socket. Flatpak Discord puts
//! that socket under `$XDG_RUNTIME_DIR/app/com.discordapp.Discord/`, not in the
//! runtime directory root. Voice read and write need a one-time Authorize
//! prompt. The token is Discord's RPC access token, stored mode 0600, and is
//! never logged. `/tmp` is not searched: a planted socket there could collect it.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::util::{self, bin, run_timeout};

const CLIENT_ID: &str = "207646673902501888";
const SCOPES_WRITE: &[&str] = &["rpc", "rpc.voice.read", "rpc.voice.write"];
const SCOPES_READ: &[&str] = &["rpc", "rpc.voice.read"];
const MAX_FRAME: usize = 1 << 20;
const MAX_MEMBERS: usize = 12;
const SPEAK_FOR: Duration = Duration::from_secs(3);
const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;
const OP_PING: u32 = 3;
const OP_PONG: u32 = 4;
const SOL_SOCKET: i32 = 1;
const SO_PEERCRED: i32 = 17;

extern "C" {
    fn getsockopt(
        sockfd: i32,
        level: i32,
        optname: i32,
        optval: *mut std::ffi::c_void,
        optlen: *mut u32,
    ) -> i32;
}

#[repr(C)]
struct Ucred {
    pid: i32,
    uid: u32,
    gid: u32,
}

#[derive(Clone)]
pub struct CallHub {
    inner: Arc<HubInner>,
}

struct HubInner {
    snap: Mutex<Value>,
    tx: Mutex<Option<SyncSender<Job>>>,
}

enum Job {
    Auth,
    Mute(Sender<Result<(), String>>),
    Deafen(Sender<Result<(), String>>),
    Leave(Sender<Result<(), String>>),
}

pub struct Member {
    pub id: String,
    pub name: String,
    pub self_user: bool,
    pub speaking: bool,
    pub mute: bool,
    pub deaf: bool,
}

pub struct Session {
    pub self_id: String,
    pub self_name: String,
    pub channel_id: String,
    pub channel_name: String,
    pub guild_name: String,
    pub members: Vec<Member>,
    pub speaking: HashMap<String, Instant>,
    pub mute: bool,
    pub deaf: bool,
    pub started: Option<Instant>,
    pub write_ok: bool,
    pub leave_ok: bool,
    pub control: &'static str,
}

impl CallHub {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(HubInner {
                snap: Mutex::new(idle_snapshot("Discord isn't running")),
                tx: Mutex::new(None),
            }),
        }
    }

    pub fn snapshot(&self) -> Value {
        self.inner.snap.lock().unwrap().clone()
    }

    pub fn start(&self, root: PathBuf) {
        let (tx, rx) = mpsc::sync_channel(8);
        *self.inner.tx.lock().unwrap() = Some(tx);
        let hub = self.clone();
        let _ = std::thread::Builder::new()
            .name("echo-pad-discord".into())
            .spawn(move || hub.run(root, rx));
    }

    pub fn ask(&self, op: &str) -> Result<Value, String> {
        let tx = self.inner.tx.lock().unwrap().clone().ok_or_else(|| "discord control is not running".to_string())?;
        match op {
            "auth" => {
                tx.try_send(Job::Auth).map_err(|_| "discord control is busy".to_string())?;
                Ok(json!({"ok": true, "waiting": true}))
            }
            "mute" | "deafen" | "leave" => {
                let (reply_tx, reply_rx) = mpsc::channel();
                let job = match op {
                    "mute" => Job::Mute(reply_tx),
                    "deafen" => Job::Deafen(reply_tx),
                    _ => Job::Leave(reply_tx),
                };
                tx.try_send(job).map_err(|_| "discord control is busy".to_string())?;
                match reply_rx.recv_timeout(Duration::from_secs(8)) {
                    Ok(Ok(())) => Ok(self.snapshot()),
                    Ok(Err(msg)) => Err(msg),
                    Err(_) => Err("discord did not answer".into()),
                }
            }
            _ => Err("bad call action".into()),
        }
    }

    fn publish(&self, body: Value) {
        *self.inner.snap.lock().unwrap() = body;
    }

    fn run(&self, root: PathBuf, rx: Receiver<Job>) {
        let mut want_auth = false;
        loop {
            let socket = find_socket();
            let token = load_token(&token_path(&root));
            if socket.is_none() {
                self.publish(idle_snapshot("Discord isn't running"));
                want_auth = drain_while_down(&rx, want_auth);
                continue;
            }
            if token.is_none() {
                self.publish(needs_auth_snapshot());
                match rx.recv_timeout(Duration::from_secs(1)) {
                    Ok(Job::Auth) => want_auth = true,
                    Ok(Job::Mute(tx) | Job::Deafen(tx) | Job::Leave(tx)) => {
                        let _ = tx.send(Err("approve Discord first".into()));
                    }
                    Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {}
                }
                if want_auth {
                    match authorize(&root) {
                        Ok(()) => want_auth = false,
                        Err(msg) => {
                            let shown = if msg.contains("closed the connection") || msg.contains("did not answer") {
                                "Discord is open, but its call socket is not ready. Wait until Discord finishes loading, then tap Approve."
                            } else {
                                msg.as_str()
                            };
                            self.publish(needs_auth_reason(shown));
                            std::thread::sleep(Duration::from_secs(2));
                        }
                    }
                }
                continue;
            }
            match session_loop(self, &root, &rx) {
                Ok(()) => {}
                Err(SessionEnd::Auth) => {
                    let _ = std::fs::remove_file(token_path(&root));
                    self.publish(needs_auth_reason("Discord rejected the approval. Tap Discord and approve again."));
                }
                Err(SessionEnd::Down(msg)) => {
                    self.publish(idle_snapshot(&msg));
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
        }
    }
}

enum SessionEnd {
    Auth,
    Down(String),
}

fn drain_while_down(rx: &Receiver<Job>, mut want_auth: bool) -> bool {
    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(Job::Auth) => want_auth = true,
        Ok(Job::Mute(tx) | Job::Deafen(tx) | Job::Leave(tx)) => {
            let _ = tx.send(Err("Discord isn't running".into()));
        }
        Err(_) => {}
    }
    want_auth
}

fn session_loop(hub: &CallHub, root: &Path, rx: &Receiver<Job>) -> Result<(), SessionEnd> {
    let stream = connect().map_err(|msg| SessionEnd::Down(msg))?;
    let user = handshake(&stream).map_err(|msg| SessionEnd::Down(msg))?;
    let saved = load_token(&token_path(root)).ok_or_else(|| SessionEnd::Auth)?;
    if authenticate(&stream, &saved.token).is_err() {
        return Err(SessionEnd::Auth);
    }
    for evt in ["VOICE_CONNECTION_STATUS", "VOICE_CHANNEL_SELECT", "VOICE_SETTINGS_UPDATE"] {
        let _ = subscribe(&stream, evt, &json!({}));
    }
    let mut session = Session::from_user(&user, saved.write);
    if let Ok(settings) = request(&stream, "GET_VOICE_SETTINGS", &json!({}), Duration::from_secs(4)) {
        session.mute = settings.get("mute") == Some(&Value::Bool(true));
        session.deaf = settings.get("deaf") == Some(&Value::Bool(true));
    }
    if let Ok(channel) = request(&stream, "GET_SELECTED_VOICE_CHANNEL", &json!({}), Duration::from_secs(4)) {
        session.load_channel(&channel, Some(&stream));
    }
    hub.publish(session.snapshot());
    let mut parked = Vec::new();
    loop {
        match read_frame(&stream) {
            Ok(Some((_op, payload))) => parked.push(payload),
            Ok(None) => {}
            Err(msg) => return Err(SessionEnd::Down(msg)),
        }
        for payload in parked.drain(..) {
            if payload.get("evt") == Some(&Value::String("ERROR".into())) && payload.get("cmd").is_none() {
                continue;
            }
            session.handle(&payload, Some(&stream));
        }
        session.expire_speaking();
        hub.publish(session.snapshot());
        match rx.try_recv() {
            Ok(Job::Auth) => {}
            Ok(Job::Mute(tx)) => {
                let next = !session.mute;
                let _ = tx.send(session.set_flag(&stream, true, next));
                hub.publish(session.snapshot());
            }
            Ok(Job::Deafen(tx)) => {
                let next = !session.deaf;
                let _ = tx.send(session.set_flag(&stream, false, next));
                hub.publish(session.snapshot());
            }
            Ok(Job::Leave(tx)) => {
                let _ = tx.send(session.leave(&stream));
                hub.publish(session.snapshot());
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => return Err(SessionEnd::Down("discord control stopped".into())),
        }
    }
}

impl Session {
    pub fn from_user(user: &Value, write: bool) -> Self {
        let self_id = id_of(user.get("id")).unwrap_or_default();
        let self_name = text_of(user.get("global_name"))
            .or_else(|| text_of(user.get("username")))
            .unwrap_or_else(|| "You".into());
        Self {
            self_id,
            self_name,
            channel_id: String::new(),
            channel_name: String::new(),
            guild_name: String::new(),
            members: Vec::new(),
            speaking: HashMap::new(),
            mute: false,
            deaf: false,
            started: None,
            write_ok: write,
            leave_ok: write,
            control: if write { "discord" } else { "pipewire" },
        }
    }

    pub fn load_channel(&mut self, channel: &Value, stream: Option<&UnixStream>) {
        if channel.is_null() || !channel.is_object() || id_of(channel.get("id")).is_none() {
            if !self.channel_id.is_empty() {
                if let Some(stream) = stream {
                    unsubscribe_channel(stream, &self.channel_id);
                }
            }
            self.channel_id.clear();
            self.channel_name.clear();
            self.guild_name.clear();
            self.members.clear();
            self.speaking.clear();
            self.started = None;
            return;
        }
        let channel_id = id_of(channel.get("id")).unwrap_or_default();
        let changed = channel_id != self.channel_id;
        if changed {
            if !self.channel_id.is_empty() {
                if let Some(stream) = stream {
                    unsubscribe_channel(stream, &self.channel_id);
                }
            }
            self.speaking.clear();
            self.started = Some(Instant::now());
            self.channel_id = channel_id.clone();
            if let Some(stream) = stream {
                subscribe_channel(stream, &channel_id);
            }
        }
        self.channel_name = text_of(channel.get("name")).unwrap_or_default();
        if let Some(guild_id) = id_of(channel.get("guild_id")) {
            if self.guild_name.is_empty() {
                if let Some(stream) = stream {
                    if let Ok(guild) = request(stream, "GET_GUILD", &json!({"guild_id": guild_id}), Duration::from_secs(3)) {
                        self.guild_name = text_of(guild.get("name")).unwrap_or_default();
                    }
                }
            }
        } else {
            self.guild_name.clear();
        }
        self.members.clear();
        let states = channel.get("voice_states").and_then(Value::as_array);
        if let Some(states) = states {
            for vs in states.iter().take(MAX_MEMBERS) {
                if let Some(member) = member_from(vs, &self.self_id) {
                    self.members.push(member);
                }
            }
        }
        if !self.self_id.is_empty() && !self.members.iter().any(|m| m.self_user) {
            self.members.insert(
                0,
                Member {
                    id: self.self_id.clone(),
                    name: self.self_name.clone(),
                    self_user: true,
                    speaking: false,
                    mute: self.mute,
                    deaf: self.deaf,
                },
            );
        }
    }

    pub fn handle(&mut self, payload: &Value, stream: Option<&UnixStream>) {
        let evt = payload.get("evt").and_then(Value::as_str).unwrap_or("");
        let data = payload.get("data").cloned().unwrap_or(Value::Null);
        match evt {
            "VOICE_CONNECTION_STATUS" => {
                let state = text_of(data.get("state")).unwrap_or_default();
                if !matches!(state.as_str(), "VOICE_CONNECTED" | "CONNECTED" | "VOICE_CONNECTING" | "CONNECTING" | "AWAITING_ENDPOINT" | "ICE_CHECKING") {
                    self.speaking.clear();
                }
            }
            "VOICE_CHANNEL_SELECT" => {
                if id_of(data.get("channel_id")).is_none() {
                    self.load_channel(&Value::Null, stream);
                } else if let Some(stream) = stream {
                    if let Ok(channel) = request(stream, "GET_SELECTED_VOICE_CHANNEL", &json!({}), Duration::from_secs(4)) {
                        self.load_channel(&channel, Some(stream));
                    }
                }
            }
            "VOICE_SETTINGS_UPDATE" => {
                if data.get("mute").is_some() {
                    self.mute = data.get("mute") == Some(&Value::Bool(true));
                }
                if data.get("deaf").is_some() {
                    self.deaf = data.get("deaf") == Some(&Value::Bool(true));
                }
            }
            "SPEAKING_START" => {
                if let Some(uid) = id_of(data.get("user_id")) {
                    if self.members.iter().any(|m| m.id == uid) || uid == self.self_id {
                        self.speaking.insert(uid, Instant::now());
                    }
                }
            }
            "SPEAKING_STOP" => {
                if let Some(uid) = id_of(data.get("user_id")) {
                    self.speaking.remove(&uid);
                }
            }
            "VOICE_STATE_CREATE" | "VOICE_STATE_UPDATE" => {
                if let Some(member) = member_from(&data, &self.self_id) {
                    if let Some(slot) = self.members.iter_mut().find(|m| m.id == member.id) {
                        *slot = member;
                    } else if self.members.len() < MAX_MEMBERS {
                        self.members.push(member);
                    }
                }
            }
            "VOICE_STATE_DELETE" => {
                if let Some(uid) = id_of(data.get("user").and_then(|u| u.get("id")).or_else(|| data.get("user_id"))) {
                    self.members.retain(|m| m.id != uid);
                    self.speaking.remove(&uid);
                }
            }
            _ => {}
        }
    }

    fn expire_speaking(&mut self) {
        self.speaking.retain(|_, at| at.elapsed() < SPEAK_FOR);
    }

    fn set_flag(&mut self, stream: &UnixStream, mute_field: bool, next: bool) -> Result<(), String> {
        if self.write_ok {
            let args = if mute_field { json!({"mute": next}) } else { json!({"deaf": next}) };
            match request(stream, "SET_VOICE_SETTINGS", &args, Duration::from_secs(4)) {
                Ok(data) => {
                    if data.get("mute").is_some() {
                        self.mute = data.get("mute") == Some(&Value::Bool(true));
                    } else if mute_field {
                        self.mute = next;
                    }
                    if data.get("deaf").is_some() {
                        self.deaf = data.get("deaf") == Some(&Value::Bool(true));
                    } else if !mute_field {
                        self.deaf = next;
                    }
                    self.control = "discord";
                    return Ok(());
                }
                Err(msg) if denied(&msg) => {
                    self.write_ok = false;
                    self.control = "pipewire";
                }
                Err(msg) => return Err(msg),
            }
        }
        pipewire_set(mute_field, next)?;
        if mute_field {
            self.mute = next;
        } else {
            self.deaf = next;
        }
        self.control = "pipewire";
        Ok(())
    }

    fn leave(&mut self, stream: &UnixStream) -> Result<(), String> {
        if !self.leave_ok {
            return Err("Discord refused leave".into());
        }
        match request(stream, "SELECT_VOICE_CHANNEL", &json!({"channel_id": null}), Duration::from_secs(4)) {
            Ok(_) => {
                self.load_channel(&Value::Null, Some(stream));
                Ok(())
            }
            Err(msg) if denied(&msg) => {
                self.leave_ok = false;
                Err("Discord refused leave".into())
            }
            Err(msg) => Err(msg),
        }
    }

    pub fn snapshot(&self) -> Value {
        let mut members: Vec<&Member> = self.members.iter().collect();
        members.sort_by(|a, b| match (a.self_user, b.self_user) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        });
        let rows: Vec<Value> = members
            .into_iter()
            .take(MAX_MEMBERS)
            .map(|m| {
                json!({
                    "name": m.name,
                    "self": m.self_user,
                    "speaking": self.speaking.contains_key(&m.id),
                    "mute": m.mute || (m.self_user && self.mute),
                    "deaf": m.deaf || (m.self_user && self.deaf),
                })
            })
            .collect();
        let in_call = !self.channel_id.is_empty();
        json!({
            "ok": true,
            "in_call": in_call,
            "needs_auth": false,
            "discord": true,
            "channel": self.channel_name,
            "guild": self.guild_name,
            "elapsed_s": self.started.map(|t| t.elapsed().as_secs()).unwrap_or(0),
            "mute": self.mute,
            "deaf": self.deaf,
            "control": self.control,
            "leave": self.leave_ok,
            "members": rows,
            "reason": if self.control == "pipewire" { "Mic cut on the PC. Discord still shows you unmuted." } else { "" },
        })
    }
}

fn denied(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("authorized") || lower.contains("access") || lower.contains("scope") || lower.contains("4006")
}

pub fn socket_candidates(runtime: &Path) -> Vec<PathBuf> {
    let roots = [
        runtime.join("app/com.discordapp.Discord"),
        runtime.to_path_buf(),
        runtime.join(".flatpak/dev.vencord.Vesktop/xdg-run"),
        runtime.join("snap.discord"),
    ];
    let mut out = Vec::new();
    for root in roots {
        for i in 0..10 {
            out.push(root.join(format!("discord-ipc-{i}")));
        }
    }
    out
}

fn runtime_dir() -> Option<PathBuf> {
    let raw = std::env::var_os("XDG_RUNTIME_DIR")?;
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return None;
    }
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_dir() || meta.uid() != our_uid() || meta.mode() & 0o077 != 0 {
        return None;
    }
    Some(path)
}

fn our_uid() -> u32 {
    unsafe { libc_geteuid() }
}

extern "C" {
    fn geteuid() -> u32;
}

fn libc_geteuid() -> u32 {
    unsafe { geteuid() }
}

fn find_socket() -> Option<PathBuf> {
    let runtime = runtime_dir()?;
    for path in socket_candidates(&runtime) {
        if socket_ok(&path) {
            return Some(path);
        }
    }
    None
}

fn socket_ok(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => meta.file_type().is_socket() && meta.uid() == our_uid(),
        Err(_) => false,
    }
}

fn connect() -> Result<UnixStream, String> {
    let path = find_socket().ok_or_else(|| "Discord isn't running".to_string())?;
    let stream = UnixStream::connect(&path).map_err(|_| "could not reach Discord".to_string())?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    peer_ok(&stream)?;
    Ok(stream)
}

fn peer_ok(stream: &UnixStream) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    let mut cred = Ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<Ucred>() as u32;
    let rc = unsafe {
        getsockopt(
            stream.as_raw_fd(),
            SOL_SOCKET,
            SO_PEERCRED,
            &mut cred as *mut Ucred as *mut std::ffi::c_void,
            &mut len,
        )
    };
    if rc != 0 || cred.uid != our_uid() {
        return Err("Discord socket is not ours".into());
    }
    Ok(())
}

fn handshake(stream: &UnixStream) -> Result<Value, String> {
    send_frame(stream, OP_HANDSHAKE, &json!({"v": 1, "client_id": CLIENT_ID}))?;
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if let Some((_, payload)) = read_frame(stream)? {
            if payload.get("evt").and_then(Value::as_str) == Some("READY") {
                return Ok(payload.get("data").and_then(|d| d.get("user")).cloned().unwrap_or(json!({})));
            }
            return Err("Discord did not answer the handshake".into());
        }
    }
    Err("Discord did not answer the handshake".into())
}

fn authenticate(stream: &UnixStream, token: &str) -> Result<(), String> {
    request(stream, "AUTHENTICATE", &json!({"access_token": token}), Duration::from_secs(8)).map(|_| ())
}

fn subscribe(stream: &UnixStream, evt: &str, args: &Value) -> Result<(), String> {
    let nonce = util::random_hex(8);
    send_frame(stream, OP_FRAME, &json!({"cmd": "SUBSCRIBE", "evt": evt, "args": args, "nonce": nonce}))?;
    await_nonce(stream, &nonce, Duration::from_secs(4)).map(|_| ())
}

fn subscribe_channel(stream: &UnixStream, channel_id: &str) {
    for evt in ["SPEAKING_START", "SPEAKING_STOP", "VOICE_STATE_CREATE", "VOICE_STATE_UPDATE", "VOICE_STATE_DELETE"] {
        let _ = subscribe(stream, evt, &json!({"channel_id": channel_id}));
    }
}

fn unsubscribe_channel(stream: &UnixStream, channel_id: &str) {
    for evt in ["SPEAKING_START", "SPEAKING_STOP", "VOICE_STATE_CREATE", "VOICE_STATE_UPDATE", "VOICE_STATE_DELETE"] {
        let nonce = util::random_hex(8);
        let _ = send_frame(
            stream,
            OP_FRAME,
            &json!({"cmd": "UNSUBSCRIBE", "evt": evt, "args": {"channel_id": channel_id}, "nonce": nonce}),
        );
    }
}

fn request(stream: &UnixStream, cmd: &str, args: &Value, timeout: Duration) -> Result<Value, String> {
    let nonce = util::random_hex(8);
    send_frame(stream, OP_FRAME, &json!({"cmd": cmd, "args": args, "nonce": nonce}))?;
    let payload = await_nonce(stream, &nonce, timeout)?;
    if payload.get("evt").and_then(Value::as_str) == Some("ERROR") {
        let data = payload.get("data").cloned().unwrap_or(Value::Null);
        let message = text_of(data.get("message")).unwrap_or_else(|| "Discord refused".into());
        let code = data.get("code").and_then(Value::as_i64).unwrap_or(0);
        return Err(format!("{message} ({code})"));
    }
    Ok(payload.get("data").cloned().unwrap_or(Value::Null))
}

fn await_nonce(stream: &UnixStream, nonce: &str, timeout: Duration) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let Some((_, payload)) = read_frame(stream)? else { continue };
        if payload.get("nonce").and_then(Value::as_str) == Some(nonce) {
            return Ok(payload);
        }
    }
    Err("Discord did not answer".into())
}

fn send_frame(stream: &UnixStream, op: u32, payload: &Value) -> Result<(), String> {
    let body = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    if body.len() > MAX_FRAME {
        return Err("frame too large".into());
    }
    let mut buf = Vec::with_capacity(8 + body.len());
    buf.extend_from_slice(&op.to_le_bytes());
    buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
    buf.extend_from_slice(&body);
    let mut owned = stream.try_clone().map_err(|_| "could not talk to Discord".to_string())?;
    owned.write_all(&buf).map_err(|_| "could not talk to Discord".to_string())
}

fn read_frame(stream: &UnixStream) -> Result<Option<(u32, Value)>, String> {
    let mut head = [0u8; 8];
    match read_exact_timeout(stream, &mut head) {
        Ok(false) => return Ok(None),
        Ok(true) => {}
        Err(msg) => return Err(msg),
    }
    let op = u32::from_le_bytes(head[0..4].try_into().unwrap());
    let len = u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize;
    if len > MAX_FRAME {
        return Err("Discord sent a frame that is too large".into());
    }
    let mut body = vec![0u8; len];
    if !read_exact_timeout(stream, &mut body)? {
        return Err("Discord stalled".into());
    }
    if op == OP_PING {
        let payload = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let _ = send_frame(stream, OP_PONG, &payload);
        return read_frame(stream);
    }
    let payload = serde_json::from_slice(&body).map_err(|_| "Discord sent a bad frame".to_string())?;
    Ok(Some((op, payload)))
}

fn read_exact_timeout(stream: &UnixStream, buf: &mut [u8]) -> Result<bool, String> {
    let mut owned = stream.try_clone().map_err(|err| err.to_string())?;
    let _ = owned.set_read_timeout(Some(Duration::from_millis(400)));
    let mut got = 0;
    while got < buf.len() {
        match owned.read(&mut buf[got..]) {
            Ok(0) => return Err("Discord closed the connection".into()),
            Ok(n) => got += n,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock || err.kind() == std::io::ErrorKind::TimedOut => {
                return if got == 0 { Ok(false) } else { Err("Discord stalled".into()) };
            }
            Err(err) => return Err(err.to_string()),
        }
    }
    Ok(true)
}

struct SavedToken {
    token: String,
    write: bool,
}

fn token_path(root: &Path) -> PathBuf {
    root.join("discord.token")
}

fn load_token(path: &Path) -> Option<SavedToken> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.uid() != our_uid() || meta.mode() & 0o077 != 0 || meta.len() > 16 * 1024 {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let token = text_of(value.get("access_token"))?;
    if token.len() < 8 || token.len() > 4096 {
        return None;
    }
    let write = value.get("write") != Some(&Value::Bool(false));
    Some(SavedToken { token, write })
}

fn save_token(path: &Path, token: &str, write: bool) -> Result<(), String> {
    let body = serde_json::to_vec(&json!({"access_token": token, "client_id": CLIENT_ID, "write": write}))
        .map_err(|e| e.to_string())?;
    let tmp = path.with_extension("token.tmp");
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        file.write_all(&body).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

fn authorize(root: &Path) -> Result<(), String> {
    let stream = connect()?;
    handshake(&stream)?;
    let (code, write) = match authorize_code(&stream, SCOPES_WRITE) {
        Ok(code) => (code, true),
        Err(msg) if denied(&msg) => (authorize_code(&stream, SCOPES_READ)?, false),
        Err(msg) => return Err(msg),
    };
    let token = exchange_code(&code)?;
    authenticate(&stream, &token)?;
    save_token(&token_path(root), &token, write)
}

fn authorize_code(stream: &UnixStream, scopes: &[&str]) -> Result<String, String> {
    let data = request(
        stream,
        "AUTHORIZE",
        &json!({"client_id": CLIENT_ID, "scopes": scopes}),
        Duration::from_secs(180),
    )?;
    let code = text_of(data.get("code")).ok_or_else(|| "Discord did not return an approval code".to_string())?;
    if code.len() > 2048 || !code.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~')) {
        return Err("Discord returned a bad approval code".into());
    }
    Ok(code)
}

fn exchange_code(code: &str) -> Result<String, String> {
    let body = serde_json::to_string(&json!({"code": code})).map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(bin("curl"));
    cmd.args([
        "-sS",
        "--max-time",
        "20",
        "--max-redirs",
        "0",
        "-A",
        "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36",
        "-H",
        "Content-Type: application/json",
        "-H",
        "Accept: application/json",
        "-H",
        "Origin: https://streamkit.discord.com",
        "-H",
        "Referer: https://streamkit.discord.com/overlay",
        "-d",
        &body,
        "-w",
        "\n%{http_code}",
        "https://streamkit.discord.com/overlay/token",
    ]);
    let out = run_timeout(&mut cmd, Duration::from_secs(25))?;
    if !out.status.success() {
        return Err("Discord approval exchange failed".into());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (json_text, status) = text.rsplit_once('\n').unwrap_or((text.as_ref(), ""));
    if status.trim() != "200" {
        return Err("Discord approval exchange was refused".into());
    }
    let value: Value = serde_json::from_str(json_text.trim()).map_err(|_| "Discord approval exchange was refused".to_string())?;
    text_of(value.get("access_token")).filter(|t| t.len() >= 8).ok_or_else(|| "Discord approval exchange was refused".into())
}

fn idle_snapshot(reason: &str) -> Value {
    json!({
        "ok": false,
        "in_call": false,
        "needs_auth": false,
        "discord": false,
        "channel": "",
        "guild": "",
        "elapsed_s": 0,
        "mute": false,
        "deaf": false,
        "control": "none",
        "leave": false,
        "members": [],
        "reason": reason,
    })
}

fn needs_auth_snapshot() -> Value {
    needs_auth_reason("Approve Discord once. The prompt says Streamkit Overlay.")
}

fn needs_auth_reason(reason: &str) -> Value {
    let mut body = idle_snapshot(reason);
    body["needs_auth"] = json!(true);
    body["discord"] = json!(true);
    body
}

pub fn member_from(vs: &Value, self_id: &str) -> Option<Member> {
    let user = vs.get("user").cloned().unwrap_or(Value::Null);
    let uid = id_of(user.get("id")).or_else(|| id_of(vs.get("user_id")))?;
    let voice = vs.get("voice_state").cloned().unwrap_or(Value::Null);
    let name = text_of(vs.get("nick"))
        .or_else(|| text_of(user.get("global_name")))
        .or_else(|| text_of(user.get("username")))
        .unwrap_or_else(|| "someone".into());
    Some(Member {
        self_user: uid == self_id,
        id: uid,
        name,
        speaking: false,
        mute: flag(&voice, "self_mute") || flag(&voice, "mute") || flag(&voice, "suppress"),
        deaf: flag(&voice, "self_deaf") || flag(&voice, "deaf"),
    })
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key) == Some(&Value::Bool(true))
}

fn text_of(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

pub fn id_of(value: Option<&Value>) -> Option<String> {
    let text = match value? {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    if text.len() > 20 || !text.chars().all(|c| c.is_ascii_digit()) {
        None
    } else {
        Some(text)
    }
}

pub struct StreamNode {
    pub id: String,
    pub name: String,
    pub has_input: bool,
    pub has_output: bool,
    pub input_muted: bool,
    pub output_muted: bool,
}

pub fn parse_streams(text: &str) -> Vec<StreamNode> {
    let mut in_streams = false;
    let mut current: Option<StreamNode> = None;
    let mut out = Vec::new();
    for raw in text.lines() {
        if raw.contains("Streams:") {
            in_streams = true;
            continue;
        }
        if !in_streams {
            continue;
        }
        if raw.contains("Devices:") || raw.contains("Settings") {
            break;
        }
        if raw.contains("[vol:") {
            if let Some(node) = current.as_mut() {
                let lower = raw.to_ascii_lowercase();
                let muted = raw.contains("MUTED");
                if lower.contains("input_") {
                    node.has_input = true;
                    node.input_muted = muted;
                } else if lower.contains("output_") {
                    node.has_output = true;
                    node.output_muted |= muted;
                }
            }
            continue;
        }
        if let Some(header) = parse_stream_header(raw) {
            if let Some(node) = current.take() {
                out.push(node);
            }
            current = Some(header);
        }
    }
    if let Some(node) = current {
        out.push(node);
    }
    out
}

pub fn parse_discord_streams(text: &str) -> Vec<StreamNode> {
    parse_streams(text).into_iter().filter(|n| discordish(&n.name)).collect()
}

fn parse_stream_header(raw: &str) -> Option<StreamNode> {
    let cleaned: String = raw.chars().filter(|c| !matches!(c, '│' | '├' | '└' | '─' | '*')).collect();
    let cleaned = cleaned.trim();
    let (id, name) = cleaned.split_once('.')?;
    let id = id.trim();
    let name = name.trim();
    if id.is_empty() || id.len() > 6 || !id.chars().all(|c| c.is_ascii_digit()) || name.is_empty() {
        return None;
    }
    Some(StreamNode {
        id: id.to_string(),
        name: name.to_string(),
        has_input: false,
        has_output: false,
        input_muted: false,
        output_muted: false,
    })
}

fn discordish(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("discord") || lower.contains("webrtc")
}

pub fn malvoish(name: &str) -> bool {
    name.to_ascii_lowercase().contains("malvo")
}

pub fn malvo_from_nodes(nodes: &[StreamNode], elapsed_s: u64) -> Option<Value> {
    let mine: Vec<&StreamNode> = nodes.iter().filter(|n| malvoish(&n.name)).collect();
    if !mine.iter().any(|n| n.has_input) {
        return None;
    }
    let mute = mine.iter().filter(|n| n.has_input).all(|n| n.input_muted);
    let outputs: Vec<_> = mine.iter().filter(|n| n.has_output).collect();
    let deaf = !outputs.is_empty() && outputs.iter().all(|n| n.output_muted);
    Some(json!({
        "ok": true,
        "in_call": true,
        "needs_auth": false,
        "discord": false,
        "source": "malvo",
        "channel": "MALVO",
        "guild": "",
        "elapsed_s": elapsed_s,
        "mute": mute,
        "deaf": deaf,
        "control": "pipewire",
        "leave": false,
        "members": [{"name": "You", "self": true, "speaking": false, "mute": mute, "deaf": deaf}],
        "reason": "Mic cut on the PC. Malvo's own mute button may not flip. Leave stays in the app.",
    }))
}

fn malvo_elapsed(active: bool) -> u64 {
    use std::sync::OnceLock;
    static STARTED: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    let slot = STARTED.get_or_init(|| Mutex::new(None));
    let mut started = slot.lock().unwrap();
    if !active {
        *started = None;
        return 0;
    }
    started.get_or_insert_with(Instant::now).elapsed().as_secs()
}

pub fn malvo_call() -> Option<Value> {
    let out = run_timeout(std::process::Command::new(bin("wpctl")).arg("status"), Duration::from_secs(3)).ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let nodes = parse_streams(&text);
    let active = nodes.iter().any(|n| malvoish(&n.name) && n.has_input);
    let elapsed = malvo_elapsed(active);
    malvo_from_nodes(&nodes, elapsed)
}

pub fn malvo_control(op: &str) -> Option<Result<Value, String>> {
    let current = malvo_call()?;
    match op {
        "mute" => Some(malvo_set(true, current.get("mute") != Some(&Value::Bool(true)))),
        "deafen" => Some(malvo_set(false, current.get("deaf") != Some(&Value::Bool(true)))),
        "leave" => Some(Err("Malvo has no leave control from the pad".into())),
        _ => None,
    }
}

fn malvo_set(mute_field: bool, mute: bool) -> Result<Value, String> {
    pipewire_set_where(malvoish, mute_field, mute, "no Malvo audio stream")?;
    malvo_call().ok_or_else(|| "Malvo call ended".into())
}

fn pipewire_set(mute_field: bool, mute: bool) -> Result<(), String> {
    pipewire_set_where(discordish, mute_field, mute, "no Discord audio stream")
}

fn pipewire_set_where(want: fn(&str) -> bool, mute_field: bool, mute: bool, missing: &str) -> Result<(), String> {
    let out = run_timeout(std::process::Command::new(bin("wpctl")).arg("status"), Duration::from_secs(3))?;
    if !out.status.success() {
        return Err("could not read audio streams".into());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let nodes = parse_streams(&text);
    let ids: Vec<&str> = nodes
        .iter()
        .filter(|n| want(&n.name) && if mute_field { n.has_input } else { n.has_output })
        .map(|n| n.id.as_str())
        .collect();
    if ids.is_empty() {
        return Err(missing.into());
    }
    let flag = if mute { "1" } else { "0" };
    for id in ids {
        if id.len() > 6 || !id.chars().all(|c| c.is_ascii_digit()) {
            return Err("bad audio device".into());
        }
        let set = run_timeout(
            std::process::Command::new(bin("wpctl")).args(["set-mute", id, flag]),
            Duration::from_secs(3),
        )?;
        if !set.status.success() {
            return Err("could not change the Discord stream".into());
        }
    }
    Ok(())
}
