use std::future::Future;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::config::{ConnectionMode, SessionId, resolve_home_dir};
use crate::daemon::ipc::{
    SessionLock, cleanup_ipc_files, connect_ipc, daemon_log_path, ensure_session_dir,
    is_daemon_absent_error, is_ready_marker_live, read_ipc_line, read_meta, read_startup_error,
    remove_ready_marker, remove_startup_error, split_ipc_stream, try_probe_ipc, write_ipc_line,
};
#[cfg(unix)]
use crate::daemon::ipc::{is_pid_alive, remove_meta};
use crate::daemon::protocol::{DaemonCommand, DaemonStartOpts, IpcRequest, IpcResponse};
use crate::error::{AppError, ErrorCode};

const READY_POLL_INTERVAL: Duration = Duration::from_millis(25);
const SHUTDOWN_WAIT_TIMEOUT: Duration = Duration::from_secs(3);

/// Sends a single IPC request to an already-running daemon without spawning one.
pub async fn send_once(
    home: &Path,
    session: &SessionId,
    req: &IpcRequest,
    timeout: Duration,
) -> Result<IpcResponse, AppError> {
    let (stream, auth_token) = connect_ipc(home, session, timeout).await?;
    let mut outbound = req.clone();
    if auth_token.is_some() {
        outbound.token = auth_token;
    }

    let (mut reader, mut writer) = split_ipc_stream(stream);
    tokio::time::timeout(timeout, async {
        write_ipc_line(&mut writer, &outbound).await?;
        match read_ipc_line::<_, IpcResponse>(&mut reader).await? {
            Some(resp) => Ok(resp),
            None => Err(AppError::new(
                ErrorCode::DaemonError,
                format!("daemon closed connection without responding to {}", req.id),
            )),
        }
    })
    .await
    .map_err(|_| timeout_error_for_command(&req.command, timeout))?
}

fn timeout_error_for_command(command: &DaemonCommand, timeout: Duration) -> AppError {
    let hint = match command {
        DaemonCommand::Fill { .. } | DaemonCommand::Type { .. } => {
            "The daemon may still be finishing typing in Chrome. Run `manual-browser snapshot -i` to check the field before retrying so text is not duplicated, or pass `--timeout <ms>` for very long inputs."
        }
        DaemonCommand::Click { .. }
        | DaemonCommand::DblClick { .. }
        | DaemonCommand::Hover { .. }
        | DaemonCommand::Press { .. }
        | DaemonCommand::Scroll { .. }
        | DaemonCommand::Open { .. }
        | DaemonCommand::Back
        | DaemonCommand::Forward
        | DaemonCommand::Reload { .. }
        | DaemonCommand::TabNew { .. }
        | DaemonCommand::TabUse { .. }
        | DaemonCommand::TabClose { .. } => {
            "The daemon may still be completing the action in Chrome. Inspect page state with `manual-browser snapshot -i` or `get url` before retrying, or pass `--timeout <ms>`."
        }
        _ => "Increase `--timeout <ms>` or check session state with `manual-browser status`.",
    };

    AppError::new(
        ErrorCode::DaemonError,
        format!(
            "timed out waiting for daemon response after {}ms",
            timeout.as_millis()
        ),
    )
    .with_hint(hint)
}

/// Sends an IPC request to an already-running daemon without spawning one.
///
/// Returns `Ok(None)` when no daemon listener is present, and returns `Err` for
/// post-connect or unexpected IPC errors so callers never spawn a duplicate.
pub async fn send_without_spawn(
    home: &Path,
    session: &SessionId,
    req: &IpcRequest,
    timeout: Duration,
) -> Result<Option<IpcResponse>, AppError> {
    match send_once(home, session, req, timeout).await {
        Ok(resp) => Ok(Some(resp)),
        Err(err) if is_daemon_absent_error(&err) => Ok(None),
        Err(err) => Err(err),
    }
}

/// Cleans up stale IPC, metadata, and isolated-profile files for a session whose daemon is absent.
///
/// On Unix, verifies the recorded daemon PID is no longer alive before removing files or
/// deleting an isolated Chrome directory. On non-Unix targets, skips destructive cleanup.
pub fn cleanup_dead_session(home: &Path, session: &SessionId) {
    #[cfg(unix)]
    {
        if let Some(meta) = read_meta(home, session) {
            if !is_pid_alive(meta.pid) {
                if let Some(dir) = meta.isolated_dir {
                    let _ = std::fs::remove_dir_all(dir);
                }
                cleanup_ipc_files(home, session);
                remove_meta(home, session);
            }
        } else {
            cleanup_ipc_files(home, session);
        }
    }
    #[cfg(not(unix))]
    {
        // Avoid destructive cleanup on non-Unix without verified PID liveness checks.
        let _ = (home, session);
    }
}

