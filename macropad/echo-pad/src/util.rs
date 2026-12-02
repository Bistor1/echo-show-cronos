use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use sha2::{Digest, Sha256};

pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    for dir in ["/usr/sbin", "/usr/bin", "/bin"] {
        let candidate = Path::new(dir).join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn bin(name: &str) -> PathBuf {
    which(name).unwrap_or_else(|| PathBuf::from(name))
}

pub fn ct_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn random_hex(nbytes: usize) -> String {
    let mut buf = vec![0u8; nbytes];
    let mut file = fs::File::open("/dev/urandom").expect("urandom");
    file.read_exact(&mut buf).expect("urandom");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn load_token(path: &Path, env_token: Option<&str>) -> Result<String, String> {
    if let Some(token) = env_token.map(str::trim).filter(|token| !token.is_empty()) {
        return accept_token(token, "ECHO_PAD_TOKEN");
    }
    load_token_file(path)
}

fn accept_token(token: &str, source: &str) -> Result<String, String> {
    let lower = token.to_ascii_lowercase();
    if lower.contains("replace-with") || lower.contains("your-token") || lower.contains("changeme") {
        return Err(format!(
            "{source} is still the placeholder from token.example. Put 64 hex characters in the token file and chmod 600, or set ECHO_PAD_TOKEN."
        ));
    }
    if token.len() < 32 || token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!(
            "{source} is missing or too short. Use 64 hex characters. See token.example."
        ));
    }
    Ok(token.to_string())
}

fn load_token_file(path: &Path) -> Result<String, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let example = path.parent().unwrap_or_else(|| Path::new(".")).join("token.example");
            return Err(format!(
                "token file missing: {}. Copy {example} to that path, replace the placeholder, and chmod 600. Or set ECHO_PAD_TOKEN. Refusing to start, and not writing a token.",
                path.display(),
                example = example.display()
            ));
        }
        Err(err) => return Err(format!("token file {}: {err}", path.display())),
    };
    if meta.file_type().is_symlink() {
        return Err(format!(
            "token file is a symlink: {}. Use a regular file, mode 0600.",
            path.display()
        ));
    }
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        eprintln!(
            "echo pad: token file {} was mode {mode:04o}; setting 0600",
            path.display()
        );
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    }
    let text = fs::read_to_string(path).map_err(|e| format!("token file {}: {e}", path.display()))?;
    let token = parse_token_file(&text).map_err(|err| format!("token file {}: {err}", path.display()))?;
    accept_token(&token, &format!("token file {}", path.display()))
}

fn parse_token_file(text: &str) -> Result<String, String> {
    let mut found = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let value = if let Some(rest) = line
            .strip_prefix("TOKEN=")
            .or_else(|| line.strip_prefix("ECHO_PAD_TOKEN="))
        {
            rest.trim().trim_matches(|c| c == '"' || c == '\'')
        } else if line.contains('=') {
            continue;
        } else {
            line
        };
        if found.is_some() {
            return Err("more than one token line. See token.example.".into());
        }
        found = Some(value.to_string());
    }
    found.ok_or_else(|| "no token. See token.example.".into())
}

pub fn run_timeout(cmd: &mut Command, timeout: Duration) -> Result<Output, String> {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out_h = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let err_h = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        buf
    });
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_h.join();
            let _ = err_h.join();
            return Err("timeout".into());
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    let stdout = out_h.join().unwrap_or_default();
    let stderr = err_h.join().unwrap_or_default();
    Ok(Output { status, stdout, stderr })
}

pub fn sha256_20(bytes: &[u8]) -> String {
    let dig = Sha256::digest(bytes);
    dig.iter().take(10).map(|b| format!("{b:02x}")).collect()
}

/// Decode a query string once, the way Python's parse_qs does.
pub fn query_first(path: &str, key: &str) -> String {
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if decode_qs(k) == key {
            return decode_qs(v);
        }
    }
    String::new()
}

pub fn decode_qs(raw: &str) -> String {
    let mut out = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = &raw[i + 1..i + 3];
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn sorted_compact(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| {
                    let key = serde_json::to_string(k).unwrap_or_else(|_| "\"\"".into());
                    format!("{key}:{}", sorted_compact(&map[k]))
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        serde_json::Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(sorted_compact).collect();
            format!("[{}]", parts.join(","))
        }
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".into()),
    }
}
