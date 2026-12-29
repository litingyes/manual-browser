use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;
use url::Url;

use crate::error::{AppError, ErrorCode};
use crate::launcher::active_port::{verify_active_port_reachable, wait_for_fresh_active_port};

const MAX_HTTP_RESPONSE_BYTES: usize = 1024 * 1024;

/// Configuration for launching an isolated Chrome instance.
#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub chrome_path: Option<PathBuf>,
    pub user_data_dir: PathBuf,
    pub startup_timeout: Duration,
}

/// Handle metadata for a newly launched Chrome process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchedChrome {
    pub ws_url: String,
    pub child_pid: u32,
    pub user_data_dir: PathBuf,
}

/// Resolves the Chrome executable path from explicit override, `MANUAL_BROWSER_CHROME_PATH`, or OS defaults.
pub fn discover_chrome_binary(override_path: Option<&Path>) -> Result<PathBuf, AppError> {
    discover_chrome_binary_with_env(
        override_path,
        std::env::var_os("MANUAL_BROWSER_CHROME_PATH"),
        std::env::var_os("PATH"),
    )
}

fn discover_chrome_binary_with_env(
    override_path: Option<&Path>,
    env_chrome_path: Option<OsString>,
    env_path: Option<OsString>,
) -> Result<PathBuf, AppError> {
    if let Some(explicit) = override_path {
        if is_executable_file(explicit) {
            return Ok(explicit.to_path_buf());
        }
        return Err(AppError::new(
            ErrorCode::ChromeNotFound,
            format!(
                "configured Chrome binary does not exist or is not executable: {}",
                explicit.display()
            ),
        )
        .with_hint("Pass a valid --chrome-path <path> to a Google Chrome executable."));
    }

    if let Some(env_val) = env_chrome_path.filter(|val| !val.is_empty()) {
        let env_candidate = PathBuf::from(env_val);
        if is_executable_file(&env_candidate) {
            return Ok(env_candidate);
        }
        return Err(AppError::new(
            ErrorCode::ChromeNotFound,
            format!(
                "MANUAL_BROWSER_CHROME_PATH does not exist or is not executable: {}",
                env_candidate.display()
            ),
        )
        .with_hint("Fix MANUAL_BROWSER_CHROME_PATH or unset it to use default Chrome discovery."));
    }

    for candidate in os_default_chrome_candidates() {
        if is_executable_file(&candidate) {
            return Ok(candidate);
        }
    }

    if let Some(path_var) = env_path {
        let names = path_chrome_executable_names();
        for dir in std::env::split_paths(&path_var) {
            for name in names {
                let candidate = dir.join(name);
                if is_executable_file(&candidate) {
                    return Ok(candidate);
                }
            }
        }
    }

    Err(AppError::new(
        ErrorCode::ChromeNotFound,
        "could not find Google Chrome executable",
    )
    .with_hint(
        "Install Google Chrome or pass --chrome-path <path> / set MANUAL_BROWSER_CHROME_PATH.",
    ))
}

fn path_chrome_executable_names() -> &'static [&'static str] {
    #[cfg(target_os = "windows")]
    {
        &["chrome.exe", "chromium.exe"]
    }

    #[cfg(not(target_os = "windows"))]
    {
        &[
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
        ]
    }
}

fn os_default_chrome_candidates() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let mut candidates = vec![
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            PathBuf::from(
                "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
            ),
            PathBuf::from("/Applications/Chromium.app/Contents/MacOS/Chromium"),
        ];
        if let Some(home) = dirs::home_dir() {
            candidates
                .push(home.join("Applications/Google Chrome.app/Contents/MacOS/Google Chrome"));
        }
        candidates
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        vec![
            PathBuf::from("/usr/bin/google-chrome"),
            PathBuf::from("/usr/bin/google-chrome-stable"),
            PathBuf::from("/opt/google/chrome/google-chrome"),
            PathBuf::from("/usr/bin/chromium"),
            PathBuf::from("/usr/bin/chromium-browser"),
            PathBuf::from("/snap/bin/chromium"),
        ]
    }

    #[cfg(target_os = "windows")]
    {
        let mut candidates = Vec::new();
        for env_key in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Some(base) = std::env::var_os(env_key).filter(|v| !v.is_empty()) {
                candidates.push(
                    PathBuf::from(base)
                        .join("Google")
                        .join("Chrome")
                        .join("Application")
                        .join("chrome.exe"),
                );
            }
        }
        candidates
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }

    #[cfg(not(unix))]
    {
        true
    }
}

