use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use tokio::net::TcpStream;

use crate::error::{AppError, ErrorCode};

const REMOTE_DEBUGGING_HINT: &str = "Open chrome://inspect/#remote-debugging in Google Chrome and enable remote debugging, or run with --profile <name> or --isolated, or run `manual-browser doctor`.";

/// Parsed contents of Chrome's `DevToolsActivePort` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivePort {
    pub port: u16,
    pub ws_path: String,
}

impl ActivePort {
    /// Returns the WebSocket debugger URL (`ws://127.0.0.1:<port><ws_path>`).
    pub fn ws_url(&self) -> String {
        format!("ws://127.0.0.1:{}{}", self.port, self.ws_path)
    }
}

/// Parses the two-line `DevToolsActivePort` file (`<port>\n<ws_path>`).
pub fn parse_devtools_active_port(content: &str) -> Result<ActivePort, AppError> {
    let mut lines = content.lines();

    let port_raw = lines
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::ChromeRemoteDebuggingDisabled,
                "DevToolsActivePort is empty or missing port line",
            )
            .with_hint(REMOTE_DEBUGGING_HINT)
        })?;

    let port = port_raw.parse::<u16>().map_err(|_| {
        AppError::new(
            ErrorCode::ChromeRemoteDebuggingDisabled,
            format!("invalid port in DevToolsActivePort: {port_raw:?}"),
        )
        .with_hint(REMOTE_DEBUGGING_HINT)
    })?;

    if port == 0 {
        return Err(AppError::new(
            ErrorCode::ChromeRemoteDebuggingDisabled,
            "DevToolsActivePort contains invalid port 0",
        )
        .with_hint(REMOTE_DEBUGGING_HINT));
    }

    let ws_path = lines
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::ChromeRemoteDebuggingDisabled,
                "DevToolsActivePort is missing WebSocket path line",
            )
            .with_hint(REMOTE_DEBUGGING_HINT)
        })?;

    if !ws_path.starts_with('/') || ws_path.chars().any(char::is_whitespace) {
        return Err(AppError::new(
            ErrorCode::ChromeRemoteDebuggingDisabled,
            format!("invalid WebSocket path in DevToolsActivePort: {ws_path:?}"),
        )
        .with_hint(REMOTE_DEBUGGING_HINT));
    }

    Ok(ActivePort {
        port,
        ws_path: ws_path.to_string(),
    })
}

/// Returns the OS default Google Chrome User Data directory.
pub fn default_chrome_user_data_dir() -> Option<PathBuf> {
    default_chrome_user_data_dir_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        dirs::home_dir(),
        std::env::var_os("LOCALAPPDATA"),
    )
}

fn default_chrome_user_data_dir_from(
    xdg_config_home: Option<OsString>,
    home_dir: Option<PathBuf>,
    local_app_data: Option<OsString>,
) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let _ = (xdg_config_home, local_app_data);
        home_dir.map(|home| {
            home.join("Library")
                .join("Application Support")
                .join("Google")
                .join("Chrome")
        })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = local_app_data;
        if let Some(xdg) = xdg_config_home.filter(|value| !value.is_empty()) {
            return Some(PathBuf::from(xdg).join("google-chrome"));
        }
        home_dir.map(|home| home.join(".config").join("google-chrome"))
    }

    #[cfg(target_os = "windows")]
    {
        let _ = xdg_config_home;
        if let Some(local) = local_app_data.filter(|value| !value.is_empty()) {
            return Some(
                PathBuf::from(local)
                    .join("Google")
                    .join("Chrome")
                    .join("User Data"),
            );
        }
        home_dir.map(|home| {
            home.join("AppData")
                .join("Local")
                .join("Google")
                .join("Chrome")
                .join("User Data")
        })
    }
}

/// Reads and parses `DevToolsActivePort` from the given Chrome User Data directory.
pub fn read_active_port_from_dir(dir: &Path) -> Result<ActivePort, AppError> {
    let path = dir.join("DevToolsActivePort");
    let content = std::fs::read_to_string(&path).map_err(|err| {
        AppError::new(
            ErrorCode::ChromeRemoteDebuggingDisabled,
            format!(
                "could not read Chrome DevToolsActivePort at {}: {err}",
                path.display()
            ),
        )
        .with_hint(REMOTE_DEBUGGING_HINT)
    })?;
    parse_devtools_active_port(&content)
}

/// Reads and parses `DevToolsActivePort` from the default OS Google Chrome profile directory.
pub fn read_default_chrome_active_port() -> Result<ActivePort, AppError> {
    let dir = default_chrome_user_data_dir().ok_or_else(|| {
        AppError::new(
            ErrorCode::ChromeRemoteDebuggingDisabled,
            "could not determine default Google Chrome user data directory",
        )
        .with_hint(REMOTE_DEBUGGING_HINT)
    })?;
    read_active_port_from_dir(&dir)
}

/// Polls `dir/DevToolsActivePort` until a valid file modified at or after `not_before` appears.
pub async fn wait_for_fresh_active_port(
    dir: &Path,
    not_before: SystemTime,
    timeout: Duration,
) -> Result<ActivePort, AppError> {
    let path = dir.join("DevToolsActivePort");
    let deadline = tokio::time::Instant::now() + timeout;

    loop {
        if let Ok(metadata) = std::fs::metadata(&path) {
            let is_fresh = metadata
                .modified()
                .ok()
                .is_some_and(|mtime| mtime >= not_before);
            if is_fresh {
                if let Ok(content) = std::fs::read_to_string(&path) {
                    if let Ok(active) = parse_devtools_active_port(&content) {
                        return Ok(active);
                    }
                }
            }
        }

        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(AppError::new(
                ErrorCode::ConnectTimeout,
                format!(
                    "timed out after {}ms waiting for DevToolsActivePort in {}",
                    timeout.as_millis(),
                    dir.display()
                ),
            )
            .with_hint("Ensure Google Chrome started cleanly or increase --connect-timeout."));
        }

        let remaining = deadline.saturating_duration_since(now);
        tokio::time::sleep(remaining.min(Duration::from_millis(50))).await;
    }
}

