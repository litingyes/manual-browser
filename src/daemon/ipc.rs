use std::collections::HashMap;
use std::io::Write;
#[cfg(unix)]
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rand::RngCore;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, OwnedMutexGuard};
use uuid::Uuid;

use crate::config::SessionId;
use crate::daemon::protocol::{DaemonMeta, EndpointInfo};
use crate::error::{AppError, ErrorCode};

const MAX_IPC_LINE_BYTES: usize = 16 * 1024 * 1024;
const MAX_EXTERNAL_WINDOW_BROWSERS: usize = 16;
/// Structured error detail reason emitted when no daemon listener exists yet.
pub const DAEMON_ABSENT_REASON: &str = "daemon_absent";
/// Structured error detail reason emitted when a daemon listener is already bound.
pub const DAEMON_ALREADY_RUNNING_REASON: &str = "already_running";
#[cfg(unix)]
const MAX_UNIX_SOCKET_PATH_LEN: usize = 103;
#[cfg(unix)]
const FLOCK_SH: std::ffi::c_int = 1;
#[cfg(unix)]
const FLOCK_EX: std::ffi::c_int = 2;
#[cfg(unix)]
const FLOCK_NB: std::ffi::c_int = 4;
#[cfg(unix)]
const FLOCK_UN: std::ffi::c_int = 8;

static IN_PROCESS_LOCKS: OnceLock<std::sync::Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
    OnceLock::new();

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: std::ffi::c_int, sig: std::ffi::c_int) -> std::ffi::c_int;
    fn flock(fd: std::ffi::c_int, operation: std::ffi::c_int) -> std::ffi::c_int;
}

/// Returns true when an IPC error indicates no daemon listener is present on the socket/endpoint.
pub fn is_daemon_absent_error(err: &AppError) -> bool {
    err.details
        .as_ref()
        .and_then(|d| d.get("reason"))
        .and_then(serde_json::Value::as_str)
        == Some(DAEMON_ABSENT_REASON)
}

/// Returns true when an IPC bind failed because a live daemon is already serving the session.
pub fn is_already_running_error(err: &AppError) -> bool {
    err.details
        .as_ref()
        .and_then(|d| d.get("reason"))
        .and_then(serde_json::Value::as_str)
        == Some(DAEMON_ALREADY_RUNNING_REASON)
}

fn daemon_absent_err(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::DaemonError, message)
        .with_details(serde_json::json!({ "reason": DAEMON_ABSENT_REASON }))
}

fn already_running_err(session: &SessionId) -> AppError {
    AppError::new(
        ErrorCode::DaemonError,
        format!("daemon is already running for session {}", session.as_str()),
    )
    .with_details(serde_json::json!({ "reason": DAEMON_ALREADY_RUNNING_REASON }))
}

/// Returns `sessions/<session>` under `home`.
pub fn session_dir(home: &Path, session: &SessionId) -> PathBuf {
    home.join("sessions").join(session.as_str())
}

pub(crate) fn fnv1a_64(input: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in input {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Returns the Unix domain socket path for a session, falling back to a short hashed path when
/// the standard path would exceed macOS/Linux `sun_path` limits.
pub fn socket_path(home: &Path, session: &SessionId) -> PathBuf {
    let standard = session_dir(home, session).join("daemon.sock");
    #[cfg(unix)]
    {
        if standard.as_os_str().len() <= MAX_UNIX_SOCKET_PATH_LEN {
            return standard;
        }
        use std::os::unix::ffi::OsStrExt;
        let mut buf =
            Vec::with_capacity(home.as_os_str().as_bytes().len() + 1 + session.as_str().len());
        buf.extend_from_slice(home.as_os_str().as_bytes());
        buf.push(0);
        buf.extend_from_slice(session.as_str().as_bytes());
        let hash = fnv1a_64(&buf);

        let in_home = home.join("s").join(format!("{hash:016x}.sock"));
        if in_home.as_os_str().len() <= MAX_UNIX_SOCKET_PATH_LEN {
            return in_home;
        }
        let in_tmp = std::env::temp_dir().join(format!("mb-{hash:016x}.sock"));
        if in_tmp.as_os_str().len() <= MAX_UNIX_SOCKET_PATH_LEN {
            return in_tmp;
        }
        PathBuf::from(format!("/tmp/mb-{hash:016x}.sock"))
    }
    #[cfg(not(unix))]
    {
        standard
    }
}

/// Returns the Windows TCP endpoint descriptor path for a session.
pub fn endpoint_file_path(home: &Path, session: &SessionId) -> PathBuf {
    session_dir(home, session).join("daemon.endpoint.json")
}

/// Returns the persisted session metadata path (`daemon.meta.json`).
pub fn meta_path(home: &Path, session: &SessionId) -> PathBuf {
    session_dir(home, session).join("daemon.meta.json")
}

/// Returns the cold-spawn serialization lock path (`daemon.lock`).
pub fn lock_path(home: &Path, session: &SessionId) -> PathBuf {
    session_dir(home, session).join("daemon.lock")
}

/// Returns the daemon startup error handoff path (`daemon.startup_error.json`).
pub fn startup_error_path(home: &Path, session: &SessionId) -> PathBuf {
    session_dir(home, session).join("daemon.startup_error.json")
}

/// Returns the daemon readiness marker path (`daemon.ready`), written once the accept loop is ready.
pub fn ready_path(home: &Path, session: &SessionId) -> PathBuf {
    session_dir(home, session).join("daemon.ready")
}

/// Returns the daemon stderr log path (`daemon.log`).
pub fn daemon_log_path(home: &Path, session: &SessionId) -> PathBuf {
    session_dir(home, session).join("daemon.log")
}

/// Returns the default screenshots output directory (`$MANUAL_BROWSER_HOME/screenshots`).
pub fn screenshots_dir(home: &Path) -> PathBuf {
    home.join("screenshots")
}

/// Returns the shared external-window registry directory (`$MANUAL_BROWSER_HOME/state`).
pub fn state_dir(home: &Path) -> PathBuf {
    home.join("state")
}

/// Returns the shared external-window registry path (`$MANUAL_BROWSER_HOME/state/external-windows.json`).
pub fn external_windows_path(home: &Path) -> PathBuf {
    state_dir(home).join("external-windows.json")
}

/// Returns the shared external-window registry lock path (`$MANUAL_BROWSER_HOME/state/external-windows.lock`).
pub fn external_windows_lock_path(home: &Path) -> PathBuf {
    state_dir(home).join("external-windows.lock")
}

/// Persistent mapping from hashed external browser WebSocket URL to its dedicated window anchors.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ExternalWindowRegistry {
    #[serde(default)]
    pub browsers: HashMap<String, ExternalWindowEntry>,
}

/// Anchor targets recorded for one external Chrome instance's dedicated `manual-browser` window.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExternalWindowEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<i64>,
    #[serde(default)]
    pub target_ids: Vec<String>,
    #[serde(default)]
    pub updated_at_ms: u64,
}

