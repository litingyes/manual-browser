use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

fn short_temp_home() -> PathBuf {
    // Keep Unix domain socket path well under macOS/Linux 103-byte sun_path limit.
    let id = &Uuid::new_v4().simple().to_string()[..8];
    let home = PathBuf::from(format!("/tmp/mb-live-{id}"));
    std::fs::create_dir_all(&home).unwrap();
    home
}

fn run_cli(home: &Path, args: &[&str]) -> (bool, Value, String, String) {
    let bin = env!("CARGO_BIN_EXE_manual-browser");
    let output = Command::new(bin)
        .env("MANUAL_BROWSER_HOME", home)
        .args(args)
        .output()
        .expect("failed to execute manual-browser binary");

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let parsed: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|err| {
        panic!(
            "failed to parse JSON stdout for {args:?}: {err}\nstatus={:?}\nstdout={stdout}\nstderr={stderr}",
            output.status
        )
    });
    (output.status.success(), parsed, stdout, stderr)
}

fn find_ref_by_role_and_name(snapshot_text: &str, role: &str, needle: &str) -> Option<String> {
    let needle_lower = needle.to_ascii_lowercase();
    for line in snapshot_text.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !lower.contains(role) || !lower.contains(&needle_lower) {
            continue;
        }
        if let Some(start) = trimmed.rfind("[@e") {
            if let Some(end_rel) = trimmed[start + 1..].find(']') {
                return Some(trimmed[start + 1..start + 1 + end_rel].to_string());
            }
        }
    }
    None
}

type HttpHandler = Arc<dyn Fn(&str) -> (String, String, String) + Send + Sync>;

async fn spawn_http_server(listener: TcpListener, handler: HttpHandler) {
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            break;
        };
        let handler = Arc::clone(&handler);
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            let Ok(n) = stream.read(&mut buf).await else {
                return;
            };
            if n == 0 {
                return;
            }
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/");
            let (status, content_type, body) = handler(path);
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        });
    }
}

