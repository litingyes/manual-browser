use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::{Mutex, watch};

use crate::config::{PacePreset, SessionId, resolve_home_dir};
use crate::daemon::ipc::{
    IpcListener, constant_time_eq, is_already_running_error, now_unix_ms, read_ipc_line,
    remove_ready_marker, remove_startup_error, split_ipc_stream, write_ipc_line,
    write_ready_marker, write_startup_error,
};
use crate::daemon::protocol::{DaemonStartOpts, IpcRequest, IpcResponse, ResponseMeta};
use crate::daemon::runtime::{SessionRuntime, ShutdownAction};
use crate::error::{AppError, ErrorCode};

struct ReadyMarkerGuard {
    home: PathBuf,
    session: SessionId,
}

impl Drop for ReadyMarkerGuard {
    fn drop(&mut self) {
        remove_ready_marker(&self.home, &self.session);
    }
}

/// Runs the persistent session daemon until `close`, `shutdown`, signal, or idle timeout.
pub async fn run_daemon(opts: DaemonStartOpts) -> Result<(), AppError> {
    let home = resolve_home_dir();

    // Bind IPC before launching Chrome or mutating daemon.meta.json so a duplicate daemon
    // exits cleanly without clobbering a live session or leaking an extra Chrome window.
    let listener = match IpcListener::bind(&home, &opts.session).await {
        Ok(l) => l,
        Err(err) => {
            if !is_already_running_error(&err) {
                write_startup_error(&home, &opts.session, &err);
            }
            return Err(err);
        }
    };

    remove_startup_error(&home, &opts.session);
    remove_ready_marker(&home, &opts.session);

    let runtime = match SessionRuntime::start_in_home(home.clone(), &opts).await {
        Ok(rt) => rt,
        Err(err) => {
            write_startup_error(&home, &opts.session, &err);
            drop(listener);
            return Err(err);
        }
    };

    // Signal readiness only after Chrome attach and metadata persistence complete.
    if let Err(err) = write_ready_marker(&home, &opts.session) {
        write_startup_error(&home, &opts.session, &err);
        let mut rt = runtime;
        rt.shutdown_on_idle().await;
        drop(listener);
        return Err(err);
    }
    let _ready_guard = ReadyMarkerGuard {
        home: home.clone(),
        session: opts.session.clone(),
    };

    let expected_token = listener.expected_token().map(ToString::to_string);
    let runtime = Arc::new(Mutex::new(runtime));
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let last_activity_ms = Arc::new(AtomicU64::new(now_unix_ms()));
    let in_flight = Arc::new(AtomicUsize::new(0));

    let idle_task = if opts.idle_timeout_secs > 0 {
        let idle_timeout = Duration::from_secs(opts.idle_timeout_secs);
        let idle_rt = Arc::clone(&runtime);
        let idle_activity = Arc::clone(&last_activity_ms);
        let idle_in_flight = Arc::clone(&in_flight);
        let idle_shutdown = shutdown_tx.clone();
        let mut idle_rx = shutdown_tx.subscribe();
        Some(tokio::spawn(async move {
            loop {
                let last = idle_activity.load(Ordering::Acquire);
                let elapsed = Duration::from_millis(now_unix_ms().saturating_sub(last));
                if elapsed >= idle_timeout && idle_in_flight.load(Ordering::Acquire) == 0 {
                    let mut guard = idle_rt.lock().await;
                    let recheck_elapsed = Duration::from_millis(
                        now_unix_ms().saturating_sub(idle_activity.load(Ordering::Acquire)),
                    );
                    if recheck_elapsed >= idle_timeout
                        && idle_in_flight.load(Ordering::Acquire) == 0
                    {
                        guard.shutdown_on_idle().await;
                        let _ = idle_shutdown.send(true);
                        break;
                    }
                    continue;
                }
                let sleep_for = idle_timeout
                    .saturating_sub(elapsed)
                    .max(Duration::from_millis(100))
                    .min(Duration::from_secs(30));
                tokio::select! {
                    _ = tokio::time::sleep(sleep_for) => {}
                    _ = idle_rx.changed() => {
                        if *idle_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        }))
    } else {
        None
    };

    let sig_rt = Arc::clone(&runtime);
    let sig_shutdown = shutdown_tx.clone();
    let mut sig_rx = shutdown_tx.subscribe();
    let signal_task = tokio::spawn(async move {
        tokio::select! {
            _ = wait_for_termination_signal() => {
                let mut guard = sig_rt.lock().await;
                guard.shutdown_on_idle().await;
                let _ = sig_shutdown.send(true);
            }
            _ = sig_rx.changed() => {}
        }
    });

    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let stream = match accepted {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                let conn_rt = Arc::clone(&runtime);
                let conn_token = expected_token.clone();
                let conn_shutdown = shutdown_tx.clone();
                let conn_activity = Arc::clone(&last_activity_ms);
                let conn_in_flight = Arc::clone(&in_flight);
                let conn_session = opts.session.as_str().to_string();
                let conn_pace = opts.explicit_pace.unwrap_or(PacePreset::Natural);

                tokio::spawn(async move {
                    let (mut reader, mut writer) = split_ipc_stream(stream);
                    let req = match read_ipc_line::<_, IpcRequest>(&mut reader).await {
                        Ok(Some(r)) => r,
                        Ok(None) => return,
                        Err(err) => {
                            let resp = IpcResponse::err(
                                String::new(),
                                err,
                                ResponseMeta {
                                    session: conn_session,
                                    target_id: None,
                                    pace: conn_pace,
                                    attention_state: "focused".to_string(),
                                    elapsed_ms: 0,
                                    preset: None,
                                    preset_binding: None,
                                    preset_guide_hint: None,
                                    handoff_required: None,
                                    exploring: None,
                                    warnings: Vec::new(),
                                },
                            );
                            let _ = write_ipc_line(&mut writer, &resp).await;
                            return;
                        }
                    };

                    if let Some(ref expected) = conn_token {
                        let provided = req.token.as_deref().unwrap_or("");
                        if !constant_time_eq(expected, provided) {
                            let resp = IpcResponse::err(
                                req.id,
                                AppError::new(
                                    ErrorCode::DaemonError,
                                    "unauthorized IPC request: invalid daemon auth token",
                                ),
                                ResponseMeta {
                                    session: conn_session,
                                    target_id: None,
                                    pace: conn_pace,
                                    attention_state: "focused".to_string(),
                                    elapsed_ms: 0,
                                    preset: None,
                                    preset_binding: None,
                                    preset_guide_hint: None,
                                    handoff_required: None,
                                    exploring: None,
                                    warnings: Vec::new(),
                                },
                            );
                            let _ = write_ipc_line(&mut writer, &resp).await;
                            return;
                        }
                    }

                    conn_in_flight.fetch_add(1, Ordering::AcqRel);
                    conn_activity.store(now_unix_ms(), Ordering::Release);

                    let (resp, shutdown_action) = {
                        let mut guard = conn_rt.lock().await;
                        guard.handle_request(req).await
                    };

                    let _ = write_ipc_line(&mut writer, &resp).await;
                    conn_activity.store(now_unix_ms(), Ordering::Release);
                    conn_in_flight.fetch_sub(1, Ordering::AcqRel);

                    if shutdown_action == Some(ShutdownAction::Exit) {
                        let _ = conn_shutdown.send(true);
                    }
                });
            }
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
        }
    }

    let _ = shutdown_tx.send(true);
    if let Some(task) = idle_task {
        task.abort();
    }
    signal_task.abort();
    drop(_ready_guard);
    drop(listener);
    Ok(())
}

async fn wait_for_termination_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        match sigterm {
            Some(ref mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            None => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