fn external_window_key(ws_url: &str) -> String {
    let digest = Sha256::digest(ws_url.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push(hex_nibble(byte >> 4));
        out.push(hex_nibble(byte & 0x0f));
    }
    out
}

fn cap_external_window_browsers(registry: &mut ExternalWindowRegistry) {
    while registry.browsers.len() > MAX_EXTERNAL_WINDOW_BROWSERS {
        let oldest_key = registry
            .browsers
            .iter()
            .min_by_key(|(k, v)| (v.updated_at_ms, k.as_str()))
            .map(|(k, _)| k.clone());
        match oldest_key {
            Some(k) => {
                registry.browsers.remove(&k);
            }
            None => break,
        }
    }
}

fn dedup_push(list: &mut Vec<String>, items: &[String]) {
    for item in items {
        if !item.is_empty() && !list.iter().any(|existing| existing == item) {
            list.push(item.clone());
        }
    }
}

/// Reads the external-window entry for `ws_url` (keyed by SHA-256 hex digest).
pub fn read_external_window_entry(home: &Path, ws_url: &str) -> Option<ExternalWindowEntry> {
    let reg: ExternalWindowRegistry = read_json_optional(&external_windows_path(home))?;
    let key = external_window_key(ws_url);
    reg.browsers.get(&key).cloned()
}

/// Updates or inserts the dedicated-window anchor entry for `ws_url`.
///
/// Callers must hold [`ExternalWindowLock`]. Never stores raw `ws_url` on disk.
pub fn upsert_external_window_targets(
    home: &Path,
    ws_url: &str,
    window_id: Option<i64>,
    live_target_ids: &[String],
    add_target_ids: &[String],
) -> Result<(), AppError> {
    let state = state_dir(home);
    ensure_private_dir(&state, "state directory")?;
    let path = external_windows_path(home);
    let mut reg: ExternalWindowRegistry = read_json_optional(&path).unwrap_or_default();
    let key = external_window_key(ws_url);

    let mut entry = reg.browsers.remove(&key).unwrap_or(ExternalWindowEntry {
        window_id: None,
        target_ids: Vec::new(),
        updated_at_ms: 0,
    });
    if !live_target_ids.is_empty() {
        entry
            .target_ids
            .retain(|tid| live_target_ids.iter().any(|live| live == tid));
    }
    if window_id.is_some() {
        entry.window_id = window_id;
    }
    dedup_push(&mut entry.target_ids, add_target_ids);
    if !entry.target_ids.is_empty() {
        entry.updated_at_ms = now_unix_ms();
        reg.browsers.insert(key, entry);
        cap_external_window_browsers(&mut reg);
    }
    write_json_atomic(&path, &reg)
}

/// Replaces the dedicated-window anchor entry for `ws_url` with a fresh window and target list.
///
/// Callers must hold [`ExternalWindowLock`]. Never stores raw `ws_url` on disk.
pub fn replace_external_window_entry(
    home: &Path,
    ws_url: &str,
    window_id: Option<i64>,
    target_ids: &[String],
) -> Result<(), AppError> {
    let state = state_dir(home);
    ensure_private_dir(&state, "state directory")?;
    let path = external_windows_path(home);
    let mut reg: ExternalWindowRegistry = read_json_optional(&path).unwrap_or_default();
    let key = external_window_key(ws_url);

    let mut deduped = Vec::new();
    dedup_push(&mut deduped, target_ids);
    if deduped.is_empty() {
        reg.browsers.remove(&key);
    } else {
        reg.browsers.insert(
            key,
            ExternalWindowEntry {
                window_id,
                target_ids: deduped,
                updated_at_ms: now_unix_ms(),
            },
        );
        cap_external_window_browsers(&mut reg);
    }
    write_json_atomic(&path, &reg)
}

