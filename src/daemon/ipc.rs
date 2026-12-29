use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rand::RngCore;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, OwnedMutexGuard};
use uuid::Uuid;

use crate::config::SessionId;
use crate::daemon::protocol::{DaemonMeta, EndpointInfo};
use crate::error::{AppError, ErrorCode};

const MAX_IPC_LINE_BYTES: usize = 16 * 1024 * 1024;
const STALE_LOCK_FALLBACK_AGE: Duration = Duration::from_secs(10);
const DEAD_PID_LOCK_GRACE: Duration = Duration::from_millis(500);
#[cfg(unix)]
const MAX_UNIX_SOCKET_PATH_LEN: usize = 103;

static IN_PROCESS_LOCKS: OnceLock<std::sync::Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
    OnceLock::new();

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: std::ffi::c_int, sig: std::ffi::c_int) -> std::ffi::c_int;
}

/// Returns `sessions/<session>` under `home`.
pub fn session_dir(home: &Path, session: &SessionId) -> PathBuf {
    home.join("sessions").join(session.as_str())
}

/// Returns the Unix domain socket path for a session.
pub fn socket_path(home: &Path, session: &SessionId) -> PathBuf {
    session_dir(home, session).join("daemon.sock")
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

/// Returns the daemon stderr log path (`daemon.log`).
pub fn daemon_log_path(home: &Path, session: &SessionId) -> PathBuf {
    session_dir(home, session).join("daemon.log")
}

/// Returns the default screenshots output directory (`$MANUAL_BROWSER_HOME/screenshots`).
pub fn screenshots_dir(home: &Path) -> PathBuf {
    home.join("screenshots")
}

/// Ensures the session directory exists with restrictive permissions on Unix (`0700`).
pub fn ensure_session_dir(home: &Path, session: &SessionId) -> Result<PathBuf, AppError> {
    let dir = session_dir(home, session);
    std::fs::create_dir_all(&dir).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!(
                "failed to create session directory {}: {err}",
                dir.display()
            ),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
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

/// Removes stale IPC socket/endpoint/startup-error files for a session.
pub fn cleanup_ipc_files(home: &Path, session: &SessionId) {
    let _ = std::fs::remove_file(socket_path(home, session));
    let _ = std::fs::remove_file(endpoint_file_path(home, session));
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

struct LockFileGuard {
    path: PathBuf,
    token: String,
}

impl Drop for LockFileGuard {
    fn drop(&mut self) {
        let matches = std::fs::read_to_string(&self.path)
            .ok()
            .is_some_and(|content| content.lines().nth(1) == Some(self.token.as_str()));
        if matches {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Exclusive in-process and cross-process guard backed by `daemon.lock`.
pub struct SessionLock {
    // Declared before `_in_process` so the lockfile is removed before waking same-process waiters.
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

impl SessionLock {
    /// Acquires `sessions/<session>/daemon.lock`, waiting up to `timeout`.
    pub async fn acquire(
        home: &Path,
        session: &SessionId,
        timeout: Duration,
    ) -> Result<Self, AppError> {
        ensure_session_dir(home, session)?;
        let path = lock_path(home, session);
        let proc_mutex = in_process_lock(&path);
        let deadline = tokio::time::Instant::now() + timeout;

        let in_process = tokio::time::timeout(timeout, proc_mutex.lock_owned())
            .await
            .map_err(|_| {
                AppError::new(
                    ErrorCode::DaemonError,
                    format!(
                        "timed out acquiring session lock {} after {}ms",
                        path.display(),
                        timeout.as_millis()
                    ),
                )
            })?;

        let token = Uuid::new_v4().to_string();
        loop {
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }

            match opts.open(&path) {
                Ok(mut file) => {
                    let body = format!("{}\n{}\n", std::process::id(), token);
                    let _ = file.write_all(body.as_bytes());
                    let _ = file.sync_all();
                    return Ok(Self {
                        _file: LockFileGuard { path, token },
                        _in_process: in_process,
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    if should_reclaim_stale_lock(&path) {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    let now = tokio::time::Instant::now();
                    if now >= deadline {
                        return Err(AppError::new(
                            ErrorCode::DaemonError,
                            format!(
                                "timed out waiting for daemon lock {} after {}ms",
                                path.display(),
                                timeout.as_millis()
                            ),
                        ));
                    }
                    let remaining = deadline.saturating_duration_since(now);
                    tokio::time::sleep(remaining.min(Duration::from_millis(25))).await;
                }
                Err(err) => {
                    return Err(AppError::new(
                        ErrorCode::DaemonError,
                        format!("failed to create daemon lock {}: {err}", path.display()),
                    ));
                }
            }
        }
    }
}

fn should_reclaim_stale_lock(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return true;
    };
    let age = metadata
        .modified()
        .ok()
        .and_then(|mtime| SystemTime::now().duration_since(mtime).ok())
        .unwrap_or(Duration::ZERO);
    if age >= STALE_LOCK_FALLBACK_AGE {
        return true;
    }

    if age < DEAD_PID_LOCK_GRACE {
        return false;
    }

    if let Ok(contents) = std::fs::read_to_string(path) {
        if let Some(pid_line) = contents.lines().next() {
            if let Ok(pid) = pid_line.trim().parse::<u32>() {
                #[cfg(unix)]
                {
                    if !is_pid_alive(pid) {
                        return true;
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = pid;
                }
            }
        }
    }
    false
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

/// Reads one newline-delimited JSON payload from a buffered IPC stream.
///
/// Returns `Ok(None)` on clean EOF with zero bytes read.
pub async fn read_ipc_line<R: AsyncBufReadExt + Unpin, T: DeserializeOwned>(
    reader: &mut R,
) -> Result<Option<T>, AppError> {
    let mut line = String::new();
    let n = reader.read_line(&mut line).await.map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to read IPC message: {err}"),
        )
    })?;
    if n == 0 {
        return Ok(None);
    }
    if line.len() > MAX_IPC_LINE_BYTES {
        return Err(AppError::new(
            ErrorCode::DaemonError,
            "IPC message exceeded maximum 16 MiB size limit",
        ));
    }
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

            if path.exists() {
                if tokio::net::UnixStream::connect(&path).await.is_ok() {
                    return Err(AppError::new(
                        ErrorCode::DaemonError,
                        format!("daemon is already running for session {}", session.as_str()),
                    ));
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
                AppError::new(
                    ErrorCode::DaemonError,
                    format!("failed connecting to Unix socket {}: {err}", path.display()),
                )
            })?;
        Ok((stream, None))
    }

    #[cfg(not(unix))]
    {
        let ep_path = endpoint_file_path(home, session);
        let info: EndpointInfo = read_json_optional(&ep_path).ok_or_else(|| {
            AppError::new(
                ErrorCode::DaemonError,
                format!("missing or invalid IPC endpoint file {}", ep_path.display()),
            )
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
            AppError::new(
                ErrorCode::DaemonError,
                format!(
                    "failed connecting to daemon endpoint {}:{}: {err}",
                    info.host, info.port
                ),
            )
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
}