/// Verifies that `127.0.0.1:<port>` accepts a TCP connection without issuing any HTTP request.
pub async fn verify_active_port_reachable(
    port: &ActivePort,
    timeout: Duration,
) -> Result<(), AppError> {
    match tokio::time::timeout(timeout, TcpStream::connect(("127.0.0.1", port.port))).await {
        Ok(Ok(_stream)) => Ok(()),
        Ok(Err(err)) => Err(AppError::new(
            ErrorCode::ChromeRemoteDebuggingDisabled,
            format!(
                "Chrome remote debugging port {} is not reachable: {err}",
                port.port
            ),
        )
        .with_hint(REMOTE_DEBUGGING_HINT)),
        Err(_) => Err(AppError::new(
            ErrorCode::ChromeRemoteDebuggingDisabled,
            format!(
                "timed out connecting to Chrome remote debugging port {}",
                port.port
            ),
        )
        .with_hint(REMOTE_DEBUGGING_HINT)),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::error::ErrorCode;

    fn temp_test_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "manual-browser-test-{name}-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_parse_active_port_valid_and_crlf() {
        let parsed = parse_devtools_active_port("54321\r\n/devtools/browser/abc\r\n").unwrap();
        assert_eq!(parsed.port, 54321);
        assert_eq!(parsed.ws_path, "/devtools/browser/abc");
        assert_eq!(parsed.ws_url(), "ws://127.0.0.1:54321/devtools/browser/abc");

        let parsed_lf = parse_devtools_active_port("9222\n/devtools/browser/xyz-123\n").unwrap();
        assert_eq!(parsed_lf.port, 9222);
        assert_eq!(
            parsed_lf.ws_url(),
            "ws://127.0.0.1:9222/devtools/browser/xyz-123"
        );
    }

    #[test]
    fn test_parse_active_port_rejects_malformed() {
        let cases = [
            "",
            "\r\n",
            "0\n/devtools/browser/abc\n",
            "notaport\n/devtools/browser/abc\n",
            "54321\n",
            "54321\n   \n",
            "54321\ndevtools/browser/abc\n",
            "54321\n/devtools/browser/with space\n",
        ];

        for raw in cases {
            let err = parse_devtools_active_port(raw).unwrap_err();
            assert_eq!(
                err.code,
                ErrorCode::ChromeRemoteDebuggingDisabled,
                "expected ChromeRemoteDebuggingDisabled for {raw:?}"
            );
        }
    }

    #[test]
    fn test_read_active_port_from_dir_missing_returns_hint() {
        let dir = temp_test_dir("missing-port");
        let err = read_active_port_from_dir(&dir).unwrap_err();
        assert_eq!(err.code, ErrorCode::ChromeRemoteDebuggingDisabled);
        assert!(
            err.hint
                .as_deref()
                .is_some_and(|h| h.contains("chrome://inspect/#remote-debugging"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_stale_active_port_rejected_by_mtime_and_dead_port() {
        let dir = temp_test_dir("stale-port");
        let port_file = dir.join("DevToolsActivePort");

        // Bind and immediately drop a TCP listener to obtain an unused closed localhost port.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = listener.local_addr().unwrap().port();
        drop(listener);

        std::fs::write(
            &port_file,
            format!("{closed_port}\n/devtools/browser/old\n"),
        )
        .unwrap();

        // Advance `not_before` into the future relative to the pre-existing file's mtime.
        let file_mtime = std::fs::metadata(&port_file).unwrap().modified().unwrap();
        let not_before = file_mtime + Duration::from_secs(2);

        let wait_err = wait_for_fresh_active_port(&dir, not_before, Duration::from_millis(120))
            .await
            .unwrap_err();
        assert_eq!(wait_err.code, ErrorCode::ConnectTimeout);

        // Now verify that when a fresh file IS present for a closed localhost port,
        // verify_active_port_reachable returns ChromeRemoteDebuggingDisabled with hint.
        let active = read_active_port_from_dir(&dir).unwrap();
        assert_eq!(active.port, closed_port);

        let reach_err = verify_active_port_reachable(&active, Duration::from_millis(500))
            .await
            .unwrap_err();
        assert_eq!(reach_err.code, ErrorCode::ChromeRemoteDebuggingDisabled);
        assert!(
            reach_err
                .hint
                .as_deref()
                .is_some_and(|h| h.contains("chrome://inspect/#remote-debugging")),
            "expected remote debugging hint, got: {:?}",
            reach_err.hint
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_wait_for_fresh_active_port_accepts_newly_written_file() {
        let dir = temp_test_dir("fresh-port");
        let not_before = SystemTime::now();

        let writer_dir = dir.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            std::fs::write(
                writer_dir.join("DevToolsActivePort"),
                "44444\n/devtools/browser/fresh\n",
            )
            .unwrap();
        });

        let active = wait_for_fresh_active_port(&dir, not_before, Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(active.port, 44444);
        assert_eq!(active.ws_path, "/devtools/browser/fresh");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