/// Removes `removed_target_ids` from the entry for `ws_url`, deleting the entry if it becomes empty.
///
/// Callers must hold [`ExternalWindowLock`].
pub fn prune_external_window_targets_locked(
    home: &Path,
    ws_url: &str,
    removed_target_ids: &[String],
) -> Result<(), AppError> {
    if removed_target_ids.is_empty() {
        return Ok(());
    }
    let path = external_windows_path(home);
    let Some(mut reg) = read_json_optional::<ExternalWindowRegistry>(&path) else {
        return Ok(());
    };
    let key = external_window_key(ws_url);
    let Some(entry) = reg.browsers.get_mut(&key) else {
        return Ok(());
    };
    let before = entry.target_ids.len();
    entry
        .target_ids
        .retain(|tid| !removed_target_ids.iter().any(|rem| rem == tid));
    if entry.target_ids.len() == before {
        return Ok(());
    }
    if entry.target_ids.is_empty() {
        reg.browsers.remove(&key);
    } else {
        entry.updated_at_ms = now_unix_ms();
    }
    write_json_atomic(&path, &reg)
}

/// Acquires [`ExternalWindowLock`] and prunes `removed_target_ids` for `ws_url`.
pub async fn prune_external_window_targets(
    home: &Path,
    ws_url: &str,
    removed_target_ids: &[String],
) -> Result<(), AppError> {
    if removed_target_ids.is_empty() {
        return Ok(());
    }
    let _lock = ExternalWindowLock::acquire(home, Duration::from_secs(2)).await?;
    prune_external_window_targets_locked(home, ws_url, removed_target_ids)
}

/// Collects deduplicated `owned_targets` across sibling external sessions matching `ws_url`.
pub fn collect_sibling_session_targets(home: &Path, ws_url: &str) -> Vec<String> {
    let sessions_root = home.join("sessions");
    let Ok(entries) = std::fs::read_dir(&sessions_root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let meta_file = entry.path().join("daemon.meta.json");
        let Some(meta) = read_json_optional::<DaemonMeta>(&meta_file) else {
            continue;
        };
        if meta.owned_chrome_pid.is_none() && meta.ws_url == ws_url {
            dedup_push(&mut out, &meta.owned_targets);
        }
    }
    out
}

/// Ensures a directory exists with restrictive permissions on Unix (`0700`).
pub(crate) fn ensure_private_dir(dir: &Path, label: &str) -> Result<(), AppError> {
    std::fs::create_dir_all(dir).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to create {label} {}: {err}", dir.display()),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// Ensures the session directory exists with restrictive permissions on Unix (`0700`).
pub fn ensure_session_dir(home: &Path, session: &SessionId) -> Result<PathBuf, AppError> {
    let dir = session_dir(home, session);
    ensure_private_dir(&dir, "session directory")?;
    Ok(dir)
}

/// Writes JSON atomically via a temporary file in the same directory and `rename`.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), AppError> {
    let parent = path.parent().ok_or_else(|| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("path has no parent directory: {}", path.display()),
        )
    })?;
    std::fs::create_dir_all(parent).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to create directory {}: {err}", parent.display()),
        )
    })?;

    let payload = serde_json::to_vec_pretty(value).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to serialize {}: {err}", path.display()),
        )
    })?;

    let tmp_path = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        Uuid::new_v4().simple()
    ));

    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let write_res = (|| -> std::io::Result<()> {
        let mut file = opts.open(&tmp_path)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        std::fs::rename(&tmp_path, path)?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(AppError::new(
            ErrorCode::DaemonError,
            format!("failed to write {}: {err}", path.display()),
        ));
    }

    Ok(())
}

fn read_json_optional<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let raw = std::fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// Reads `daemon.meta.json` if present and valid.
pub fn read_meta(home: &Path, session: &SessionId) -> Option<DaemonMeta> {
    read_json_optional(&meta_path(home, session))
}

/// Atomically persists `daemon.meta.json`.
pub fn write_meta(home: &Path, session: &SessionId, meta: &DaemonMeta) -> Result<(), AppError> {
    ensure_session_dir(home, session)?;
    write_json_atomic(&meta_path(home, session), meta)
}

/// Removes `daemon.meta.json` if present.
pub fn remove_meta(home: &Path, session: &SessionId) {
    let _ = std::fs::remove_file(meta_path(home, session));
}

/// Persists a daemon startup failure so a waiting client can report the exact [`AppError`].
pub fn write_startup_error(home: &Path, session: &SessionId, err: &AppError) {
    let _ = ensure_session_dir(home, session);
    let _ = write_json_atomic(&startup_error_path(home, session), err);
}

/// Reads `daemon.startup_error.json` if present and valid.
pub fn read_startup_error(home: &Path, session: &SessionId) -> Option<AppError> {
    read_json_optional(&startup_error_path(home, session))
}

/// Removes `daemon.startup_error.json` if present.
pub fn remove_startup_error(home: &Path, session: &SessionId) {
    let _ = std::fs::remove_file(startup_error_path(home, session));
}