#[tokio::test]
#[ignore = "requires local Google Chrome; run with cargo test --test live_chrome -- --ignored --nocapture"]
async fn test_live_chrome_isolated_oopif_end_to_end() {
    let home = short_temp_home();
    let screenshot_path = home.join("annotated.png");
    let frame_clicked = Arc::new(AtomicBool::new(false));
    let frame_clicked_srv = Arc::clone(&frame_clicked);

    // Server 2 hosts the cross-origin iframe document.
    let frame_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let frame_port = frame_listener.local_addr().unwrap().port();
    let frame_host = if TcpStream::connect(("localhost", frame_port)).await.is_ok() {
        // Different hostname (`127.0.0.1` vs `localhost`) triggers true cross-site OOPIF in Chrome.
        "localhost"
    } else {
        "127.0.0.1"
    };
    let frame_url = format!("http://{frame_host}:{frame_port}/frame");

    let frame_server = tokio::spawn(spawn_http_server(
        frame_listener,
        Arc::new(move |path| {
            if path.starts_with("/frame-clicked") {
                frame_clicked_srv.store(true, Ordering::SeqCst);
                return (
                    "200 OK".to_string(),
                    "text/plain; charset=utf-8".to_string(),
                    "ok".to_string(),
                );
            }
            let html = r#"<!doctype html>
<html>
<head><meta charset="utf-8"><title>Child Frame</title></head>
<body style="font-family: sans-serif; margin: 16px;">
  <h2>Cross-Origin Frame</h2>
  <button id="frame-btn" type="button" style="padding: 12px 24px; font-size: 16px;"
    onclick="this.textContent='Frame Clicked'; fetch('/frame-clicked');">
    Click Frame Button
  </button>
</body>
</html>"#;
            (
                "200 OK".to_string(),
                "text/html; charset=utf-8".to_string(),
                html.to_string(),
            )
        }),
    ));

    // Server 1 hosts the main document embedding the cross-origin iframe.
    let main_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let main_port = main_listener.local_addr().unwrap().port();
    let main_url = format!("http://127.0.0.1:{main_port}/");
    let frame_url_for_main = frame_url.clone();

    let main_server = tokio::spawn(spawn_http_server(
        main_listener,
        Arc::new(move |_path| {
            let html = format!(
                r#"<!doctype html>
<html>
<head><meta charset="utf-8"><title>Manual Browser Live Test</title></head>
<body style="font-family: sans-serif; padding: 24px;">
  <h1>Manual Browser Smoke Test</h1>
  <label for="name">Name</label>
  <input id="name" type="text" value="old" aria-label="Name" style="padding: 8px; font-size: 16px; width: 280px;" />
  <div style="margin-top: 24px;">
    <iframe id="child-frame" src="{frame_url_for_main}" width="460" height="180" style="border: 2px solid #333;"></iframe>
  </div>
</body>
</html>"#
            );
            (
                "200 OK".to_string(),
                "text/html; charset=utf-8".to_string(),
                html,
            )
        }),
    ));

    eprintln!(
        "main_url={main_url} frame_url={frame_url} home={}",
        home.display()
    );

    // Always clean up session and temp dir even if an assertion panics.
    let cleanup_home = home.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let session = "live-smoke";

        let (ok, open_json, out, err) = run_cli(
            &home,
            &[
                "--session",
                session,
                "--isolated",
                "--pace",
                "brisk",
                "--json",
                "open",
                &main_url,
            ],
        );
        if !ok || open_json["ok"] != true {
            return Err(format!("open failed:\nstdout={out}\nstderr={err}"));
        }
        eprintln!("open: {open_json}");

        // Wait briefly for the cross-origin iframe button to appear in the AX tree.
        let (ok, wait_json, out, err) = run_cli(
            &home,
            &[
                "--session",
                session,
                "--json",
                "wait",
                "--text",
                "Click Frame Button",
            ],
        );
        if !ok || wait_json["ok"] != true {
            return Err(format!(
                "wait for iframe button failed:\nstdout={out}\nstderr={err}"
            ));
        }

        let (ok, snap_json, out, err) =
            run_cli(&home, &["--session", session, "--json", "snapshot", "-i"]);
        if !ok || snap_json["ok"] != true {
            return Err(format!("snapshot -i failed:\nstdout={out}\nstderr={err}"));
        }
        let snap_text = snap_json["data"]["text"].as_str().unwrap_or("");
        eprintln!("snapshot:\n{snap_text}");

        let input_ref = find_ref_by_role_and_name(snap_text, "textbox", "name")
            .ok_or_else(|| format!("could not find Name textbox in snapshot:\n{snap_text}"))?;
        let frame_btn_ref = find_ref_by_role_and_name(snap_text, "button", "click frame button")
            .ok_or_else(|| format!("could not find iframe button in snapshot:\n{snap_text}"))?;
        eprintln!("refs: input={input_ref} frame_btn={frame_btn_ref}");

        let (ok, fill_json, out, err) = run_cli(
            &home,
            &[
                "--session",
                session,
                "--json",
                "fill",
                &input_ref,
                "hello world",
            ],
        );
        if !ok || fill_json["ok"] != true {
            return Err(format!("fill failed:\nstdout={out}\nstderr={err}"));
        }

        let (ok, val_json, out, err) = run_cli(
            &home,
            &["--session", session, "--json", "get", "value", &input_ref],
        );
        if !ok || val_json["ok"] != true {
            return Err(format!("get value failed:\nstdout={out}\nstderr={err}"));
        }
        let actual_value = val_json["data"]["value"].as_str().unwrap_or("");
        eprintln!("input value after fill: {actual_value:?}");
        if actual_value != "hello world" {
            return Err(format!(
                "expected fill to clear 'old' and yield 'hello world', got {actual_value:?}"
            ));
        }

        let (ok, click_json, out, err) = run_cli(
            &home,
            &["--session", session, "--json", "click", &frame_btn_ref],
        );
        if !ok || click_json["ok"] != true {
            return Err(format!(
                "click inside cross-origin iframe failed:\nstdout={out}\nstderr={err}"
            ));
        }
        eprintln!("click frame btn: {click_json}");

        let (ok, wait_clicked, out, err) = run_cli(
            &home,
            &[
                "--session",
                session,
                "--json",
                "wait",
                "--text",
                "Frame Clicked",
            ],
        );
        if !ok || wait_clicked["ok"] != true {
            return Err(format!(
                "wait for 'Frame Clicked' failed:\nstdout={out}\nstderr={err}"
            ));
        }

        if !frame_clicked.load(Ordering::SeqCst) {
            return Err("iframe HTTP server did not receive /frame-clicked beacon".to_string());
        }

        let shot_arg = screenshot_path.to_string_lossy().into_owned();
        let (ok, shot_json, out, err) = run_cli(
            &home,
            &[
                "--session",
                session,
                "--json",
                "screenshot",
                &shot_arg,
                "--annotate",
            ],
        );
        if !ok || shot_json["ok"] != true {
            return Err(format!(
                "screenshot --annotate failed:\nstdout={out}\nstderr={err}"
            ));
        }
        eprintln!("screenshot: {shot_json}");
        let png_bytes = std::fs::read(&screenshot_path)
            .map_err(|e| format!("failed reading screenshot PNG: {e}"))?;
        if png_bytes.len() < 100 || !png_bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(format!(
                "invalid or empty screenshot PNG ({} bytes)",
                png_bytes.len()
            ));
        }

        let (ok, close_json, out, err) = run_cli(&home, &["--session", session, "--json", "close"]);
        if !ok || close_json["ok"] != true {
            return Err(format!("close failed:\nstdout={out}\nstderr={err}"));
        }

        // Wait briefly for daemon process shutdown & ephemeral dir cleanup.
        let mut remaining_entries = Vec::new();
        for _ in 0..40 {
            let tmp_dir = home.join("tmp");
            if !tmp_dir.exists() {
                remaining_entries.clear();
                break;
            }
            remaining_entries = std::fs::read_dir(&tmp_dir)
                .map(|rd| rd.flatten().map(|e| e.path()).collect::<Vec<_>>())
                .unwrap_or_default();
            if remaining_entries.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if !remaining_entries.is_empty() {
            return Err(format!(
                "ephemeral --isolated profile dir was not cleaned up: {remaining_entries:?}"
            ));
        }

        Ok(())
    })
    .await
    .unwrap();

    main_server.abort();
    frame_server.abort();

    if res.is_err() {
        let _ = Command::new(env!("CARGO_BIN_EXE_manual-browser"))
            .env("MANUAL_BROWSER_HOME", &cleanup_home)
            .args(["--session", "live-smoke", "close"])
            .output();
    }
    let _ = std::fs::remove_dir_all(&cleanup_home);

    res.unwrap();
}
