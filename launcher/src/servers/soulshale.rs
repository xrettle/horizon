//! Soulshale Inclusive (`https://github.com/xrettle/soulshale`) server backend.
//!
//! Downloads and caches prebuilt native binaries from GitHub Releases (verified against
//! `SHA256SUMS`), writes `eula.txt`, `server.properties`, `soulshale.toml`, `ops.json`, and
//! `whitelist.json`, supervises the server process, and talks to Soulshale's Unix control socket
//! (`control.sock`) when available.

use super::{
    add, copy_world, free_port, new_folder, ports_taken, slug, Applied, Engine, Entry, Fix,
    NewServer, Problem, Status, World,
};
use crate::backend;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// GitHub Releases API endpoint for `xrettle/soulshale`.
pub const RELEASES_LATEST_URL: &str =
    "https://api.github.com/repos/xrettle/soulshale/releases/latest";

/// Default source repo URL shown in UI notes.
pub const REPO_URL: &str = "https://github.com/xrettle/soulshale.git";

/// Marker file inside `<server_dir>/.horizon/` recording Soulshale metadata.
const META_FILE: &str = "soulshale.json";
const PID_FILE: &str = "soulshale.pid";
const LOG_FILE: &str = "soulshale.log";
const CONTROL_SOCKET: &str = "control.sock";
const RUNTIME_DIR: &str = "soulshale";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Meta {
    tag: String,
    binary: PathBuf,
}

fn meta_path(dir: &Path) -> PathBuf {
    dir.join(".horizon").join(META_FILE)
}

fn pid_path(dir: &Path) -> PathBuf {
    dir.join(".horizon").join(PID_FILE)
}

fn log_path(dir: &Path) -> PathBuf {
    dir.join(".horizon").join(LOG_FILE)
}

#[cfg(unix)]
fn socket_path(dir: &Path) -> PathBuf {
    dir.join(CONTROL_SOCKET)
}

fn runtime_dir() -> PathBuf {
    backend::data_dir().join("server-runtime").join(RUNTIME_DIR)
}

/// Returns true if `dir` holds a launcher-managed Soulshale server.
pub fn is_soulshale(dir: &Path) -> bool {
    meta_path(dir).is_file()
        || (dir.join("soulshale.toml").is_file() && dir.join("server.properties").is_file())
}

/// Returns the default game mode read from `server.properties`.
pub fn game_mode(dir: &Path) -> Option<String> {
    let text = fs::read_to_string(dir.join("server.properties")).ok()?;
    props_get(&text, "gamemode")
}

/// Picks the release asset suffix for the given OS/architecture.
pub fn pick_asset_suffix(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("linux", "aarch64") => Some("linux-aarch64"),
        ("macos", "aarch64") => Some("macos-aarch64"),
        ("windows", "x86_64") => Some("windows-x86_64.exe"),
        _ => None,
    }
}

/// Finds the expected lowercase hex SHA-256 checksum for `asset_name` inside a `SHA256SUMS` file.
pub fn find_sha256(sums: &str, asset_name: &str) -> Option<String> {
    for line in sums.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name == asset_name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Reads a single key from a Java `.properties` file.
pub fn props_get(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim() == key {
                return Some(v.trim_end().to_string());
            }
        }
    }
    None
}