/// Resolves `--profile <name|path>` into a concrete profile directory path.
pub fn resolve_profile_dir(home: &Path, profile_arg: &str) -> PathBuf {
    if profile_arg.contains('/') || profile_arg.contains('\\') {
        PathBuf::from(profile_arg)
    } else {
        home.join("profiles").join(profile_arg)
    }
}

/// Checks whether a Chrome profile directory is currently locked by another process.
pub fn check_profile_lock(profile_dir: &Path) -> Result<(), AppError> {
    // Use symlink_metadata because Chrome's SingletonLock is often a dangling symlink.
    for lock_name in ["SingletonLock", "lockfile"] {
        let lock_path = profile_dir.join(lock_name);
        if std::fs::symlink_metadata(&lock_path).is_ok() {
            return Err(AppError::new(
                ErrorCode::ProfileInUse,
                format!(
                    "Chrome profile directory {} is already in use ({lock_name})",
                    profile_dir.display()
                ),
            )
            .with_hint(
                "Close the other session or Chrome process using this profile, or choose a different --profile / --session.",
            ));
        }
    }
    Ok(())
}

/// Builds clean Chrome launch flags for an isolated profile (never `--enable-automation`).
pub fn build_chrome_args(user_data_dir: &Path) -> Vec<String> {
    vec![
        format!("--user-data-dir={}", user_data_dir.display()),
        "--remote-debugging-port=0".to_string(),
        "--disable-blink-features=AutomationControlled".to_string(),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "about:blank".to_string(),
    ]
}

/// Launches an isolated Chrome process and waits for a fresh reachable `DevToolsActivePort`.
pub async fn launch_isolated_chrome(opts: &LaunchOptions) -> Result<LaunchedChrome, AppError> {
    std::fs::create_dir_all(&opts.user_data_dir).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!(
                "failed to create profile directory {}: {err}",
                opts.user_data_dir.display()
            ),
        )
    })?;

    check_profile_lock(&opts.user_data_dir)?;

    let chrome_bin = discover_chrome_binary(opts.chrome_path.as_deref())?;

    // Profile is unlocked; remove any leftover DevToolsActivePort from an earlier unclean exit.
    let stale_port_file = opts.user_data_dir.join("DevToolsActivePort");
    if let Err(err) = std::fs::remove_file(&stale_port_file) {
        if err.kind() != std::io::ErrorKind::NotFound {
            return Err(AppError::new(
                ErrorCode::DaemonError,
                format!(
                    "failed to remove stale DevToolsActivePort at {}: {err}",
                    stale_port_file.display()
                ),
            ));
        }
    }

    let args = build_chrome_args(&opts.user_data_dir);

    let mut child = Command::new(&chrome_bin)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| {
            AppError::new(
                ErrorCode::ChromeNotFound,
                format!(
                    "failed to spawn Chrome binary {}: {err}",
                    chrome_bin.display()
                ),
            )
            .with_hint("Verify Chrome executable permissions or pass --chrome-path <path>.")
        })?;

    let child_pid = child.id().ok_or_else(|| {
        AppError::new(
            ErrorCode::DaemonError,
            "spawned Chrome process exited before a PID was captured",
        )
    })?;

    // Profile is already unlocked and any pre-existing DevToolsActivePort was deleted above,
    // so use UNIX_EPOCH to avoid false timeouts on filesystems with coarse/lagging mtime clocks.
    let active_port = tokio::select! {
        port_res = wait_for_fresh_active_port(
            &opts.user_data_dir,
            SystemTime::UNIX_EPOCH,
            opts.startup_timeout,
        ) => {
            match port_res {
                Ok(port) => port,
                Err(err) => {
                    terminate_and_reap(&mut child).await;
                    return Err(err);
                }
            }
        }
        exit_res = child.wait() => {
            let reason = match exit_res {
                Ok(status) => format!("Chrome exited prematurely with status {status}"),
                Err(err) => format!("failed waiting on Chrome process: {err}"),
            };
            return Err(AppError::new(ErrorCode::DaemonError, reason)
                .with_hint("Check if another Chrome process is holding the profile or inspect Chrome launch flags."));
        }
    };

    let reach_timeout = opts.startup_timeout.min(Duration::from_secs(2));
    if let Err(err) = verify_active_port_reachable(&active_port, reach_timeout).await {
        terminate_and_reap(&mut child).await;
        return Err(err);
    }

    Ok(LaunchedChrome {
        ws_url: active_port.ws_url(),
        child_pid,
        user_data_dir: opts.user_data_dir.clone(),
    })
}