/// Atomically writes `daemon.ready` containing the live daemon PID.
pub fn write_ready_marker(home: &Path, session: &SessionId) -> Result<(), AppError> {
    ensure_session_dir(home, session)?;
    write_json_atomic(
        &ready_path(home, session),
        &serde_json::json!({ "pid": std::process::id() }),
    )
}

/// Removes `daemon.ready` if present.
pub fn remove_ready_marker(home: &Path, session: &SessionId) {
    let _ = std::fs::remove_file(ready_path(home, session));
}

/// Returns true if `daemon.ready` exists with a live PID (PID liveness verified on Unix).
pub fn is_ready_marker_live(home: &Path, session: &SessionId) -> bool {
    let Some(val) = read_json_optional::<serde_json::Value>(&ready_path(home, session)) else {
        return false;
    };
    let Some(pid) = val.get("pid").and_then(serde_json::Value::as_u64) else {
        return false;
    };
    let Ok(pid_u32) = u32::try_from(pid) else {
        return false;
    };
    if pid_u32 == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        is_pid_alive(pid_u32)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Removes stale IPC socket/endpoint/readiness/startup-error files for a session.
pub fn cleanup_ipc_files(home: &Path, session: &SessionId) {
    let _ = std::fs::remove_file(socket_path(home, session));
    let _ = std::fs::remove_file(endpoint_file_path(home, session));
    remove_ready_marker(home, session);
    remove_startup_error(home, session);
}

/// Generates a 256-bit cryptographically random lowercase hex auth token.
pub fn generate_auth_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push(hex_nibble(byte >> 4));
        out.push(hex_nibble(byte & 0x0f));
    }
    out
}

fn hex_nibble(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'a' + (n - 10)) as char,
        _ => unreachable!(),
    }
}

/// Constant-time string comparison used for Windows loopback IPC token verification.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut diff = ab.len() ^ bb.len();
    let max_len = ab.len().max(bb.len());
    for i in 0..max_len {
        let x = ab.get(i).copied().unwrap_or(0);
        let y = bb.get(i).copied().unwrap_or(0);
        diff |= (x ^ y) as usize;
    }
    diff == 0
}

/// Checks whether a process ID is currently alive.
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        let Ok(pid_i32) = i32::try_from(pid) else {
            return false;
        };
        // SAFETY: signal 0 performs an existence/permission check without delivering a signal.
        let rc = unsafe { kill(pid_i32, 0) };
        if rc == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() != Some(3)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// Sends a termination signal to a process (`SIGTERM`, then `SIGKILL` after waiting on Unix).