/// Updates `updates` inside a `.properties` file while preserving comments and untouched lines.
pub fn props_set(text: &str, updates: &[(&str, &str)]) -> String {
    let mut seen = vec![false; updates.len()];
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if !trimmed.is_empty() && !trimmed.starts_with('#') && !trimmed.starts_with('!') {
            if let Some((k, _)) = trimmed.split_once('=') {
                let k = k.trim();
                if let Some(idx) = updates.iter().position(|(uk, _)| *uk == k) {
                    out.push(format!("{k}={}", updates[idx].1));
                    seen[idx] = true;
                    continue;
                }
            }
        }
        out.push(line.to_string());
    }
    for (idx, (k, v)) in updates.iter().enumerate() {
        if !seen[idx] {
            out.push(format!("{k}={v}"));
        }
    }
    let mut joined = out.join("\n");
    if !joined.is_empty() {
        joined.push('\n');
    }
    joined
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    tmp.write_all(bytes)
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    tmp.persist(path).map(drop).map_err(|e| e.to_string())
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn offline_uuid(name: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"OfflinePlayer:");
    hasher.update(name.as_bytes());
    let mut digest: [u8; 16] = hasher.finalize()[..16].try_into().unwrap_or([0; 16]);
    digest[6] = (digest[6] & 0x0f) | 0x30;
    digest[8] = (digest[8] & 0x3f) | 0x80;
    format!(
        "{}-{}-{}-{}-{}",
        hex_lower(&digest[0..4]),
        hex_lower(&digest[4..6]),
        hex_lower(&digest[6..8]),
        hex_lower(&digest[8..10]),
        hex_lower(&digest[10..16]),
    )
}

fn cached_binary() -> Option<Meta> {
    let root = runtime_dir();
    let tag = fs::read_to_string(root.join("current")).ok()?;
    let tag = tag.trim().to_string();
    if tag.is_empty() {
        return None;
    }
    let dir = root.join(&tag);
    let suffix = pick_asset_suffix(std::env::consts::OS, std::env::consts::ARCH)?;
    for entry in fs::read_dir(&dir).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("soulshale-") && name.ends_with(suffix) && entry.path().is_file() {
            return Some(Meta {
                tag,
                binary: entry.path(),
            });
        }
    }
    None
}

fn download_bytes(url: &str) -> Result<Vec<u8>, String> {
    let resp = ureq::get(url)
        .set("User-Agent", "horizon-launcher")
        .call()
        .map_err(|e| format!("Download failed ({url}): {e}"))?;
    let mut buf = Vec::new();
    resp.into_reader()
        .read_to_end(&mut buf)
        .map_err(|e| format!("Couldn't read download ({url}): {e}"))?;
    Ok(buf)
}

fn ensure_binary(log: &dyn Fn(String)) -> Result<Meta, Problem> {
    if let Some(meta) = cached_binary() {
        return Ok(meta);
    }
    let suffix =
        pick_asset_suffix(std::env::consts::OS, std::env::consts::ARCH).ok_or_else(|| {
            Problem::plain(format!(
                "Soulshale does not ship a prebuilt binary for {} {}.",
                std::env::consts::OS,
                std::env::consts::ARCH
            ))
        })?;
    log("Checking latest Soulshale release…".into());
    let release_bytes = download_bytes(RELEASES_LATEST_URL).map_err(Problem::plain)?;
    let release: Value =
        serde_json::from_slice(&release_bytes).map_err(|e| Problem::plain(e.to_string()))?;
    let tag = release["tag_name"]
        .as_str()
        .ok_or_else(|| Problem::plain("Soulshale release metadata is missing tag_name."))?
        .to_string();
    let assets = release["assets"]
        .as_array()
        .ok_or_else(|| Problem::plain("Soulshale release metadata is missing assets."))?;

    let bin_asset = assets
        .iter()
        .find(|a| {
            a["name"]
                .as_str()
                .is_some_and(|n| n.starts_with("soulshale-") && n.ends_with(suffix))
        })
        .ok_or_else(|| {
            Problem::plain(format!(
                "No Soulshale binary for {suffix} was found in release {tag}."
            ))
        })?;
    let asset_name = bin_asset["name"].as_str().unwrap_or_default().to_string();
    let bin_url = bin_asset["browser_download_url"]
        .as_str()
        .ok_or_else(|| Problem::plain("Soulshale release asset is missing download URL."))?;

    let sums_url = assets
        .iter()
        .find(|a| a["name"].as_str() == Some("SHA256SUMS"))
        .and_then(|a| a["browser_download_url"].as_str())
        .ok_or_else(|| Problem::plain(format!("Soulshale release {tag} is missing SHA256SUMS.")))?;

    let sums_bytes = download_bytes(sums_url).map_err(Problem::plain)?;
    let sums_text = String::from_utf8_lossy(&sums_bytes);
    let expected = find_sha256(&sums_text, &asset_name).ok_or_else(|| {
        Problem::plain(format!(
            "No SHA-256 checksum for {asset_name} in SHA256SUMS for release {tag}."
        ))
    })?;

    log(format!("Downloading {asset_name} ({tag})…"));
    let bin_bytes = download_bytes(bin_url).map_err(Problem::plain)?;
    let actual = hex_lower(&Sha256::digest(&bin_bytes));
    if actual != expected {
        return Err(Problem::plain(format!(
            "Soulshale download checksum mismatch for {asset_name} (expected {expected}, got {actual})."
        )));
    }

    let root = runtime_dir();
    let target_dir = root.join(&tag);
    fs::create_dir_all(&target_dir).map_err(|e| Problem::plain(e.to_string()))?;
    let target = target_dir.join(&asset_name);
    write_atomic(&target, &bin_bytes).map_err(Problem::plain)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&target)
            .map_err(|e| Problem::plain(e.to_string()))?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&target, perms).map_err(|e| Problem::plain(e.to_string()))?;
    }

    write_atomic(&root.join("current"), format!("{tag}\n").as_bytes()).map_err(Problem::plain)?;
    Ok(Meta {
        tag,
        binary: target,
    })
}