async fn terminate_and_reap(child: &mut tokio::process::Child) {
    let _ = tokio::time::timeout(Duration::from_secs(2), child.kill()).await;
}

/// Resolves `--cdp <port|url>` into a CDP WebSocket URL without touching HTTP for `ws://`/`wss://`.
pub async fn resolve_cdp_ws_url(cdp_arg: &str, timeout: Duration) -> Result<String, AppError> {
    let trimmed = cdp_arg.trim();
    if trimmed.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            "--cdp endpoint cannot be empty",
        ));
    }

    if trimmed.starts_with("ws://") || trimmed.starts_with("wss://") {
        let parsed = Url::parse(trimmed).map_err(|err| {
            AppError::new(
                ErrorCode::InvalidArgs,
                format!("invalid CDP WebSocket URL {trimmed:?}: {err}"),
            )
        })?;
        if parsed.host_str().is_none() {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                format!("CDP WebSocket URL {trimmed:?} is missing a host"),
            ));
        }
        return Ok(trimmed.to_string());
    }

    let base_url = if trimmed.chars().all(|c| c.is_ascii_digit()) {
        let port = trimmed.parse::<u16>().map_err(|_| {
            AppError::new(
                ErrorCode::InvalidArgs,
                format!("invalid CDP port number: {trimmed:?}"),
            )
        })?;
        if port == 0 {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                "CDP port number cannot be 0",
            ));
        }
        Url::parse(&format!("http://127.0.0.1:{port}")).map_err(|err| {
            AppError::new(
                ErrorCode::InvalidArgs,
                format!("failed to construct CDP HTTP URL: {err}"),
            )
        })?
    } else if trimmed.starts_with("http://") {
        let parsed = Url::parse(trimmed).map_err(|err| {
            AppError::new(
                ErrorCode::InvalidArgs,
                format!("invalid CDP HTTP URL {trimmed:?}: {err}"),
            )
        })?;
        if parsed.host_str().is_none() {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                format!("CDP HTTP URL {trimmed:?} is missing a host"),
            ));
        }
        parsed
    } else if trimmed.starts_with("https://") {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            "https:// is not supported for --cdp /json/version discovery; pass an http:// URL, port, or wss:// WebSocket URL",
        ));
    } else {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!(
                "invalid --cdp value {trimmed:?}: expected port, http:// URL, or ws:// / wss:// URL"
            ),
        ));
    };

    fetch_json_version_ws_url(&base_url, timeout).await
}