pub async fn terminate_pid_gracefully(pid: u32, wait_timeout: Duration) {
    if pid == 0 {
        return;
    }
    let deadline = tokio::time::Instant::now() + wait_timeout;
    while tokio::time::Instant::now() < deadline {
        if !is_pid_alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    #[cfg(unix)]
    if let Ok(pid_i32) = i32::try_from(pid) {
        // SAFETY: best-effort SIGTERM sent only to daemon-owned child Chrome PID.
        unsafe {
            let _ = kill(pid_i32, 15);
        }
        let term_deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        while tokio::time::Instant::now() < term_deadline {
            if !is_pid_alive(pid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if is_pid_alive(pid) {
            // SAFETY: best-effort SIGKILL after SIGTERM grace expired on owned Chrome PID.
            unsafe {
                let _ = kill(pid_i32, 9);
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

pub(crate) struct LockFileGuard {
    #[cfg(unix)]
    file: std::fs::File,
    #[cfg(not(unix))]
    path: PathBuf,
    #[cfg(not(unix))]
    token: String,
}

impl LockFileGuard {
    /// Non-blocking attempt to acquire an advisory OS lock file (`flock(2)` on Unix,
    /// `create_new` lock file on Windows). Returns `Ok(None)` when contended.
    pub(crate) fn try_acquire(
        path: &Path,
        shared: bool,
        label: &str,
    ) -> Result<Option<Self>, AppError> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            use std::os::unix::fs::OpenOptionsExt;

            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .mode(0o600)
                .open(path)
                .map_err(|err| {
                    AppError::new(
                        ErrorCode::DaemonError,
                        format!("failed to open {label} {}: {err}", path.display()),
                    )
                })?;

            let op = if shared { FLOCK_SH } else { FLOCK_EX };
            // SAFETY: `file` is a valid open descriptor; non-blocking flock never stalls the caller.
            let rc = unsafe { flock(file.as_raw_fd(), op | FLOCK_NB) };
            if rc == 0 {
                if !shared {
                    let _ = file.set_len(0);
                    let _ = file.seek(SeekFrom::Start(0));
                    let body = format!("{}\n", std::process::id());
                    let _ = file.write_all(body.as_bytes());
                    let _ = file.sync_all();
                }
                return Ok(Some(Self { file }));
            }

            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::WouldBlock {
                Ok(None)
            } else {
                Err(AppError::new(
                    ErrorCode::DaemonError,
                    format!("failed to flock {label} {}: {err}", path.display()),
                ))
            }
        }

        #[cfg(not(unix))]
        {
            let _ = shared;
            let token = Uuid::new_v4().to_string();
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            match opts.open(path) {
                Ok(mut file) => {
                    let body = format!("{}\n{}\n", std::process::id(), token);
                    let _ = file.write_all(body.as_bytes());
                    let _ = file.sync_all();
                    Ok(Some(Self {
                        path: path.to_path_buf(),
                        token,
                    }))
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
                Err(err) => Err(AppError::new(
                    ErrorCode::DaemonError,
                    format!("failed to create {label} {}: {err}", path.display()),
                )),
            }
        }
    }

    /// Blocking lock acquisition with bounded retry sleep for short synchronous critical sections.
    pub(crate) fn acquire_blocking(
        path: &Path,
        shared: bool,
        timeout: Duration,
        label: &str,
    ) -> Result<Self, AppError> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Some(guard) = Self::try_acquire(path, shared, label)? {
                return Ok(guard);
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                return Err(AppError::new(
                    ErrorCode::DaemonError,
                    format!(
                        "timed out waiting for {label} {} after {}ms",
                        path.display(),
                        timeout.as_millis()
                    ),
                ));
            }
            let remaining = deadline.saturating_duration_since(now);
            std::thread::sleep(remaining.min(Duration::from_millis(25)));
        }
    }
}

impl Drop for LockFileGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            // SAFETY: `self.file` is an open file descriptor owned by this guard; unlock before close.
            unsafe {
                let _ = flock(self.file.as_raw_fd(), FLOCK_UN);
            }
        }
        #[cfg(not(unix))]
        {
            let matches = std::fs::read_to_string(&self.path)
                .ok()
                .is_some_and(|content| content.lines().nth(1) == Some(self.token.as_str()));
            if matches {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

/// Exclusive in-process and cross-process guard backed by `daemon.lock`.
pub struct SessionLock {
    // Declared before `_in_process` so the OS file lock is released before waking same-process waiters.
    _file: LockFileGuard,
    _in_process: OwnedMutexGuard<()>,
}

/// Exclusive in-process and cross-process guard backed by `state/external-windows.lock`.
pub struct ExternalWindowLock {
    // Declared before `_in_process` so the OS file lock is released before waking same-process waiters.
    _file: LockFileGuard,
    _in_process: OwnedMutexGuard<()>,
}

fn in_process_lock(path: &Path) -> Arc<Mutex<()>> {
    let map = IN_PROCESS_LOCKS.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(
        guard
            .entry(path.to_path_buf())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
}

async fn acquire_named_lock(
    path: PathBuf,
    timeout: Duration,
    label: &str,
) -> Result<(LockFileGuard, OwnedMutexGuard<()>), AppError> {
    let proc_mutex = in_process_lock(&path);
    let deadline = tokio::time::Instant::now() + timeout;

    let in_process = tokio::time::timeout(timeout, proc_mutex.lock_owned())
        .await
        .map_err(|_| {
            AppError::new(
                ErrorCode::DaemonError,
                format!(
                    "timed out acquiring {label} {} after {}ms",
                    path.display(),
                    timeout.as_millis()
                ),
            )
        })?;

    loop {
        if let Some(file_guard) = LockFileGuard::try_acquire(&path, false, label)? {
            return Ok((file_guard, in_process));
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(AppError::new(
                ErrorCode::DaemonError,
                format!(
                    "timed out waiting for {label} {} after {}ms",
                    path.display(),
                    timeout.as_millis()
                ),
            ));
        }
        // Never steal a lock after a short timeout; always back off before retrying.
        let remaining = deadline.saturating_duration_since(now);
        tokio::time::sleep(remaining.min(Duration::from_millis(25))).await;
    }
}

impl SessionLock {
    /// Acquires `sessions/<session>/daemon.lock`, waiting up to `timeout`.
    ///
    /// Uses OS advisory `flock(2)` on Unix (never unlinking the lock inode and never stealing a
    /// live lock) alongside a process-local `tokio::sync::Mutex`.
    pub async fn acquire(
        home: &Path,
        session: &SessionId,
        timeout: Duration,
    ) -> Result<Self, AppError> {
        ensure_session_dir(home, session)?;
        let (file, in_process) =
            acquire_named_lock(lock_path(home, session), timeout, "daemon lock").await?;
        Ok(Self {
            _file: file,
            _in_process: in_process,
        })
    }
}

impl ExternalWindowLock {
    /// Acquires `state/external-windows.lock`, waiting up to `timeout`.
    pub async fn acquire(home: &Path, timeout: Duration) -> Result<Self, AppError> {
        ensure_private_dir(&state_dir(home), "state directory")?;
        let (file, in_process) = acquire_named_lock(
            external_windows_lock_path(home),
            timeout,
            "external windows lock",
        )
        .await?;
        Ok(Self {
            _file: file,
            _in_process: in_process,
        })
    }
}

/// Returns current UNIX epoch time in milliseconds.
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_millis() as u64
}

/// Writes one newline-delimited JSON payload to an IPC stream and flushes.
pub async fn write_ipc_line<W: AsyncWriteExt + Unpin, T: Serialize>(
    writer: &mut W,
    value: &T,
) -> Result<(), AppError> {
    let mut line = serde_json::to_vec(value).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to serialize IPC message: {err}"),
        )
    })?;
    line.push(b'\n');
    writer.write_all(&line).await.map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to write IPC message: {err}"),
        )
    })?;
    writer.flush().await.map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to flush IPC message: {err}"),
        )
    })
}

