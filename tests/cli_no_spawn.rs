use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

#[cfg(unix)]
use manual_browser::config::SessionId;
#[cfg(unix)]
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
        .current_dir(&home.0)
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

#[test]
fn test_preset_cli_subcommands_no_spawn() {
    let home = TempHome::new("presetcli");

    // 1. `preset init` creates valid starter preset.toml + guide.md in user root.
    let init_out = run_cli(
        &home,
        &[
            "--json",
            "preset",
            "init",
            "my-site",
            "--domain",
            "app.example.com",
            "--user",
        ],
    );
    assert!(
        init_out.status.success(),
        "preset init failed: stdout={} stderr={}",
        String::from_utf8_lossy(&init_out.stdout),
        String::from_utf8_lossy(&init_out.stderr)
    );
    let init_val: Value = serde_json::from_slice(&init_out.stdout).unwrap();
    assert_eq!(init_val["ok"], true);
    assert_eq!(init_val["data"]["name"], "my-site");
    let toml_path = PathBuf::from(init_val["data"]["toml_path"].as_str().unwrap());
    let guide_path = PathBuf::from(init_val["data"]["guide_path"].as_str().unwrap());
    assert!(toml_path.is_file(), "preset.toml should exist");
    assert!(guide_path.is_file(), "guide.md should exist");

    // 2. `preset list --json` lists the newly created valid preset.
    let list_out = run_cli(&home, &["--json", "preset", "list"]);
    assert!(
        list_out.status.success(),
        "preset list failed: stderr={}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let list_val: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    assert_eq!(list_val["ok"], true);
    let presets = list_val["data"]["presets"].as_array().unwrap();
    let my_site = presets
        .iter()
        .find(|p| p["name"] == "my-site")
        .expect("preset list must include my-site");
    assert_eq!(my_site["valid"], true);
    assert_eq!(my_site["source"], "user");

    // 3. `preset validate` exits 0 for valid preset and exit code 2 for invalid preset.
    let validate_ok = run_cli(&home, &["--json", "preset", "validate", "my-site"]);
    assert!(
        validate_ok.status.success(),
        "preset validate valid failed: stdout={} stderr={}",
        String::from_utf8_lossy(&validate_ok.stdout),
        String::from_utf8_lossy(&validate_ok.stderr)
    );
    let val_ok: Value = serde_json::from_slice(&validate_ok.stdout).unwrap();
    assert_eq!(val_ok["ok"], true);
    assert_eq!(val_ok["data"]["valid"], true);

    // 4. `preset guide` prints guide.md content.
    let guide_out = run_cli(&home, &["--json", "preset", "guide", "my-site"]);
    assert!(
        guide_out.status.success(),
        "preset guide failed: stderr={}",
        String::from_utf8_lossy(&guide_out.stderr)
    );
    let guide_val: Value = serde_json::from_slice(&guide_out.stdout).unwrap();
    assert_eq!(guide_val["ok"], true);
    let guide_content = guide_val["data"]["content"].as_str().unwrap();
    assert!(guide_content.contains("my-site"));
    assert!(guide_content.contains("app.example.com"));

    // Corrupt preset.toml and verify `preset validate` exits 2 with preset_invalid.
    let original_toml = std::fs::read_to_string(&toml_path).unwrap();
    std::fs::write(&toml_path, "schema_version = 999\nname = \"my-site\"\n").unwrap();
    let validate_bad = run_cli(&home, &["--json", "preset", "validate", "my-site"]);
    assert_eq!(validate_bad.status.code(), Some(2));
    let val_bad: Value = serde_json::from_slice(&validate_bad.stdout).unwrap();
    assert_eq!(val_bad["ok"], false);
    assert_eq!(val_bad["error"]["code"], "preset_invalid");
    std::fs::write(&toml_path, original_toml).unwrap();

    // 5. `preset explore start` fails non-zero with `--explore open` hint and spawns nothing.
    let explore_out = run_cli(
        &home,
        &[
            "--isolated",
            "--chrome-path",
            "/nonexistent/chrome",
            "--json",
            "preset",
            "explore",
            "start",
        ],
    );
    assert!(!explore_out.status.success());
    let explore_val: Value = serde_json::from_slice(&explore_out.stdout).unwrap();
    assert_eq!(explore_val["ok"], false);
    assert_eq!(explore_val["error"]["code"], "daemon_error");
    assert!(
        explore_val["error"]["hint"]
            .as_str()
            .is_some_and(|h| h.contains("--explore open")),
        "expected --explore open hint, got {explore_val}"
    );
    assert!(
        !home.0.join("sessions").exists(),
        "preset explore start must not spawn daemon/session directory"
    );

    // 6. `skills get preset-author` prints embedded preset authoring skill.
    let skill_out = run_cli(&home, &["--json", "skills", "get", "preset-author"]);
    assert!(
        skill_out.status.success(),
        "skills get preset-author failed: stderr={}",
        String::from_utf8_lossy(&skill_out.stderr)
    );
    let skill_val: Value = serde_json::from_slice(&skill_out.stdout).unwrap();
    assert_eq!(skill_val["ok"], true);
    assert_eq!(skill_val["data"]["name"], "preset-author");
    assert!(
        skill_val["data"]["content"]
            .as_str()
            .is_some_and(|c| c.contains("preset draft"))
    );

    // 7. `--no-preset` flag is rejected with exit code 2.
    let no_preset_out = run_cli(&home, &["--no-preset", "status"]);
    assert_eq!(
        no_preset_out.status.code(),
        Some(2),
        "expected exit code 2 for --no-preset, got {:?}, stderr={}",
        no_preset_out.status.code(),
        String::from_utf8_lossy(&no_preset_out.stderr)
    );

    // 8. New preset commands (`verify`, `explore capture`, `search`, `install`, `update`, `remove`, `report`)
    // never spawn Chrome or create session files.
    let verify_ok = run_cli(&home, &["--json", "preset", "verify", "my-site"]);
    assert!(verify_ok.status.success());

    let verify_live_offline = run_cli(
        &home,
        &[
            "--isolated",
            "--chrome-path",
            "/nonexistent/chrome",
            "--json",
            "preset",
            "verify",
            "my-site",
            "--live",
        ],
    );
    assert!(!verify_live_offline.status.success());

    let capture_offline = run_cli(
        &home,
        &[
            "--isolated",
            "--chrome-path",
            "/nonexistent/chrome",
            "--json",
            "preset",
            "explore",
            "capture",
            "--note",
            "Offline check",
        ],
    );
    assert!(!capture_offline.status.success());

    let report_no_token = run_cli(
        &home,
        &[
            "--json",
            "preset",
            "report",
            "my-site",
            "--status",
            "broken",
            "--reason",
            "selector-changed",
            "--registry",
            "http://127.0.0.1:9",
        ],
    );
    assert!(!report_no_token.status.success());
    let report_val: Value = serde_json::from_slice(&report_no_token.stdout).unwrap();
    assert_eq!(report_val["error"]["code"], "registry_error");

    let search_offline = run_cli(
        &home,
        &[
            "--json",
            "preset",
            "search",
            "demo",
            "--registry",
            "http://127.0.0.1:9",
        ],
    );
    assert!(!search_offline.status.success());

    let install_bad = run_cli(&home, &["--json", "preset", "install", "npm:@scope/pkg"]);
    assert_eq!(install_bad.status.code(), Some(2));

    let update_local = run_cli(&home, &["--json", "preset", "update", "my-site"]);
    assert_eq!(update_local.status.code(), Some(2));

    let remove_no_yes = run_cli(&home, &["--json", "preset", "remove", "my-site", "--user"]);
    assert_eq!(remove_no_yes.status.code(), Some(2));

    assert!(
        !home.0.join("sessions").exists(),
        "new preset subcommands must never spawn daemon/session directory"
    );
}

#[cfg(unix)]
#[test]
fn test_preset_list_with_custom_manual_browser_home_ignores_os_home_presets() {
    fn write_test_preset(root: &std::path::Path, name: &str, domain: &str) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("preset.toml"),
            format!(
                "schema_version = 1\nname = {name:?}\ndescription = \"test preset\"\ndomains = [{domain:?}]\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("guide.md"), format!("# {name}\n")).unwrap();
    }

    let sandbox = TempHome::new("customhome");
    let fake_os_home = sandbox.0.join("os_home");
    let os_presets = fake_os_home.join(".manual-browser").join("presets");
    let custom_mb_home = sandbox.0.join("custom_mb_home");
    let custom_presets = custom_mb_home.join("presets");
    let repo_dir = fake_os_home.join("work").join("repo");
    let nested_dir = repo_dir.join("sub");
    std::fs::create_dir_all(&nested_dir).unwrap();

    write_test_preset(&os_presets, "os-global-only", "os.example.com");
    write_test_preset(&custom_presets, "custom-only", "custom.example.com");

    // 1. No project-local presets under repo_dir: ~/.manual-browser/presets must NOT be treated
    //    as project_presets_dir when MANUAL_BROWSER_HOME points elsewhere.
    let out_no_proj = Command::new(env!("CARGO_BIN_EXE_manual-browser"))
        .current_dir(&repo_dir)
        .env("HOME", &fake_os_home)
        .env("MANUAL_BROWSER_HOME", &custom_mb_home)
        .args(["--json", "preset", "list"])
        .output()
        .expect("failed to run manual-browser binary");
    assert!(
        out_no_proj.status.success(),
        "preset list failed: stderr={}",
        String::from_utf8_lossy(&out_no_proj.stderr)
    );
    let val_no_proj: Value = serde_json::from_slice(&out_no_proj.stdout).unwrap();
    assert_eq!(val_no_proj["ok"], true);
    assert!(
        val_no_proj["data"]["project_presets_dir"].is_null(),
        "expected null project_presets_dir, got {}",
        val_no_proj["data"]["project_presets_dir"]
    );
    assert_eq!(
        val_no_proj["data"]["user_presets_dir"].as_str(),
        Some(custom_presets.display().to_string().as_str())
    );
    let presets = val_no_proj["data"]["presets"].as_array().unwrap();
    let custom_entry = presets
        .iter()
        .find(|p| p["name"] == "custom-only")
        .expect("preset list must include custom-only");
    assert_eq!(custom_entry["source"], "user");
    assert_eq!(custom_entry["valid"], true);
    assert!(
        presets.iter().all(|p| p["name"] != "os-global-only"),
        "os-global-only must not appear in preset list: {presets:?}"
    );

    // 2. With a genuine project preset under repo_dir/.manual-browser/presets, running from
    //    repo_dir/sub must discover it while still ignoring ~/.manual-browser/presets.
    let repo_presets = repo_dir.join(".manual-browser").join("presets");
    write_test_preset(&repo_presets, "project-only", "project.example.com");

    let out_with_proj = Command::new(env!("CARGO_BIN_EXE_manual-browser"))
        .current_dir(&nested_dir)
        .env("HOME", &fake_os_home)
        .env("MANUAL_BROWSER_HOME", &custom_mb_home)
        .args(["--json", "preset", "list"])
        .output()
        .expect("failed to run manual-browser binary");
    assert!(
        out_with_proj.status.success(),
        "preset list failed: stderr={}",
        String::from_utf8_lossy(&out_with_proj.stderr)
    );
    let val_with_proj: Value = serde_json::from_slice(&out_with_proj.stdout).unwrap();
    assert_eq!(val_with_proj["ok"], true);
    let reported_proj = PathBuf::from(
        val_with_proj["data"]["project_presets_dir"]
            .as_str()
            .unwrap(),
    );
    assert!(
        reported_proj.ends_with("repo/.manual-browser/presets"),
        "expected project_presets_dir ending with repo/.manual-browser/presets, got {reported_proj:?}"
    );
    assert_eq!(
        std::fs::canonicalize(&reported_proj).unwrap(),
        std::fs::canonicalize(&repo_presets).unwrap()
    );
    let presets = val_with_proj["data"]["presets"].as_array().unwrap();
    let project_entry = presets
        .iter()
        .find(|p| p["name"] == "project-only")
        .expect("preset list must include project-only");
    assert_eq!(project_entry["source"], "project");
    let custom_entry = presets
        .iter()
        .find(|p| p["name"] == "custom-only")
        .expect("preset list must include custom-only");
    assert_eq!(custom_entry["source"], "user");
    assert!(
        presets.iter().all(|p| p["name"] != "os-global-only"),
        "os-global-only must still not appear in preset list: {presets:?}"
    );
}

#[test]
fn test_preset_verify_from_session_offline_multi_state() {
    let home = TempHome::new("verifyjournal");
    let preset_dir = home.0.join("presets").join("multi-app");
    std::fs::create_dir_all(&preset_dir).unwrap();
    std::fs::write(
        preset_dir.join("preset.toml"),
        r#"
schema_version = 1
name = "multi-app"
domains = ["app.example.com"]

[[action_rules]]
id = "submit-btn"
commands = ["click"]
match_role = ["button"]
match_name_regex = "(?i)^generate$"
mode = "cooldown"
min_interval_secs = 30

[[action_rules]]
id = "delete-menu"
commands = ["click"]
match_role = ["menuitem"]
match_name_regex = "(?i)^delete$"
mode = "handoff"
"#,
    )
    .unwrap();
    std::fs::write(preset_dir.join("guide.md"), "# multi-app\n").unwrap();

    let explore_dir = home.0.join("explore");
    std::fs::create_dir_all(&explore_dir).unwrap();
    let journal_lines = [
        serde_json::json!({
            "kind": "capture",
            "ts_ms": 1,
            "seq": 1,
            "host": "app.example.com",
            "path_pattern": "/project/*",
            "title": "Project",
            "note": "Main view",
            "ref_count": 1,
            "landmarks": [{ "role": "button", "name": "Generate" }]
        }),
        serde_json::json!({
            "kind": "capture",
            "ts_ms": 2,
            "seq": 2,
            "host": "app.example.com",
            "path_pattern": "/project/*",
            "title": "Project",
            "note": "More options menu",
            "ref_count": 1,
            "landmarks": [{ "role": "menuitem", "name": "Delete" }]
        }),
    ]
    .into_iter()
    .map(|v| v.to_string())
    .collect::<Vec<_>>()
    .join("\n");
    std::fs::write(explore_dir.join("explore-audit.jsonl"), journal_lines).unwrap();

    let verify_out = run_cli(
        &home,
        &[
            "--json",
            "preset",
            "verify",
            "multi-app",
            "--from-session",
            "explore-audit",
        ],
    );
    assert!(
        verify_out.status.success(),
        "preset verify --from-session failed: stdout={} stderr={}",
        String::from_utf8_lossy(&verify_out.stdout),
        String::from_utf8_lossy(&verify_out.stderr)
    );
    let val: Value = serde_json::from_slice(&verify_out.stdout).unwrap();
    assert_eq!(val["ok"], true);
    assert_eq!(val["data"]["valid"], true);
    assert_eq!(val["data"]["journal"]["capture_count"], 2);
    let rules = val["data"]["journal"]["action_rules"].as_array().unwrap();
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0]["status"], "rule_matched_ok");
    assert_eq!(rules[1]["status"], "rule_matched_ok");
    assert!(
        !home.0.join("sessions").exists(),
        "preset verify --from-session must not spawn daemon or Chrome"
    );

    let missing_name = run_cli(
        &home,
        &[
            "--json",
            "preset",
            "verify",
            "--from-session",
            "explore-audit",
        ],
    );
    assert_eq!(missing_name.status.code(), Some(2));
}