/// Writes `eula.txt`, `server.properties`, `soulshale.toml`, `ops.json`, and `whitelist.json`.
pub fn init_files(dir: &Path, spec: &NewServer, world: &str, port: u16) -> Result<(), String> {
    fs::create_dir_all(dir.join(".horizon")).map_err(|e| e.to_string())?;
    write_atomic(
        &dir.join("eula.txt"),
        b"# Agreed via Horizon launcher\neula=true\n",
    )?;
    let seed = match &spec.world {
        World::New { seed } => seed.trim().to_string(),
        World::Copy(_) => String::new(),
    };
    let motd = if spec.name.trim().is_empty() {
        "Minecraft Server"
    } else {
        spec.name.trim()
    };
    let props = [
        format!("server-port={port}"),
        format!("motd={motd}"),
        format!("gamemode={}", spec.game_mode),
        format!("difficulty={}", spec.difficulty),
        format!("max-players={}", spec.max_players),
        format!("online-mode={}", spec.check_accounts),
        "enforce-secure-profile=false".to_string(),
        "allow-cheats=true".to_string(),
        format!("white-list={}", spec.friends_only),
        format!("enforce-whitelist={}", spec.friends_only),
        "view-distance=10".to_string(),
        "simulation-distance=10".to_string(),
        format!("level-name={world}"),
        format!("level-seed={seed}"),
    ]
    .join("\n")
        + "\n";
    write_atomic(&dir.join("server.properties"), props.as_bytes())?;

    let toml_text = if cfg!(unix) {
        format!("[admin]\ncontrol-socket = \"{CONTROL_SOCKET}\"\n")
    } else {
        String::new()
    };
    write_atomic(&dir.join("soulshale.toml"), toml_text.as_bytes())?;

    let mut ops = Vec::new();
    if let Some(first) = spec.players.first().filter(|n| !n.trim().is_empty()) {
        ops.push(json!({
            "uuid": offline_uuid(first.trim()),
            "name": first.trim(),
            "level": 4,
            "bypassesPlayerLimit": true,
        }));
    }
    write_atomic(
        &dir.join("ops.json"),
        serde_json::to_string_pretty(&ops)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )?;

    let whitelist: Vec<Value> = if spec.friends_only {
        spec.players
            .iter()
            .filter(|n| !n.trim().is_empty())
            .map(|name| {
                json!({
                    "uuid": offline_uuid(name.trim()),
                    "name": name.trim(),
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    write_atomic(
        &dir.join("whitelist.json"),
        serde_json::to_string_pretty(&whitelist)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )?;
    Ok(())
}

/// Creates a Soulshale server folder, downloads/caches the binary if needed, and registers it.
pub fn create(spec: &NewServer, log: &dyn Fn(String)) -> Result<Entry, Problem> {
    if !spec.eula {
        return Err(Problem {
            message: "Running a server needs your agreement to the Minecraft EULA.".into(),
            fix: Some(Fix::AgreeEula),
        });
    }
    let meta = ensure_binary(log)?;
    let name = if spec.name.trim().is_empty() {
        "My server".to_string()
    } else {
        spec.name.trim().to_string()
    };
    let dir = new_folder(&name);
    let undo = |p: Problem| {
        let _ = fs::remove_dir_all(&dir);
        p
    };
    fs::create_dir_all(&dir).map_err(|e| Problem::plain(e.to_string()))?;
    let world = match &spec.world {
        World::New { .. } => "world".to_string(),
        World::Copy(from) => {
            let world = from
                .file_name()
                .map(|n| slug(&n.to_string_lossy()))
                .unwrap_or_else(|| "world".into());
            log(format!("Copying the world {}", from.display()));
            copy_world(from, &dir.join(&world))
                .map_err(|e| undo(Problem::plain(format!("Couldn't copy the world: {e}"))))?;
            world
        }
    };
    let port = free_port(25565, &ports_taken()).unwrap_or(25565);
    log("Writing the server's settings".into());
    init_files(&dir, spec, &world, port).map_err(|e| undo(Problem::plain(e)))?;
    write_atomic(
        &meta_path(&dir),
        serde_json::to_string_pretty(&meta)
            .map_err(|e| undo(Problem::plain(e.to_string())))?
            .as_bytes(),
    )
    .map_err(|e| undo(Problem::plain(e)))?;
    let entry = Entry {
        name,
        dir: dir.clone(),
        host: None,
        engine: Engine::Soulshale,
    };
    add(entry.clone()).map_err(|e| undo(Problem::plain(e)))?;
    Ok(entry)
}

fn load_meta(dir: &Path) -> Result<Meta, Problem> {
    if let Ok(text) = fs::read_to_string(meta_path(dir)) {
        if let Ok(meta) = serde_json::from_str::<Meta>(&text) {
            if meta.binary.is_file() {
                return Ok(meta);
            }
        }
    }
    ensure_binary(&|_| {})
}

// ----- Control socket (Unix) -------------------------------------------------------------------

#[cfg(unix)]
fn socket_call(dir: &Path, request: &Value) -> Result<Value, String> {
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixStream;

    let path = socket_path(dir);
    let mut stream = UnixStream::connect(&path).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .map_err(|e| e.to_string())?;

    let mut line = serde_json::to_string(request).map_err(|e| e.to_string())?;
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;

    let mut reader = BufReader::new(stream);
    let mut buf = String::new();
    for _ in 0..16 {
        buf.clear();
        let n = reader.read_line(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        if let Ok(val) = serde_json::from_str::<Value>(&buf) {
            if val.get("event").is_some() {
                continue;
            }
            if val.get("ok") == Some(&Value::Bool(false)) {
                let err = val["error"]
                    .as_str()
                    .unwrap_or("Soulshale control request failed");
                return Err(err.to_string());
            }
            return Ok(val);
        }
    }
    Err("Soulshale control socket closed without answering.".into())
}

#[cfg(not(unix))]
fn socket_call(_dir: &Path, _request: &Value) -> Result<Value, String> {
    Err("Control socket is only available on Unix.".into())
}

fn read_pid(dir: &Path) -> Option<u32> {
    fs::read_to_string(pid_path(dir)).ok()?.trim().parse().ok()
}

fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: kill with signal 0 only checks process existence.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(windows)]
    {
        // shortcut: shells out to tasklist (fine for 1s launcher polling); swap to OpenProcess if polling gets hot.
        let pid_str = pid.to_string();
        let Ok(out) = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid_str}"), "/FO", "CSV", "/NH"])
            .output()
        else {
            return false;
        };
        String::from_utf8_lossy(&out.stdout).lines().any(|line| {
            line.split(',')
                .nth(1)
                .is_some_and(|col| col.trim_matches('"') == pid_str)
        })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

/// Starts the Soulshale server process in `dir`.
pub fn start(dir: &Path, log: &dyn Fn(String)) -> Result<(), Problem> {
    if status(dir).running() {
        return Ok(());
    }
    let meta = load_meta(dir)?;
    let _ = fs::create_dir_all(dir.join(".horizon"));
    let log_file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(log_path(dir))
        .map_err(|e| Problem::plain(e.to_string()))?;
    let log_err = log_file
        .try_clone()
        .map_err(|e| Problem::plain(e.to_string()))?;

    log(format!("Starting Soulshale ({})", meta.tag));
    let mut cmd = Command::new(&meta.binary);
    cmd.current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err));
    let mut child = cmd
        .spawn()
        .map_err(|e| Problem::plain(format!("Couldn't start Soulshale: {e}")))?;
    let _ = write_atomic(&pid_path(dir), format!("{}\n", child.id()).as_bytes());

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let Ok(Some(exit)) = child.try_wait() {
            let _ = fs::remove_file(pid_path(dir));
            let tail = fs::read_to_string(log_path(dir)).unwrap_or_default();
            let last = tail
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("no output");
            return Err(Problem::plain(format!(
                "Soulshale exited early ({exit}): {last}"
            )));
        }
        if status(dir).running() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Stops the running Soulshale server in `dir`.
pub fn stop(dir: &Path) -> Result<(), Problem> {
    if socket_call(dir, &json!({"op": "stop"})).is_ok() {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if !read_pid(dir).is_some_and(pid_alive) {
                let _ = fs::remove_file(pid_path(dir));
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    if let Some(pid) = read_pid(dir) {
        #[cfg(unix)]
        {
            // SAFETY: terminating our own managed server child process.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
        }
        #[cfg(windows)]
        {
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .status();
        }
        let _ = fs::remove_file(pid_path(dir));
    }
    Ok(())
}

/// Sends a console command to the running Soulshale server.
pub fn send_command(dir: &Path, line: &str) -> Result<Vec<String>, Problem> {
    let trimmed = line.trim().trim_start_matches('/');
    let val = socket_call(
        dir,
        &json!({
            "op": "run",
            "line": trimmed,
            "source": "console"
        }),
    )
    .map_err(Problem::plain)?;
    let feedback = val["feedback"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    Ok(feedback)
}

/// Queries live state from Soulshale's control socket (`ops`, `whitelist`, `bans`, `difficulty`, `gamerules`).
pub fn query(dir: &Path, what: &str) -> Option<Value> {
    let val = socket_call(dir, &json!({"op": "query", "what": what})).ok()?;
    val.get("data").cloned()
}

/// Reads log lines from `.horizon/soulshale.log` starting at line offset `since`.
pub fn logs(dir: &Path, since: u64) -> Option<(u64, Vec<String>)> {
    let text = fs::read_to_string(log_path(dir)).ok()?;
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    let total = lines.len() as u64;
    let start = (since as usize).min(lines.len());
    Some((total, lines[start..].to_vec()))
}

/// Returns the live status of the Soulshale server in `dir`.
pub fn status(dir: &Path) -> Status {
    if let Ok(val) = socket_call(dir, &json!({"op": "state"})) {
        let phase = match val["state"].as_str().unwrap_or("stopped") {
            "awake" => "running",
            "asleep" => "running",
            "starting" => "starting",
            "stopping" => "stopping",
            _ => "stopped",
        };
        let mut s = Status::stopped();
        s.phase = phase.to_string();
        s.tps = val["tps"].as_f64();
        s.mspt = val["mspt_ms"].as_f64();
        s.max_players = val["max_players"].as_u64();
        return s;
    }
    if read_pid(dir).is_some_and(pid_alive) {
        let mut s = Status::stopped();
        s.phase = "starting".into();
        return s;
    }
    Status::stopped()
}

/// Reads `server.properties` into the JSON structure the launcher Settings tab expects.
pub fn config(dir: &Path) -> Option<Value> {
    let text = fs::read_to_string(dir.join("server.properties")).ok()?;
    let get = |k: &str, default: &str| props_get(&text, k).unwrap_or_else(|| default.to_string());
    let get_bool = |k: &str, default: bool| match props_get(&text, k).as_deref() {
        Some("true") => true,
        Some("false") => false,
        _ => default,
    };
    let get_u64 = |k: &str, default: u64| {
        props_get(&text, k)
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(default)
    };
    Some(json!({
        "server": {
            "motd": get("motd", "Minecraft Server"),
            "port": get_u64("server-port", 25565),
            "max_players": get_u64("max-players", 20),
            "view_distance": get_u64("view-distance", 10),
            "simulation_distance": get_u64("simulation-distance", 10),
            "online_mode": get_bool("online-mode", false),
            "allow_cheats": get_bool("allow-cheats", true),
            "white_list": get_bool("white-list", false),
        },
        "world": {
            "game_mode": get("gamemode", "survival"),
            "difficulty": get("difficulty", "normal"),
        }
    }))
}

fn map_prop_key(key: &str) -> Option<&'static str> {
    match key {
        "server.motd" => Some("motd"),
        "server.port" => Some("server-port"),
        "server.max_players" => Some("max-players"),
        "server.view_distance" => Some("view-distance"),
        "server.simulation_distance" => Some("simulation-distance"),
        "server.online_mode" => Some("online-mode"),
        "server.allow_cheats" => Some("allow-cheats"),
        "server.white_list" => Some("white-list"),
        "world.game_mode" => Some("gamemode"),
        "world.difficulty" => Some("difficulty"),
        _ => None,
    }
}

/// Persists settings to `server.properties` and applies live ones over `control.sock` when running.
pub fn set_config(dir: &Path, changes: &[(&str, String)]) -> Result<Applied, Problem> {
    let props_path = dir.join("server.properties");
    let current = fs::read_to_string(&props_path).unwrap_or_default();
    let mut updates: Vec<(&str, &str)> = Vec::new();
    for (k, v) in changes {
        let Some(prop) = map_prop_key(k) else {
            return Err(Problem::plain(format!("Unknown Soulshale setting: {k}")));
        };
        updates.push((prop, v.as_str()));
        if *k == "server.white_list" {
            updates.push(("enforce-whitelist", v.as_str()));
        }
    }
    let next = props_set(&current, &updates);
    write_atomic(&props_path, next.as_bytes()).map_err(Problem::plain)?;

    let running = status(dir).running();
    let mut applied = Vec::new();
    let mut restart = Vec::new();
    for (k, v) in changes {
        if !running {
            applied.push((*k).to_string());
            continue;
        }
        match *k {
            "world.difficulty" => {
                if send_command(dir, &format!("difficulty {v}")).is_ok() {
                    applied.push((*k).to_string());
                } else {
                    restart.push((*k).to_string());
                }
            }
            "world.game_mode" => {
                if send_command(dir, &format!("defaultgamemode {v}")).is_ok() {
                    applied.push((*k).to_string());
                } else {
                    restart.push((*k).to_string());
                }
            }
            _ => restart.push((*k).to_string()),
        }
    }
    Ok(Applied {
        applied,
        restart,
        running,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn props_round_trip_preserves_comments_and_untouched_keys() {
        let initial = "# Soulshale config\nserver-port=25565\ndifficulty=easy\nmax-players=20\n";
        let updated = props_set(
            initial,
            &[
                ("difficulty", "hard"),
                ("max-players", "32"),
                ("allow-cheats", "true"),
            ],
        );
        assert!(updated.contains("# Soulshale config"));
        assert_eq!(props_get(&updated, "server-port").as_deref(), Some("25565"));
        assert_eq!(props_get(&updated, "difficulty").as_deref(), Some("hard"));
        assert_eq!(props_get(&updated, "max-players").as_deref(), Some("32"));
        assert_eq!(props_get(&updated, "allow-cheats").as_deref(), Some("true"));
    }

    #[test]
    fn find_sha256_parses_standard_and_binary_formats() {
        let hash = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let sums = format!(
            "{hash}  soulshale-0.1.0-macos-aarch64\n\
             {hash} *soulshale-0.1.0-windows-x86_64.exe\n"
        );
        assert_eq!(
            find_sha256(&sums, "soulshale-0.1.0-macos-aarch64").as_deref(),
            Some(hash)
        );
        assert_eq!(
            find_sha256(&sums, "soulshale-0.1.0-windows-x86_64.exe").as_deref(),
            Some(hash)
        );
        assert_eq!(find_sha256(&sums, "missing-asset"), None);
    }

    #[test]
    fn pick_asset_suffix_maps_supported_targets() {
        assert_eq!(pick_asset_suffix("linux", "x86_64"), Some("linux-x86_64"));
        assert_eq!(pick_asset_suffix("linux", "aarch64"), Some("linux-aarch64"));
        assert_eq!(pick_asset_suffix("macos", "aarch64"), Some("macos-aarch64"));
        assert_eq!(
            pick_asset_suffix("windows", "x86_64"),
            Some("windows-x86_64.exe")
        );
        assert_eq!(pick_asset_suffix("macos", "x86_64"), None);
    }

    #[test]
    fn engine_serde_defaults_to_horizon_and_omits_default() {
        let legacy: Entry = serde_json::from_str(r#"{"name":"Old","dir":"/tmp/old"}"#).unwrap();
        assert_eq!(legacy.engine, Engine::Horizon);
        let json = serde_json::to_string(&legacy).unwrap();
        assert!(!json.contains("engine"));

        let soul = Entry {
            name: "Soul".into(),
            dir: PathBuf::from("/tmp/soul"),
            host: None,
            engine: Engine::Soulshale,
        };
        let soul_json = serde_json::to_string(&soul).unwrap();
        assert!(soul_json.contains(r#""engine":"soulshale""#));
        let back: Entry = serde_json::from_str(&soul_json).unwrap();
        assert_eq!(back.engine, Engine::Soulshale);
    }

    #[test]
    fn init_files_writes_offline_defaults_and_configs() {
        let tmp = tempfile::tempdir().unwrap();
        let spec = NewServer {
            name: "Friends Realm".into(),
            world: World::New {
                seed: "12345".into(),
            },
            game_mode: "survival".into(),
            difficulty: "hard".into(),
            max_players: 16,
            friends_only: true,
            check_accounts: false,
            players: vec!["Alex".into(), "Steve".into()],
            eula: true,
            engine: Engine::Soulshale,
        };
        init_files(tmp.path(), &spec, "world", 25565).unwrap();
        let props = fs::read_to_string(tmp.path().join("server.properties")).unwrap();
        assert_eq!(props_get(&props, "online-mode").as_deref(), Some("false"));
        assert_eq!(props_get(&props, "allow-cheats").as_deref(), Some("true"));
        assert_eq!(props_get(&props, "difficulty").as_deref(), Some("hard"));
        assert_eq!(props_get(&props, "max-players").as_deref(), Some("16"));
        assert_eq!(props_get(&props, "level-seed").as_deref(), Some("12345"));
        assert_eq!(props_get(&props, "white-list").as_deref(), Some("true"));
        assert!(fs::read_to_string(tmp.path().join("eula.txt"))
            .unwrap()
            .contains("eula=true"));
        let ops: Value =
            serde_json::from_str(&fs::read_to_string(tmp.path().join("ops.json")).unwrap())
                .unwrap();
        assert_eq!(ops.as_array().unwrap().len(), 1);
        assert_eq!(ops[0]["name"], "Alex");
        let wl: Value =
            serde_json::from_str(&fs::read_to_string(tmp.path().join("whitelist.json")).unwrap())
                .unwrap();
        assert_eq!(wl.as_array().unwrap().len(), 2);
    }
}
