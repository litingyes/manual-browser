use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::config::{SessionId, resolve_home_dir};
use crate::daemon::ipc::{is_pid_alive, read_meta, try_probe_ipc};
use crate::launcher::{
    default_chrome_user_data_dir, discover_chrome_binary, read_default_chrome_active_port,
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
    let default_remote_debugging = match read_default_chrome_active_port() {
        Ok(active) => match verify_active_port_reachable(&active, reach_timeout).await {
            Ok(()) => json!({
                "enabled": true,
                "reachable": true,
                "user_data_dir": user_data_dir.as_ref().map(|p| p.to_string_lossy()),
                "dev_tools_active_port": user_data_dir
                    .as_ref()
                    .map(|p| p.join("DevToolsActivePort").to_string_lossy().into_owned()),
                "port": active.port,
                "ws_path": active.ws_path,
            }),
            Err(err) => json!({
                "enabled": false,
                "reachable": false,
                "user_data_dir": user_data_dir.as_ref().map(|p| p.to_string_lossy()),
                "dev_tools_active_port": user_data_dir
                    .as_ref()
                    .map(|p| p.join("DevToolsActivePort").to_string_lossy().into_owned()),
                "port": active.port,
                "ws_path": active.ws_path,
                "hint": err.hint,
                "error": err,
            }),
        },
        Err(err) => json!({
            "enabled": false,
            "reachable": false,
            "user_data_dir": user_data_dir.as_ref().map(|p| p.to_string_lossy()),
            "dev_tools_active_port": user_data_dir
                .as_ref()
                .map(|p| p.join("DevToolsActivePort").to_string_lossy().into_owned()),
            "hint": err.hint,
            "error": err,
        }),
    };

    let active_sessions = list_active_sessions(home).await;

    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "home_dir": home.to_string_lossy(),
        "chrome": chrome,
        "default_remote_debugging": default_remote_debugging,
        "active_sessions": active_sessions,
    })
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
    }
}