/// Reads one newline-delimited JSON payload from a buffered IPC stream with a hard byte bound.
///
/// Returns `Ok(None)` on clean EOF with zero bytes read.
pub async fn read_ipc_line<R: AsyncBufReadExt + Unpin, T: DeserializeOwned>(
    reader: &mut R,
) -> Result<Option<T>, AppError> {
    let mut buf = Vec::new();
    let mut limited = reader.take((MAX_IPC_LINE_BYTES + 1) as u64);
    let n = limited.read_until(b'\n', &mut buf).await.map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to read IPC message: {err}"),
        )
    })?;
    if n == 0 {
        return Ok(None);
    }
    let has_newline = buf.ends_with(b"\n");
    let trimmed_bytes = if has_newline {
        &buf[..buf.len() - 1]
    } else {
        buf.as_slice()
    };
    let trimmed_bytes = trimmed_bytes.strip_suffix(b"\r").unwrap_or(trimmed_bytes);
    if (!has_newline && buf.len() > MAX_IPC_LINE_BYTES) || trimmed_bytes.len() > MAX_IPC_LINE_BYTES
    {
        return Err(AppError::new(
            ErrorCode::DaemonError,
            "IPC message exceeded maximum 16 MiB size limit",
        ));
    }
    let line = std::str::from_utf8(trimmed_bytes).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("IPC message is not valid UTF-8: {err}"),
        )
    })?;
    let parsed = serde_json::from_str::<T>(line.trim_end()).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to decode IPC message: {err}"),
        )
    })?;
    Ok(Some(parsed))
}

/// Platform IPC stream (`UnixStream` on Unix, `TcpStream` on Windows).
#[cfg(unix)]
pub type IpcStream = tokio::net::UnixStream;
#[cfg(not(unix))]
pub type IpcStream = tokio::net::TcpStream;

/// Bound platform IPC listener with automatic cleanup on drop.
pub struct IpcListener {
    #[cfg(unix)]
    listener: tokio::net::UnixListener,
    #[cfg(not(unix))]
    listener: tokio::net::TcpListener,
    cleanup_path: PathBuf,
    expected_token: Option<String>,
}

impl IpcListener {
    /// Binds the session IPC listener (`0600` Unix socket on Unix; `127.0.0.1:0` + token on Windows).
    pub async fn bind(home: &Path, session: &SessionId) -> Result<Self, AppError> {
        ensure_session_dir(home, session)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let path = socket_path(home, session);
            if path.as_os_str().len() > MAX_UNIX_SOCKET_PATH_LEN {
                return Err(AppError::new(
                    ErrorCode::DaemonError,
                    format!(
                        "Unix socket path too long ({} bytes > {MAX_UNIX_SOCKET_PATH_LEN}): {}",
                        path.as_os_str().len(),
                        path.display()
                    ),
                )
                .with_hint("Set MANUAL_BROWSER_HOME to a shorter directory path."));
            }

            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    AppError::new(
                        ErrorCode::DaemonError,
                        format!(
                            "failed to create Unix socket parent directory {}: {err}",
                            parent.display()
                        ),
                    )
                })?;
                if parent.starts_with(home) {
                    let _ =
                        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
                }
            }

            if path.exists() {
                if tokio::net::UnixStream::connect(&path).await.is_ok() {
                    return Err(already_running_err(session));
                }
                let _ = std::fs::remove_file(&path);
            }

            let listener = tokio::net::UnixListener::bind(&path).map_err(|err| {
                AppError::new(
                    ErrorCode::DaemonError,
                    format!("failed to bind Unix socket {}: {err}", path.display()),
                )
            })?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(
                |err| {
                    let _ = std::fs::remove_file(&path);
                    AppError::new(
                        ErrorCode::DaemonError,
                        format!("failed to chmod 0600 on {}: {err}", path.display()),
                    )
                },
            )?;

            Ok(Self {
                listener,
                cleanup_path: path,
                expected_token: None,
            })
        }

        #[cfg(not(unix))]
        {
            let ep_path = endpoint_file_path(home, session);
            if ep_path.exists() && try_probe_ipc(home, session).await {
                return Err(already_running_err(session));
            }
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|err| {
                    AppError::new(
                        ErrorCode::DaemonError,
                        format!("failed to bind Windows loopback IPC listener: {err}"),
                    )
                })?;
            let port = listener
                .local_addr()
                .map_err(|err| {
                    AppError::new(
                        ErrorCode::DaemonError,
                        format!("failed to read IPC listener address: {err}"),
                    )
                })?
                .port();
            let token = generate_auth_token();
            let info = EndpointInfo {
                host: "127.0.0.1".to_string(),
                port,
                token: token.clone(),
            };
            write_json_atomic(&ep_path, &info)?;

            Ok(Self {
                listener,
                cleanup_path: ep_path,
                expected_token: Some(token),
            })
        }
    }

    /// Accepts the next incoming client connection.
    pub async fn accept(&self) -> Result<IpcStream, AppError> {
        let (stream, _) = self.listener.accept().await.map_err(|err| {
            AppError::new(ErrorCode::DaemonError, format!("IPC accept failed: {err}"))
        })?;
        Ok(stream)
    }

    /// Returns the expected auth token on Windows (or `None` on Unix sockets).
    pub fn expected_token(&self) -> Option<&str> {
        self.expected_token.as_deref()
    }
}

impl Drop for IpcListener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.cleanup_path);
    }
}