/// Sends an IPC request, auto-spawning the detached `__daemon` process under `daemon.lock` if needed.
pub async fn send_or_spawn(
    session: &SessionId,
    start_opts: &DaemonStartOpts,
    req: IpcRequest,
    timeout: Duration,
) -> Result<IpcResponse, AppError> {
    send_or_spawn_with_spawner(session, start_opts, req, timeout, spawn_detached_daemon).await
}

/// Sends an IPC request using an injectable daemon spawner closure guarded by `daemon.lock`.
///
/// Exposed for deterministic in-process concurrency testing before CLI `__daemon` wiring.
pub async fn send_or_spawn_with_spawner<F, Fut>(
    session: &SessionId,
    start_opts: &DaemonStartOpts,
    req: IpcRequest,
    timeout: Duration,
    spawner: F,
) -> Result<IpcResponse, AppError>
where
    F: Fn(DaemonStartOpts) -> Fut,
    Fut: Future<Output = Result<(), AppError>>,
{
    let home = resolve_home_dir();

    // Fast path: reuse running daemon if version matches.
    let version_mismatch =
        read_meta(&home, session).is_some_and(|meta| meta.binary_version != req.client_version);
    if !version_mismatch {
        match send_once(&home, session, &req, timeout).await {
            Ok(resp) if !is_version_mismatch_response(&resp) => return Ok(resp),
            Ok(_) => {}
            Err(err) if is_daemon_absent_error(&err) => {}
            // Never spawn or retry when a live daemon accepted the connection/request.
            Err(err) => return Err(err),
        }
    }

    // Acquire exclusive cold-spawn lock and double-check before spawning a daemon.
    let lock_timeout = timeout.max(Duration::from_secs(10));
    let _lock = SessionLock::acquire(&home, session, lock_timeout).await?;

    let still_mismatched =
        read_meta(&home, session).is_some_and(|meta| meta.binary_version != req.client_version);
    if still_mismatched && try_probe_ipc(&home, session).await {
        restart_for_version_mismatch(&home, session, &req.client_version).await;
    } else {
        match send_once(&home, session, &req, timeout).await {
            Ok(resp) if is_version_mismatch_response(&resp) => {
                restart_for_version_mismatch(&home, session, &req.client_version).await;
            }
            Ok(resp) => return Ok(resp),
            Err(err) if is_daemon_absent_error(&err) => {}
            // A live daemon may be busy executing a slow request; never spawn a duplicate.
            Err(err) => return Err(err),
        }
    }

    remove_startup_error(&home, session);
    remove_ready_marker(&home, session);
    spawner(start_opts.clone()).await?;
    let ready_timeout = Duration::from_millis(
        start_opts
            .connect_timeout_ms
            .saturating_add(2_000)
            .max(5_000),
    );
    wait_for_daemon_ready(&home, session, ready_timeout).await?;
    drop(_lock);

    match send_once(&home, session, &req, timeout).await {
        Ok(resp) => Ok(resp),
        Err(err) => {
            if let Some(startup_err) = read_startup_error(&home, session) {
                Err(startup_err)
            } else {
                Err(err)
            }
        }
    }
}

fn is_version_mismatch_response(resp: &IpcResponse) -> bool {
    resp.error
        .as_ref()
        .and_then(|e| e.details.as_ref())
        .and_then(|d| d.get("reason"))
        .and_then(serde_json::Value::as_str)
        == Some("version_mismatch")
}

async fn restart_for_version_mismatch(home: &Path, session: &SessionId, client_version: &str) {
    let mut shutdown_req = IpcRequest::new(DaemonCommand::Shutdown {
        retain_target: true,
    });
    shutdown_req.client_version = client_version.to_string();
    let _ = send_once(home, session, &shutdown_req, SHUTDOWN_WAIT_TIMEOUT).await;

    let deadline = tokio::time::Instant::now() + SHUTDOWN_WAIT_TIMEOUT;
    while tokio::time::Instant::now() < deadline {
        if !try_probe_ipc(home, session).await {
            break;
        }
        tokio::time::sleep(READY_POLL_INTERVAL).await;
    }
    cleanup_ipc_files(home, session);
}

async fn wait_for_daemon_ready(
    home: &Path,
    session: &SessionId,
    timeout: Duration,
) -> Result<(), AppError> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if is_ready_marker_live(home, session) && try_probe_ipc(home, session).await {
            return Ok(());
        }
        if let Some(startup_err) = read_startup_error(home, session) {
            return Err(startup_err);
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            if let Some(startup_err) = read_startup_error(home, session) {
                return Err(startup_err);
            }
            return Err(AppError::new(
                ErrorCode::DaemonError,
                format!(
                    "daemon for session {} failed to become ready within {}ms",
                    session.as_str(),
                    timeout.as_millis()
                ),
            ));
        }
        let remaining = deadline.saturating_duration_since(now);
        tokio::time::sleep(remaining.min(READY_POLL_INTERVAL)).await;
    }
}