async fn fetch_json_version_ws_url(base_url: &Url, timeout: Duration) -> Result<String, AppError> {
    let host = base_url
        .host_str()
        .ok_or_else(|| AppError::new(ErrorCode::InvalidArgs, "CDP URL is missing a host"))?;
    let connect_host = host.trim_start_matches('[').trim_end_matches(']');
    let port = base_url.port_or_known_default().unwrap_or(80);
    let host_header = match base_url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    };

    let base_path = base_url.path().trim_end_matches('/');
    let request_path = format!("{base_path}/json/version");

    let mut stream = tokio::time::timeout(timeout, TcpStream::connect((connect_host, port)))
        .await
        .map_err(|_| {
            AppError::new(
                ErrorCode::ConnectTimeout,
                format!("timed out connecting to CDP HTTP endpoint {host}:{port}"),
            )
        })?
        .map_err(|err| {
            AppError::new(
                ErrorCode::CdpError,
                format!("failed to connect to CDP HTTP endpoint {host}:{port}: {err}"),
            )
        })?;

    let request = format!(
        "GET {request_path} HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );

    tokio::time::timeout(timeout, stream.write_all(request.as_bytes()))
        .await
        .map_err(|_| {
            AppError::new(
                ErrorCode::ConnectTimeout,
                format!("timed out writing HTTP request to {host}:{port}"),
            )
        })?
        .map_err(|err| {
            AppError::new(
                ErrorCode::CdpError,
                format!("failed sending HTTP request to {host}:{port}: {err}"),
            )
        })?;

    let mut raw = Vec::new();
    tokio::time::timeout(timeout, async {
        let mut buf = [0u8; 4096];
        loop {
            let n = stream.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            if raw.len() + n > MAX_HTTP_RESPONSE_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "HTTP response exceeded 1 MiB limit",
                ));
            }
            raw.extend_from_slice(&buf[..n]);
            if let Some((headers, body)) = split_http_response(&raw) {
                if is_chunked_transfer(headers) {
                    if decode_chunked_body(body).is_some() {
                        break;
                    }
                } else if let Some(content_len) = parse_content_length(headers) {
                    if content_len > MAX_HTTP_RESPONSE_BYTES {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "HTTP Content-Length exceeded 1 MiB limit",
                        ));
                    }
                    if body.len() >= content_len {
                        break;
                    }
                }
            }
        }
        Ok::<(), std::io::Error>(())
    })
    .await
    .map_err(|_| {
        AppError::new(
            ErrorCode::ConnectTimeout,
            format!("timed out reading /json/version from {host}:{port}"),
        )
    })?
    .map_err(|err| {
        AppError::new(
            ErrorCode::CdpError,
            format!("failed reading /json/version from {host}:{port}: {err}"),
        )
    })?;

    let (headers_raw, body_raw) = split_http_response(&raw).ok_or_else(|| {
        AppError::new(
            ErrorCode::CdpError,
            format!("malformed HTTP response from {base_url}"),
        )
    })?;

    let status_code = parse_http_status(headers_raw).ok_or_else(|| {
        AppError::new(
            ErrorCode::CdpError,
            format!("invalid HTTP status line from {base_url}"),
        )
    })?;

    if !(200..300).contains(&status_code) {
        return Err(AppError::new(
            ErrorCode::CdpError,
            format!(
                "GET {}://{host_header}{request_path} returned HTTP {status_code}",
                base_url.scheme()
            ),
        )
        .with_hint("If attaching to Chrome 144+ default profile, omit --cdp so DevToolsActivePort is used directly."));
    }

    let body = if is_chunked_transfer(headers_raw) {
        decode_chunked_body(body_raw).ok_or_else(|| {
            AppError::new(
                ErrorCode::CdpError,
                "invalid chunked HTTP body in /json/version response",
            )
        })?
    } else if let Some(content_len) = parse_content_length(headers_raw) {
        body_raw[..body_raw.len().min(content_len)].to_vec()
    } else {
        body_raw.to_vec()
    };

    let json: serde_json::Value = serde_json::from_slice(&body).map_err(|err| {
        AppError::new(
            ErrorCode::CdpError,
            format!("failed parsing /json/version JSON: {err}"),
        )
    })?;

    let ws_url = json
        .get("webSocketDebuggerUrl")
        .and_then(|v| v.as_str())
        .filter(|s| s.starts_with("ws://") || s.starts_with("wss://"))
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::CdpError,
                "/json/version response missing valid webSocketDebuggerUrl",
            )
        })?;

    Ok(ws_url.to_string())
}

