use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

use manual_browser::config::SessionId;
use manual_browser::daemon::ipc::{ready_path, session_dir, socket_path};

struct TempHome(PathBuf);

impl TempHome {
    fn new(prefix: &str) -> Self {
        let short_id = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let dir = PathBuf::from(format!("/tmp/mb-{prefix}-{short_id}"));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn is_empty(&self) -> bool {
        std::fs::read_dir(&self.0).unwrap().next().is_none()
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run_cli(home: &TempHome, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_manual-browser"))
        .env("MANUAL_BROWSER_HOME", &home.0)
        .args(args)
        .output()
        .expect("failed to run manual-browser binary")
}

#[test]
fn test_status_and_close_do_not_spawn_daemon_or_chrome() {
    let home = TempHome::new("nospawn");

    let status_json = run_cli(
        &home,
        &[
            "--isolated",
            "--chrome-path",
            "/nonexistent/chrome",
            "--json",
            "status",
        ],
    );
    assert!(
        status_json.status.success(),
        "status --json failed: stderr={}",
        String::from_utf8_lossy(&status_json.stderr)
    );
    let val: Value = serde_json::from_slice(&status_json.stdout).unwrap();
    assert_eq!(val["ok"], true);
    assert_eq!(val["data"]["running"], false);
    assert_eq!(val["data"]["session"], "default");
    assert!(home.is_empty(), "status must not create session files");

    let status_human = run_cli(&home, &["status"]);
    assert!(status_human.status.success());
    let stdout = String::from_utf8_lossy(&status_human.stdout);
    assert!(stdout.contains("session: default"));
    assert!(stdout.contains("running: false"));
    assert!(
        home.is_empty(),
        "human status must not create session files"
    );

    let close_json = run_cli(
        &home,
        &[
            "--isolated",
            "--chrome-path",
            "/nonexistent/chrome",
            "--json",
            "close",
        ],
    );
    assert!(
        close_json.status.success(),
        "close --json failed: stderr={}",
        String::from_utf8_lossy(&close_json.stderr)
    );
    let val: Value = serde_json::from_slice(&close_json.stdout).unwrap();
    assert_eq!(val["ok"], true);
    assert_eq!(val["data"]["session"], "default");
    assert_eq!(val["data"]["closed"], false);
    assert_eq!(val["data"]["already_stopped"], true);
    assert!(home.is_empty(), "close must not create session files");

    let close_keep_tab = run_cli(&home, &["--json", "close", "--keep-tab"]);
    assert!(close_keep_tab.status.success());
    let val: Value = serde_json::from_slice(&close_keep_tab.stdout).unwrap();
    assert_eq!(val["ok"], true);
    assert_eq!(val["data"]["closed"], false);
    assert_eq!(val["data"]["already_stopped"], true);
    assert!(home.is_empty(), "close --keep-tab must not create files");

    let close_human = run_cli(&home, &["close"]);
    assert!(close_human.status.success());
    let stdout = String::from_utf8_lossy(&close_human.stdout);
    assert!(stdout.contains("session default is not running"));
    assert!(home.is_empty(), "human close must not create session files");

    let invalid_close = run_cli(&home, &["--json", "close", "--all", "--keep-tab"]);
    assert_eq!(invalid_close.status.code(), Some(2));
}

#[cfg(unix)]
#[test]
fn test_close_cleans_stale_ipc_files_without_spawning() {
    let home = TempHome::new("staleclose");
    let session = SessionId::parse("stale").unwrap();
    let dir = session_dir(&home.0, &session);
    std::fs::create_dir_all(&dir).unwrap();
    let sock = socket_path(&home.0, &session);
    let ready = ready_path(&home.0, &session);
    // Bind and immediately drop a UnixListener to leave a real stale socket file.
    drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
    std::fs::write(&ready, b"stale").unwrap();

    let close_out = run_cli(&home, &["--session", "stale", "--json", "close"]);
    assert!(
        close_out.status.success(),
        "close failed: stdout={} stderr={}",
        String::from_utf8_lossy(&close_out.stdout),
        String::from_utf8_lossy(&close_out.stderr)
    );
    let val: Value = serde_json::from_slice(&close_out.stdout).unwrap();
    assert_eq!(val["ok"], true);
    assert_eq!(val["data"]["session"], "stale");
    assert_eq!(val["data"]["closed"], false);
    assert_eq!(val["data"]["already_stopped"], true);
    assert!(!sock.exists(), "stale socket file should be cleaned up");
    assert!(!ready.exists(), "stale ready marker should be cleaned up");
}