/// Connects to an existing session daemon, returning the stream and optional Windows auth token.
pub async fn connect_ipc(
    home: &Path,
    session: &SessionId,
    timeout: Duration,
) -> Result<(IpcStream, Option<String>), AppError> {
    #[cfg(unix)]
    {
        let path = socket_path(home, session);
        let stream = tokio::time::timeout(timeout, tokio::net::UnixStream::connect(&path))
            .await
            .map_err(|_| {
                AppError::new(
                    ErrorCode::DaemonError,
                    format!("timed out connecting to Unix socket {}", path.display()),
                )
            })?
            .map_err(|err| {
                let msg = format!("failed connecting to Unix socket {}: {err}", path.display());
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) {
                    daemon_absent_err(msg)
                } else {
                    AppError::new(ErrorCode::DaemonError, msg)
                }
            })?;
        Ok((stream, None))
    }

    #[cfg(not(unix))]
    {
        let ep_path = endpoint_file_path(home, session);
        let info: EndpointInfo = read_json_optional(&ep_path).ok_or_else(|| {
            daemon_absent_err(format!(
                "missing or invalid IPC endpoint file {}",
                ep_path.display()
            ))
        })?;
        let stream = tokio::time::timeout(
            timeout,
            tokio::net::TcpStream::connect((info.host.as_str(), info.port)),
        )
        .await
        .map_err(|_| {
            AppError::new(
                ErrorCode::DaemonError,
                format!(
                    "timed out connecting to daemon endpoint {}:{}",
                    info.host, info.port
                ),
            )
        })?
        .map_err(|err| {
            let msg = format!(
                "failed connecting to daemon endpoint {}:{}: {err}",
                info.host, info.port
            );
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) {
                daemon_absent_err(msg)
            } else {
                AppError::new(ErrorCode::DaemonError, msg)
            }
        })?;
        Ok((stream, Some(info.token)))
    }
}

/// Attempts a quick connection probe to check whether the daemon listener is currently accepting.
pub async fn try_probe_ipc(home: &Path, session: &SessionId) -> bool {
    connect_ipc(home, session, Duration::from_millis(250))
        .await
        .is_ok()
}

/// Reads an IPC line from a stream using `BufReader`.
pub fn split_ipc_stream(
    stream: IpcStream,
) -> (
    BufReader<tokio::io::ReadHalf<IpcStream>>,
    tokio::io::WriteHalf<IpcStream>,
) {
    let (read_half, write_half) = tokio::io::split(stream);
    (BufReader::new(read_half), write_half)
}