fn split_http_response(raw: &[u8]) -> Option<(&str, &[u8])> {
    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
        let headers = std::str::from_utf8(&raw[..pos]).ok()?;
        return Some((headers, &raw[pos + 4..]));
    }
    if let Some(pos) = raw.windows(2).position(|w| w == b"\n\n") {
        let headers = std::str::from_utf8(&raw[..pos]).ok()?;
        return Some((headers, &raw[pos + 2..]));
    }
    None
}

fn parse_http_status(headers: &str) -> Option<u16> {
    let status_line = headers.lines().next()?;
    let mut parts = status_line.split_whitespace();
    let version = parts.next()?;
    if !version.starts_with("HTTP/") {
        return None;
    }
    parts.next()?.parse::<u16>().ok()
}

fn parse_content_length(headers: &str) -> Option<usize> {
    headers.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case("content-length") {
            value.trim().parse::<usize>().ok()
        } else {
            None
        }
    })
}

fn is_chunked_transfer(headers: &str) -> bool {
    headers.lines().skip(1).any(|line| {
        if let Some((name, value)) = line.split_once(':') {
            name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
        } else {
            false
        }
    })
}

fn decode_chunked_body(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = data.windows(2).position(|w| w == b"\r\n")?;
        let size_str = std::str::from_utf8(&data[..line_end]).ok()?;
        let hex_size = size_str.split(';').next()?.trim();
        let chunk_len = usize::from_str_radix(hex_size, 16).ok()?;
        data = &data[line_end + 2..];
        if chunk_len == 0 {
            return Some(out);
        }
        if data.len() < chunk_len + 2 {
            return None;
        }
        out.extend_from_slice(&data[..chunk_len]);
        if &data[chunk_len..chunk_len + 2] != b"\r\n" {
            return None;
        }
        data = &data[chunk_len + 2..];
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::error::ErrorCode;

    fn temp_test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "manual-browser-test-{name}-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_build_chrome_args_clean_stealth_flags() {
        let profile = Path::new("/tmp/mb-profile");
        let args = build_chrome_args(profile);

        assert!(args.iter().any(|a| a == "--user-data-dir=/tmp/mb-profile"));
        assert!(args.iter().any(|a| a == "--remote-debugging-port=0"));
        assert!(
            args.iter()
                .any(|a| a == "--disable-blink-features=AutomationControlled")
        );
        assert!(args.iter().any(|a| a == "--no-first-run"));
        assert!(args.iter().any(|a| a == "--no-default-browser-check"));
        assert!(
            !args.iter().any(|a| a.contains("--enable-automation")),
            "--enable-automation must NEVER be passed: {args:?}"
        );
    }

    #[test]
    fn test_resolve_profile_dir_name_vs_path() {
        let home = Path::new("/Users/tester/.manual-browser");

        assert_eq!(
            resolve_profile_dir(home, "work"),
            PathBuf::from("/Users/tester/.manual-browser/profiles/work")
        );
        assert_eq!(
            resolve_profile_dir(home, "./custom"),
            PathBuf::from("./custom")
        );
        assert_eq!(resolve_profile_dir(home, "/tmp/p"), PathBuf::from("/tmp/p"));
    }

    #[test]
    fn test_profile_lock_detection() {
        let dir = temp_test_dir("lock-file");
        assert!(check_profile_lock(&dir).is_ok());

        // Regular SingletonLock file
        std::fs::write(dir.join("SingletonLock"), b"12345").unwrap();
        let err = check_profile_lock(&dir).unwrap_err();
        assert_eq!(err.code, ErrorCode::ProfileInUse);
        let _ = std::fs::remove_dir_all(&dir);

        // Dangling symlink SingletonLock (how Chrome creates it on macOS/Linux)
        #[cfg(unix)]
        {
            let sym_dir = temp_test_dir("lock-symlink");
            std::os::unix::fs::symlink("localhost-99999", sym_dir.join("SingletonLock")).unwrap();
            let err = check_profile_lock(&sym_dir).unwrap_err();
            assert_eq!(err.code, ErrorCode::ProfileInUse);
            let _ = std::fs::remove_dir_all(&sym_dir);
        }
    }

    #[test]
    fn test_discover_chrome_binary_override_and_env() {
        let dir = temp_test_dir("discover-bin");
        let fake_bin = dir.join("fake-chrome");
        std::fs::write(&fake_bin, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&fake_bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_bin, perms).unwrap();
        }

        let found = discover_chrome_binary_with_env(Some(&fake_bin), None, None).unwrap();
        assert_eq!(found, fake_bin);

        let found_env =
            discover_chrome_binary_with_env(None, Some(fake_bin.as_os_str().to_os_string()), None)
                .unwrap();
        assert_eq!(found_env, fake_bin);

        let missing = dir.join("does-not-exist");
        let err = discover_chrome_binary_with_env(Some(&missing), None, None).unwrap_err();
        assert_eq!(err.code, ErrorCode::ChromeNotFound);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_resolve_cdp_ws_url_direct_ws_and_http_json_version() {
        // Direct ws:// passes through untouched without HTTP
        let direct = resolve_cdp_ws_url(
            "ws://127.0.0.1:9999/devtools/browser/x",
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(direct, "ws://127.0.0.1:9999/devtools/browser/x");

        let direct_wss = resolve_cdp_ws_url(
            "wss://example.com:9443/devtools/browser/y",
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert_eq!(direct_wss, "wss://example.com:9443/devtools/browser/y");

        // Ephemeral HTTP server serving /json/version for both http://127.0.0.1:<port> and <port>
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(
                    req.starts_with("GET /json/version HTTP/1.1"),
                    "unexpected HTTP request: {req:?}"
                );
                let body =
                    r#"{"webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/browser/test"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let from_http =
            resolve_cdp_ws_url(&format!("http://127.0.0.1:{port}"), Duration::from_secs(2))
                .await
                .unwrap();
        assert_eq!(from_http, "ws://127.0.0.1:9222/devtools/browser/test");

        let from_port = resolve_cdp_ws_url(&port.to_string(), Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(from_port, "ws://127.0.0.1:9222/devtools/browser/test");

        server.await.unwrap();
    }

    #[tokio::test]
    async fn test_resolve_cdp_ws_url_keep_alive_without_eof() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await.unwrap();
            let body = r#"{"webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/browser/keep"}"#;
            // Intentionally omit space after `Content-Length:` and keep socket open (matches real Chrome).
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length:{}\r\nContent-Type:application/json; charset=UTF-8\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).await.unwrap();
            tokio::time::sleep(Duration::from_secs(10)).await;
        });

        let start = std::time::Instant::now();
        let ws = resolve_cdp_ws_url(&port.to_string(), Duration::from_secs(3))
            .await
            .unwrap();
        assert_eq!(ws, "ws://127.0.0.1:9222/devtools/browser/keep");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "keep-alive /json/version should return immediately, took {:?}",
            start.elapsed()
        );
        server.abort();
    }

    #[test]
    fn test_path_chrome_executable_names() {
        let names = path_chrome_executable_names();
        #[cfg(target_os = "windows")]
        {
            assert!(names.contains(&"chrome.exe"));
            assert!(names.contains(&"chromium.exe"));
        }
        #[cfg(not(target_os = "windows"))]
        {
            assert!(names.contains(&"google-chrome"));
            assert!(names.contains(&"chromium"));
        }
    }

    #[cfg(unix)]
    fn write_executable_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, body).unwrap();
        let mut perms = std::fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_launch_isolated_chrome_reaps_child_on_startup_failure() {
        let dir = temp_test_dir("reap-failure");
        let profile_dir = dir.join("profile");
        std::fs::create_dir_all(&profile_dir).unwrap();
        let pid_file = dir.join("child.pid");
        let script = dir.join("fake-chrome.sh");

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_port = listener.local_addr().unwrap().port();
        drop(listener);

        let active_port_path = profile_dir.join("DevToolsActivePort");
        // Write PID before DevToolsActivePort so the test never races shell startup;
        // verify_active_port_reachable will fail on closed_port and trigger terminate_and_reap.
        write_executable_script(
            &script,
            &format!(
                "#!/bin/sh\necho $$ > \"{}\"\nprintf '%s\\n/devtools/browser/dead\\n' '{closed_port}' > \"{}\"\nexec sleep 30\n",
                pid_file.display(),
                active_port_path.display(),
            ),
        );

        let err = launch_isolated_chrome(&LaunchOptions {
            chrome_path: Some(script),
            user_data_dir: profile_dir,
            startup_timeout: Duration::from_secs(3),
        })
        .await
        .unwrap_err();

        assert_eq!(err.code, ErrorCode::ChromeRemoteDebuggingDisabled);

        let pid_str = std::fs::read_to_string(&pid_file).unwrap();
        let pid = pid_str.trim();
        let alive_check = std::process::Command::new("kill")
            .args(["-0", pid])
            .status()
            .unwrap();
        assert!(
            !alive_check.success(),
            "expected failed-launch child PID {pid} to be killed and reaped"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_launch_isolated_chrome_times_out_and_cleans_up() {
        let dir = temp_test_dir("reap-timeout");
        let profile_dir = dir.join("profile");
        let script = dir.join("fake-chrome-hang.sh");

        write_executable_script(&script, "#!/bin/sh\nexec sleep 30\n");

        let err = launch_isolated_chrome(&LaunchOptions {
            chrome_path: Some(script),
            user_data_dir: profile_dir,
            startup_timeout: Duration::from_millis(150),
        })
        .await
        .unwrap_err();

        assert_eq!(err.code, ErrorCode::ConnectTimeout);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_launch_isolated_chrome_tolerates_coarse_lagging_mtime() {
        let dir = temp_test_dir("coarse-mtime");
        let profile_dir = dir.join("profile");
        std::fs::create_dir_all(&profile_dir).unwrap();

        // Pre-existing stale DevToolsActivePort must still be deleted before spawning.
        std::fs::write(
            profile_dir.join("DevToolsActivePort"),
            "1\n/devtools/browser/stale\n",
        )
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let _accept_task = tokio::spawn(async move {
            let _ = listener.accept().await;
        });

        let script = dir.join("fake-chrome-coarse.sh");
        let active_port_path = profile_dir.join("DevToolsActivePort");
        write_executable_script(
            &script,
            &format!(
                "#!/bin/sh\nprintf '%s\\n/devtools/browser/coarse\\n' '{port}' > \"{p}.tmp\"\ntouch -t 202001010000 \"{p}.tmp\"\nmv \"{p}.tmp\" \"{p}\"\nexec sleep 30\n",
                p = active_port_path.display()
            ),
        );

        let launched = launch_isolated_chrome(&LaunchOptions {
            chrome_path: Some(script),
            user_data_dir: profile_dir.clone(),
            startup_timeout: Duration::from_secs(2),
        })
        .await
        .unwrap();

        assert_eq!(
            launched.ws_url,
            format!("ws://127.0.0.1:{port}/devtools/browser/coarse")
        );

        let _ = std::process::Command::new("kill")
            .args(["-9", &launched.child_pid.to_string()])
            .status();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
