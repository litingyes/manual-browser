use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::config::{SessionId, resolve_home_dir};
use crate::daemon::ipc::{is_pid_alive, read_meta, try_probe_ipc};
use crate::launcher::{
    default_chrome_user_data_dir, discover_chrome_binary, read_active_port_from_dir,
    verify_active_port_reachable,
};

const DOCTOR_REACH_TIMEOUT: Duration = Duration::from_millis(1_500);

/// Runs local environment diagnostics using default discovery settings.
pub async fn run_doctor() -> Value {
    let home = resolve_home_dir();
    run_doctor_with(&home, None, DOCTOR_REACH_TIMEOUT).await
}

/// Runs local environment diagnostics with explicit home directory, optional Chrome path, and reach timeout.
pub async fn run_doctor_with(
    home: &Path,
    chrome_path: Option<&Path>,
    reach_timeout: Duration,
) -> Value {
    let chrome = match discover_chrome_binary(chrome_path) {
        Ok(path) => json!({
            "found": true,
            "path": path.to_string_lossy(),
        }),
        Err(err) => json!({
            "found": false,
            "error": err,
        }),
    };

    let user_data_dir = default_chrome_user_data_dir();
    let default_remote_debugging =
        inspect_default_remote_debugging(user_data_dir.as_deref(), reach_timeout).await;

    let active_sessions = list_active_sessions(home).await;

    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "home_dir": home.to_string_lossy(),
        "chrome": chrome,
        "default_remote_debugging": default_remote_debugging,
        "active_sessions": active_sessions,
    })
}

async fn inspect_default_remote_debugging(
    user_data_dir: Option<&Path>,
    reach_timeout: Duration,
) -> Value {
    let Some(dir) = user_data_dir else {
        let err = crate::error::AppError::new(
            crate::error::ErrorCode::ChromeRemoteDebuggingDisabled,
            "could not determine default Google Chrome user data directory",
        )
        .with_hint("Open chrome://inspect/#remote-debugging in Google Chrome and enable remote debugging, or run with --profile <name> or --isolated, or run `manual-browser doctor`.");
        return json!({
            "enabled": false,
            "reachable": false,
            "user_data_dir": Value::Null,
            "dev_tools_active_port": Value::Null,
            "hint": err.hint,
            "error": err,
        });
    };

    let dev_tools_active_port = dir
        .join("DevToolsActivePort")
        .to_string_lossy()
        .into_owned();
    let user_data_dir_str = dir.to_string_lossy().into_owned();

    match read_active_port_from_dir(dir) {
        Ok(active) => match verify_active_port_reachable(&active, reach_timeout).await {
            Ok(()) => json!({
                "enabled": true,
                "reachable": true,
                "user_data_dir": user_data_dir_str,
                "dev_tools_active_port": dev_tools_active_port,
                "port": active.port,
                "ws_path_present": true,
            }),
            Err(err) => json!({
                "enabled": false,
                "reachable": false,
                "user_data_dir": user_data_dir_str,
                "dev_tools_active_port": dev_tools_active_port,
                "port": active.port,
                "ws_path_present": true,
                "hint": err.hint,
                "error": err,
            }),
        },
        Err(err) => json!({
            "enabled": false,
            "reachable": false,
            "user_data_dir": user_data_dir_str,
            "dev_tools_active_port": dev_tools_active_port,
            "hint": err.hint,
            "error": err,
        }),
    }
}

async fn list_active_sessions(home: &Path) -> Vec<Value> {
    let sessions_root = home.join("sessions");
    let Ok(entries) = std::fs::read_dir(sessions_root) else {
        return Vec::new();
    };

    let mut sessions = Vec::new();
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

        let reachable = try_probe_ipc(home, &session).await;
        let meta = read_meta(home, &session);
        let pid_alive = meta.as_ref().is_some_and(|m| is_pid_alive(m.pid));

        if !reachable && !pid_alive {
            continue;
        }

        if let Some(m) = meta {
            sessions.push(json!({
                "session": session.as_str(),
                "pid": m.pid,
                "binary_version": m.binary_version,
                "connection_mode": m.connection_mode,
                "target_id": m.target_id,
                "last_url": m.last_url,
                "pace": m.pace,
                "reachable": reachable,
            }));
        } else {
            sessions.push(json!({
                "session": session.as_str(),
                "reachable": reachable,
            }));
        }
    }

    sessions.sort_by(|a, b| {
        let sa = a.get("session").and_then(Value::as_str).unwrap_or("");
        let sb = b.get("session").and_then(Value::as_str).unwrap_or("");
        sa.cmp(sb)
    });
    sessions
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn test_doctor_json_envelope() {
        let report = run_doctor().await;
        assert!(report.is_object(), "doctor report must be a JSON object");
        assert!(report.get("chrome").is_some(), "missing `chrome` field");
        assert!(
            report.get("default_remote_debugging").is_some(),
            "missing `default_remote_debugging` field"
        );
        assert!(report.get("home_dir").is_some(), "missing `home_dir` field");
        assert!(
            report
                .get("active_sessions")
                .is_some_and(serde_json::Value::is_array),
            "missing `active_sessions` array"
        );
        assert!(
            report
                .pointer("/default_remote_debugging/ws_path")
                .is_none(),
            "raw ws_path must not be emitted in doctor JSON"
        );
    }

    #[tokio::test]
    async fn test_doctor_omits_raw_ws_path_uuid_in_reachable_and_unreachable_states() {
        let secret_uuid = "secret-browser-uuid-9f8e7d6c5b4a";
        let dir = std::env::temp_dir().join(format!(
            "manual-browser-doctor-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        // Reachable port case
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let live_port = listener.local_addr().unwrap().port();
        std::fs::write(
            dir.join("DevToolsActivePort"),
            format!("{live_port}\n/devtools/browser/{secret_uuid}\n"),
        )
        .unwrap();

        let reachable =
            inspect_default_remote_debugging(Some(&dir), Duration::from_millis(500)).await;
        let reachable_json = serde_json::to_string(&reachable).unwrap();
        assert_eq!(reachable["enabled"], true);
        assert_eq!(reachable["reachable"], true);
        assert_eq!(reachable["port"], live_port);
        assert_eq!(reachable["ws_path_present"], true);
        assert!(reachable.get("ws_path").is_none());
        assert!(!reachable_json.contains(secret_uuid));

        // Unreachable port case
        drop(listener);
        let unreachable =
            inspect_default_remote_debugging(Some(&dir), Duration::from_millis(300)).await;
        let unreachable_json = serde_json::to_string(&unreachable).unwrap();
        assert_eq!(unreachable["enabled"], false);
        assert_eq!(unreachable["reachable"], false);
        assert_eq!(unreachable["port"], live_port);
        assert_eq!(unreachable["ws_path_present"], true);
        assert!(unreachable.get("ws_path").is_none());
        assert!(!unreachable_json.contains(secret_uuid));

        // Also assert run_doctor_with never emits ws_path (or real UUID token if present locally)
        let full = run_doctor_with(&dir, None, Duration::from_millis(300)).await;
        let full_json = serde_json::to_string(&full).unwrap();
        assert!(full.pointer("/default_remote_debugging/ws_path").is_none());
        if let Ok(active) = crate::launcher::read_default_chrome_active_port() {
            let token = active.ws_path.rsplit('/').next().unwrap_or(&active.ws_path);
            if !token.is_empty() {
                assert!(
                    !full_json.contains(token),
                    "run_doctor_with leaked DevToolsActivePort token"
                );
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