/// Helper used by Windows endpoint code and cross-platform tests.
#[allow(dead_code)]
pub fn parse_endpoint_json(raw: &str) -> Result<EndpointInfo, AppError> {
    serde_json::from_str(raw).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("invalid endpoint JSON: {err}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_auth_token_and_constant_time_eq() {
        let t1 = generate_auth_token();
        let t2 = generate_auth_token();
        assert_eq!(t1.len(), 64);
        assert!(t1.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(t1, t2);
        assert!(constant_time_eq(&t1, &t1));
        assert!(!constant_time_eq(&t1, &t2));
        assert!(!constant_time_eq("abc", "abcd"));
    }

    #[test]
    fn test_endpoint_json_roundtrip() {
        let info = EndpointInfo {
            host: "127.0.0.1".to_string(),
            port: 49152,
            token: generate_auth_token(),
        };
        let encoded = serde_json::to_string(&info).unwrap();
        let decoded = parse_endpoint_json(&encoded).unwrap();
        assert_eq!(decoded.host, "127.0.0.1");
        assert_eq!(decoded.port, 49152);
        assert!(constant_time_eq(&decoded.token, &info.token));
    }

    #[tokio::test]
    async fn test_read_ipc_line_rejects_oversized_without_newline() {
        let oversized = vec![b'a'; MAX_IPC_LINE_BYTES + 128];
        let mut reader = BufReader::new(std::io::Cursor::new(oversized));
        let err = read_ipc_line::<_, serde_json::Value>(&mut reader)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::DaemonError);
        assert!(
            err.message.contains("16 MiB"),
            "unexpected error: {}",
            err.message
        );
    }

    #[tokio::test]
    async fn test_session_lock_not_stolen_and_releases_on_drop() {
        let short_id = &Uuid::new_v4().simple().to_string()[..8];
        let home = std::env::temp_dir().join(format!("mb-lock-{short_id}"));
        let session = SessionId::parse("locktest").unwrap();

        let guard = SessionLock::acquire(&home, &session, Duration::from_secs(2))
            .await
            .unwrap();
        let err = SessionLock::acquire(&home, &session, Duration::from_millis(150))
            .await
            .err()
            .expect("second acquire must time out while lock is held");
        assert_eq!(err.code, ErrorCode::DaemonError);

        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            // Independent open file description must also see OS flock contention.
            let independent = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(lock_path(&home, &session))
                .unwrap();
            // SAFETY: testing non-blocking exclusive flock on valid fd owned by this test.
            let rc = unsafe { flock(independent.as_raw_fd(), FLOCK_EX | FLOCK_NB) };
            assert_ne!(rc, 0, "independent fd must observe active OS flock");
        }

        drop(guard);

        let reacquired = SessionLock::acquire(&home, &session, Duration::from_secs(1))
            .await
            .expect("lock must reacquire cleanly immediately after drop");
        drop(reacquired);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_long_session_socket_path_binds_within_sun_len() {
        let short_id = &Uuid::new_v4().simple().to_string()[..8];
        let home = std::env::temp_dir().join(format!(
            "mb-long-home-{short_id}-abcdefghijklmnopqrstuvwxyz0123456789"
        ));
        let session = SessionId::parse(&"a".repeat(64)).unwrap();

        let sock = socket_path(&home, &session);
        assert!(
            sock.as_os_str().len() <= MAX_UNIX_SOCKET_PATH_LEN,
            "socket path exceeds SUN_LEN ({} > {}): {}",
            sock.as_os_str().len(),
            MAX_UNIX_SOCKET_PATH_LEN,
            sock.display()
        );

        let listener = IpcListener::bind(&home, &session).await.unwrap();
        let (_stream, _token) = connect_ipc(&home, &session, Duration::from_secs(1))
            .await
            .unwrap();
        drop(listener);
        cleanup_ipc_files(&home, &session);
        assert!(!sock.exists());

        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn test_external_window_registry_hashes_ws_url_caps_and_prunes() {
        let short_id = &Uuid::new_v4().simple().to_string()[..8];
        let home = std::env::temp_dir().join(format!("mb-extwin-{short_id}"));
        let secret_ws = "ws://127.0.0.1:9222/devtools/browser/super-secret-token";

        {
            let _lock = ExternalWindowLock::acquire(&home, Duration::from_secs(2))
                .await
                .unwrap();
            upsert_external_window_targets(
                &home,
                secret_ws,
                Some(7),
                &[],
                &["T1".to_string(), "T2".to_string(), "T1".to_string()],
            )
            .unwrap();
        }

        let raw = std::fs::read_to_string(external_windows_path(&home)).unwrap();
        assert!(
            !raw.contains(secret_ws) && !raw.contains("super-secret-token"),
            "external-windows.json must never store raw ws_url secrets: {raw}"
        );

        let entry = read_external_window_entry(&home, secret_ws).unwrap();
        assert_eq!(entry.window_id, Some(7));
        assert_eq!(entry.target_ids, vec!["T1".to_string(), "T2".to_string()]);

        // Upsert with live_target_ids prunes dead T1 and adds T3.
        {
            let _lock = ExternalWindowLock::acquire(&home, Duration::from_secs(2))
                .await
                .unwrap();
            upsert_external_window_targets(
                &home,
                secret_ws,
                None,
                &["T2".to_string(), "T3".to_string()],
                &["T3".to_string()],
            )
            .unwrap();
        }
        let updated = read_external_window_entry(&home, secret_ws).unwrap();
        assert_eq!(updated.window_id, Some(7));
        assert_eq!(updated.target_ids, vec!["T2".to_string(), "T3".to_string()]);

        // Cap at MAX_EXTERNAL_WINDOW_BROWSERS (16).
        {
            let _lock = ExternalWindowLock::acquire(&home, Duration::from_secs(2))
                .await
                .unwrap();
            for i in 0..20 {
                let ws = format!("ws://127.0.0.1:{}/devtools/browser/{i}", 10000 + i);
                replace_external_window_entry(&home, &ws, Some(i as i64), &[format!("X{i}")])
                    .unwrap();
            }
        }
        let reg: ExternalWindowRegistry =
            read_json_optional(&external_windows_path(&home)).unwrap();
        assert_eq!(reg.browsers.len(), MAX_EXTERNAL_WINDOW_BROWSERS);

        // Pruning last target removes the browser entry completely.
        let latest_ws = "ws://127.0.0.1:10019/devtools/browser/19";
        assert!(read_external_window_entry(&home, latest_ws).is_some());
        prune_external_window_targets(&home, latest_ws, &["X19".to_string()])
            .await
            .unwrap();
        assert!(read_external_window_entry(&home, latest_ws).is_none());

        // Sibling session meta discovery matches ws_url and excludes daemon-owned Chrome.
        let s1 = SessionId::parse("ext-a").unwrap();
        let s2 = SessionId::parse("owned-b").unwrap();
        let make_meta = |ws: &str, owned_chrome_pid: Option<u32>, targets: Vec<&str>| DaemonMeta {
            pid: 1,
            binary_version: "0.2.0".to_string(),
            connection_mode: crate::config::ConnectionMode::DefaultReuse,
            ws_url: ws.to_string(),
            owned_targets: targets.into_iter().map(ToString::to_string).collect(),
            target_id: None,
            last_url: None,
            pace: crate::config::PacePreset::Natural,
            explicit_pace: None,
            seed: 1,
            owned_chrome_pid,
            isolated_dir: None,
            window_id: Some(9),
            preset_name: None,
            preset_path: None,
            preset_binding: None,
            handoff_pending: None,
            exploring: false,
        };
        write_meta(&home, &s1, &make_meta(secret_ws, None, vec!["S1", "S2"])).unwrap();
        write_meta(&home, &s2, &make_meta(secret_ws, Some(999), vec!["O1"])).unwrap();
        assert_eq!(
            collect_sibling_session_targets(&home, secret_ws),
            vec!["S1".to_string(), "S2".to_string()]
        );

        let _ = std::fs::remove_dir_all(&home);
    }
}