async fn spawn_detached_daemon(opts: DaemonStartOpts) -> Result<(), AppError> {
    let exe = std::env::current_exe().map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to resolve current executable for daemon spawn: {err}"),
        )
    })?;
    let home = resolve_home_dir();
    ensure_session_dir(&home, &opts.session)?;

    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(daemon_log_path(&home, &opts.session))
        .map_err(|err| {
            AppError::new(
                ErrorCode::DaemonError,
                format!("failed to open daemon log file: {err}"),
            )
        })?;

    let mut cmd = Command::new(exe);
    cmd.arg("__daemon")
        .arg("--session")
        .arg(opts.session.as_str())
        .arg("--connect-timeout")
        .arg(opts.connect_timeout_ms.to_string())
        .arg("--idle-timeout-secs")
        .arg(opts.idle_timeout_secs.to_string());

    if let Some(pace) = opts.explicit_pace {
        cmd.arg("--pace").arg(pace.as_str());
    }
    if let Some(ref preset) = opts.preset {
        cmd.arg("--preset").arg(preset);
    }
    if opts.exploring {
        cmd.arg("--explore");
    }
    if let Some(ref project_dir) = opts.project_presets_dir {
        cmd.arg("--project-presets-dir").arg(project_dir);
    }

    match &opts.connection_mode {
        ConnectionMode::DefaultReuse => {}
        ConnectionMode::Profile(p) => {
            cmd.arg("--profile").arg(p);
        }
        ConnectionMode::Isolated => {
            cmd.arg("--isolated");
        }
        ConnectionMode::Cdp(endpoint) => {
            cmd.arg("--cdp").arg(endpoint);
        }
    }

    if let Some(seed) = opts.seed {
        cmd.arg("--seed").arg(seed.to_string());
    }
    if let Some(ref chrome_path) = opts.chrome_path {
        cmd.arg("--chrome-path").arg(chrome_path);
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log_file));

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    cmd.spawn().map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to spawn detached daemon process: {err}"),
        )
    })?;
    Ok(())
}

/// Closes all active sessions stored under `home/sessions/` and cleans stale state files.
pub async fn close_all_sessions(home: &Path) -> Result<usize, AppError> {
    let sessions_root = home.join("sessions");
    let entries = match std::fs::read_dir(&sessions_root) {
        Ok(rd) => rd,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(err) => {
            return Err(AppError::new(
                ErrorCode::DaemonError,
                format!(
                    "failed to read sessions directory {}: {err}",
                    sessions_root.display()
                ),
            ));
        }
    };

    let mut closed_count = 0usize;
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Ok(session) = SessionId::parse(name_str) else {
            continue;
        };

        let req = IpcRequest::new(DaemonCommand::Close { keep_tab: false });
        match send_once(home, &session, &req, Duration::from_secs(5)).await {
            Ok(resp) if resp.ok => {
                closed_count += 1;
                let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                while tokio::time::Instant::now() < deadline {
                    if !try_probe_ipc(home, &session).await {
                        break;
                    }
                    tokio::time::sleep(READY_POLL_INTERVAL).await;
                }
            }
            Err(err) if is_daemon_absent_error(&err) => {
                cleanup_dead_session(home, &session);
            }
            _ => {}
        }
    }

    Ok(closed_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_timeout_error_for_command_provides_safe_hints() {
        let fill_err = timeout_error_for_command(
            &DaemonCommand::Fill {
                ref_id: "@e1".to_string(),
                text: "hello".to_string(),
            },
            Duration::from_millis(35_000),
        );
        assert_eq!(fill_err.code, ErrorCode::DaemonError);
        assert_eq!(
            fill_err.message,
            "timed out waiting for daemon response after 35000ms"
        );
        assert!(
            fill_err
                .hint
                .as_deref()
                .is_some_and(|h| h.contains("snapshot -i") && h.contains("duplicated"))
        );

        let click_err = timeout_error_for_command(
            &DaemonCommand::Click {
                ref_id: "@e2".to_string(),
            },
            Duration::from_millis(35_000),
        );
        assert!(
            click_err
                .hint
                .as_deref()
                .is_some_and(|h| h.contains("get url") && h.contains("before retrying"))
        );

        let snap_err = timeout_error_for_command(
            &DaemonCommand::Snapshot {
                interactive_only: true,
                delta: false,
                max_depth: None,
            },
            Duration::from_millis(35_000),
        );
        assert!(
            snap_err
                .hint
                .as_deref()
                .is_some_and(|h| h.contains("manual-browser status"))
        );
    }
}
