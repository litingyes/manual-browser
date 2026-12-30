pub mod args;
pub mod doctor;
pub mod output;
pub mod preset;
pub mod skills;

use std::process::ExitCode;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cli::args::{
    Cli, Commands, DEFAULT_IDLE_TIMEOUT_SECS, SkillsCommand, resolve_connection_mode,
    resolve_effective_command_timeout_ms, resolve_explicit_pace, resolve_registry_timeout_ms,
    resolve_session_id, to_daemon_command,
};
use crate::cli::doctor::run_doctor_with;
use crate::cli::output::{
    format_human_err, format_human_ok, format_human_warnings, format_json_err, format_json_ok,
};
use crate::cli::preset::{PresetDispatchOutcome, dispatch_preset_command};
use crate::cli::skills::{get_skill, list_skills};
use crate::config::{ConnectionMode, PacePreset, resolve_home_dir};
use crate::daemon::ipc::read_meta;
use crate::daemon::{
    DaemonCommand, DaemonStartOpts, IpcRequest, ResponseMeta, cleanup_dead_session,
    close_all_sessions, run_daemon, send_or_spawn, send_without_spawn,
};
use crate::error::{AppError, ErrorCode};
use crate::preset::{PresetName, find_project_presets_dir, load_preset_by_name};

/// Primary CLI entrypoint shared by `manual-browser` and `mb`.
pub fn main_entry() -> ExitCode {
    let raw_args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let wants_json = raw_args_request_json(&raw_args);

    let cli = match args::parse_from(raw_args) {
        Ok(parsed) => parsed,
        Err(err) => {
            if !err.use_stderr() {
                let _ = err.print();
                return ExitCode::SUCCESS;
            }
            if wants_json {
                let app_err =
                    AppError::new(ErrorCode::InvalidArgs, err.to_string().trim().to_string());
                println!("{}", format_json_err(&app_err, None));
            } else {
                let _ = err.print();
            }
            return ExitCode::from(2);
        }
    };

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            let app_err = AppError::new(
                ErrorCode::DaemonError,
                format!("failed to initialize async runtime: {err}"),
            );
            emit_error(&app_err, cli.json, None);
            return ExitCode::from(1);
        }
    };

    let code = rt.block_on(dispatch(cli));
    ExitCode::from(code.clamp(0, 255) as u8)
}

fn raw_args_request_json(args: &[std::ffi::OsString]) -> bool {
    for arg in args.iter().skip(1) {
        if arg == "--" {
            break;
        }
        if arg == "--json" {
            return true;
        }
    }
    false
}

async fn dispatch(cli: Cli) -> i32 {
    let start = Instant::now();
    let session = match resolve_session_id(&cli) {
        Ok(s) => s,
        Err(err) => {
            emit_error(&err, cli.json, None);
            return err.exit_code();
        }
    };
    let (explicit_mode, effective_mode) = match resolve_connection_mode(&cli) {
        Ok(pair) => pair,
        Err(err) => {
            emit_error(&err, cli.json, None);
            return err.exit_code();
        }
    };
    if let Some(ref preset_name) = cli.preset {
        if let Err(err) = PresetName::parse(preset_name) {
            emit_error(&err, cli.json, None);
            return err.exit_code();
        }
    }
    let explicit_pace = resolve_explicit_pace(&cli);

    if let Commands::Daemon(daemon_args) = cli.command {
        let opts = DaemonStartOpts {
            session,
            connection_mode: effective_mode,
            explicit_pace,
            seed: cli.seed,
            chrome_path: cli.chrome_path,
            connect_timeout_ms: cli.connect_timeout,
            idle_timeout_secs: daemon_args.idle_timeout_secs,
            preset: cli.preset,
            project_presets_dir: daemon_args.project_presets_dir,
            exploring: cli.explore,
        };
        return match run_daemon(opts).await {
            Ok(()) => 0,
            Err(err) => {
                eprintln!("{}", format_human_err(&err));
                err.exit_code()
            }
        };
    }

    let home = resolve_home_dir();
    let cwd = std::env::current_dir().ok();
    let project_presets_dir = cwd
        .as_deref()
        .and_then(|dir| find_project_presets_dir(dir, &home));
    let effective_pace_for_timeout = infer_session_pace_for_timeout(
        &cli,
        explicit_pace,
        &home,
        &session,
        project_presets_dir.as_deref(),
    );
    let cmd_timeout_ms = resolve_effective_command_timeout_ms(&cli, effective_pace_for_timeout);
    let registry_timeout_ms = resolve_registry_timeout_ms(&cli);
    let ipc_timeout = Duration::from_millis(cmd_timeout_ms.saturating_add(5_000));

    let make_request = |command: DaemonCommand| {
        build_ipc_request(
            &cli,
            command,
            explicit_pace,
            explicit_mode.clone(),
            project_presets_dir.as_deref(),
            cmd_timeout_ms,
        )
    };

    let local_meta = |elapsed_start: Instant| ResponseMeta {
        session: session.as_str().to_string(),
        target_id: None,
        pace: explicit_pace.unwrap_or(PacePreset::Natural),
        attention_state: "focused".to_string(),
        elapsed_ms: elapsed_start.elapsed().as_millis() as u64,
        preset: None,
        preset_binding: None,
        preset_guide_hint: None,
        handoff_required: None,
        exploring: None,
        warnings: Vec::new(),
    };

    match &cli.command {
        Commands::Doctor => {
            let reach_timeout = Duration::from_millis(cli.connect_timeout.clamp(1, 1_500));
            let data = run_doctor_with(&home, cli.chrome_path.as_deref(), reach_timeout).await;
            emit_ok(&cli.command, &data, &local_meta(start), cli.json);
            return 0;
        }
        Commands::Skills { action } => {
            let res: Result<Value, AppError> = match action {
                SkillsCommand::List => Ok(list_skills()),
                SkillsCommand::Get { name } => get_skill(name),
            };
            return match res {
                Ok(data) => {
                    emit_ok(&cli.command, &data, &local_meta(start), cli.json);
                    0
                }
                Err(err) => {
                    emit_error(&err, cli.json, Some(&local_meta(start)));
                    err.exit_code()
                }
            };
        }
        Commands::Preset { action } => {
            let cwd_ref = cwd.as_deref().unwrap_or_else(|| std::path::Path::new("."));
            let base_req = make_request(DaemonCommand::PresetResume);
            return match dispatch_preset_command(
                action,
                project_presets_dir.as_deref(),
                cwd_ref,
                &home,
                &session,
                base_req,
                ipc_timeout,
                registry_timeout_ms,
            )
            .await
            {
                Ok(PresetDispatchOutcome::Local { data, meta }) => {
                    let meta = meta.unwrap_or_else(|| local_meta(start));
                    if !cli.json && matches!(action, crate::cli::args::PresetCommand::Guide { .. })
                    {
                        if let Some(stale_msg) = data.get("stale_warning").and_then(Value::as_str) {
                            eprintln!("warning: {stale_msg}");
                        }
                    }
                    emit_ok(&cli.command, &data, &meta, cli.json);
                    0
                }
                Ok(PresetDispatchOutcome::Ipc(resp)) => {
                    emit_ipc_response(&cli.command, resp, cli.json)
                }
                Err(err) => {
                    if !cli.json
                        && matches!(
                            action,
                            crate::cli::args::PresetCommand::Validate { .. }
                                | crate::cli::args::PresetCommand::Verify(_)
                                | crate::cli::args::PresetCommand::Install(_)
                                | crate::cli::args::PresetCommand::Update(_)
                                | crate::cli::args::PresetCommand::Remove(_)
                        )
                    {
                        if let Some(ref details) = err.details {
                            let details_text =
                                format_human_ok(&cli.command, details, &local_meta(start));
                            if !details_text.is_empty() {
                                eprintln!("{details_text}");
                            }
                        }
                    }
                    emit_error(&err, cli.json, Some(&local_meta(start)));
                    err.exit_code()
                }
            };
        }
        Commands::Close(args) if args.all && !args.keep_tab => {
            return match close_all_sessions(&home).await {
                Ok(closed_count) => {
                    let data = json!({ "closed_count": closed_count });
                    emit_ok(&cli.command, &data, &local_meta(start), cli.json);
                    0
                }
                Err(err) => {
                    emit_error(&err, cli.json, Some(&local_meta(start)));
                    err.exit_code()
                }
            };
        }
        Commands::Status => {
            let req = make_request(DaemonCommand::Status);
            return match send_without_spawn(&home, &session, &req, ipc_timeout).await {
                Ok(Some(resp)) => emit_ipc_response(&cli.command, resp, cli.json),
                Ok(None) => {
                    let data = json!({
                        "running": false,
                        "session": session.as_str(),
                    });
                    emit_ok(&cli.command, &data, &local_meta(start), cli.json);
                    0
                }
                Err(err) => {
                    emit_error(&err, cli.json, Some(&local_meta(start)));
                    err.exit_code()
                }
            };
        }
        Commands::Close(args) if !args.all => {
            let req = make_request(DaemonCommand::Close {
                keep_tab: args.keep_tab,
            });
            return match send_without_spawn(&home, &session, &req, ipc_timeout).await {
                Ok(Some(resp)) => emit_ipc_response(&cli.command, resp, cli.json),
                Ok(None) => {
                    cleanup_dead_session(&home, &session);
                    let data = json!({
                        "session": session.as_str(),
                        "closed": false,
                        "already_stopped": true,
                    });
                    emit_ok(&cli.command, &data, &local_meta(start), cli.json);
                    0
                }
                Err(err) => {
                    emit_error(&err, cli.json, Some(&local_meta(start)));
                    err.exit_code()
                }
            };
        }
        _ => {}
    }

    let command = match to_daemon_command(&cli) {
        Ok(Some(cmd)) => cmd,
        Ok(None) => return 0,
        Err(err) => {
            emit_error(&err, cli.json, Some(&local_meta(start)));
            return err.exit_code();
        }
    };

    let idle_timeout_secs = read_idle_timeout_env();
    let start_opts = DaemonStartOpts {
        session: session.clone(),
        connection_mode: effective_mode,
        explicit_pace,
        seed: cli.seed,
        chrome_path: cli.chrome_path.clone(),
        connect_timeout_ms: cli.connect_timeout,
        idle_timeout_secs,
        preset: cli.preset.clone(),
        project_presets_dir: project_presets_dir.clone(),
        exploring: cli.explore,
    };

    let req = make_request(command);

    // Give the client IPC read a slight cushion above command timeout so daemon-side
    // timeouts (`wait --text`, etc.) return structured responses cleanly.
    match send_or_spawn(&session, &start_opts, req, ipc_timeout).await {
        Ok(resp) => emit_ipc_response(&cli.command, resp, cli.json),
        Err(err) => {
            emit_error(&err, cli.json, Some(&local_meta(start)));
            err.exit_code()
        }
    }
}

fn emit_ipc_response(command: &Commands, resp: crate::daemon::IpcResponse, as_json: bool) -> i32 {
    if resp.ok {
        let data = resp.data.unwrap_or(Value::Null);
        emit_ok(command, &data, &resp.meta, as_json);
        0
    } else {
        let err = resp.error.unwrap_or_else(|| {
            AppError::new(ErrorCode::DaemonError, "daemon returned an unknown error")
        });
        emit_error(&err, as_json, Some(&resp.meta));
        err.exit_code()
    }
}

fn read_idle_timeout_env() -> u64 {
    std::env::var("MANUAL_BROWSER_IDLE_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_IDLE_TIMEOUT_SECS)
}

fn emit_ok(command: &Commands, data: &Value, meta: &ResponseMeta, as_json: bool) {
    if as_json {
        println!("{}", format_json_ok(data, meta));
    } else {
        for line in format_human_warnings(&meta.warnings) {
            eprintln!("{line}");
        }
        if meta.preset_guide_hint == Some(true) {
            if let Some(ref preset) = meta.preset {
                eprintln!(
                    "hint: site preset {preset:?} attached; run `manual-browser preset guide {preset}` to read its guide."
                );
            }
        }
        let text = format_human_ok(command, data, meta);
        if !text.is_empty() {
            println!("{text}");
        }
    }
}

fn infer_session_pace_for_timeout(
    cli: &Cli,
    explicit_pace: Option<PacePreset>,
    home: &std::path::Path,
    session: &crate::config::SessionId,
    project_presets_dir: Option<&std::path::Path>,
) -> PacePreset {
    if let Some(pace) = explicit_pace {
        return pace;
    }
    if cli.explore {
        return PacePreset::Careful;
    }
    if let Some(meta) = read_meta(home, session) {
        return meta.pace;
    }
    if let Some(ref preset_name) = cli.preset {
        if let Ok(handle) = load_preset_by_name(preset_name, project_presets_dir, home) {
            if let Some(default_pace) = handle.compiled().default_pace {
                return default_pace;
            }
        }
    }
    PacePreset::Natural
}

fn build_ipc_request(
    cli: &Cli,
    command: DaemonCommand,
    explicit_pace: Option<PacePreset>,
    explicit_mode: Option<ConnectionMode>,
    project_presets_dir: Option<&std::path::Path>,
    timeout_ms: u64,
) -> IpcRequest {
    let is_read_only_status = matches!(
        command,
        DaemonCommand::Status | DaemonCommand::PresetStatus | DaemonCommand::ExploreStatus
    );
    let mut req = IpcRequest::new(command);
    if !matches!(
        req.command,
        DaemonCommand::PresetStatus | DaemonCommand::ExploreStatus
    ) {
        req.pace = explicit_pace;
    }
    req.connection_mode = explicit_mode;
    req.seed = cli.seed;
    req.timeout_ms = Some(timeout_ms);
    if !is_read_only_status {
        req.preset = cli.preset.clone();
        req.project_presets_dir = project_presets_dir.map(std::path::Path::to_path_buf);
        req.explore = cli.explore;
    }
    req
}

fn emit_error(err: &AppError, as_json: bool, meta: Option<&ResponseMeta>) {
    if as_json {
        println!("{}", format_json_err(err, meta));
    } else {
        if let Some(meta) = meta {
            for line in format_human_warnings(&meta.warnings) {
                eprintln!("{line}");
            }
        }
        eprintln!("{}", format_human_err(err));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn test_status_request_clears_preset_and_explore_fields() {
        let cli = args::parse_from([
            "manual-browser",
            "--preset",
            "google-flow",
            "--explore",
            "--pace",
            "careful",
            "--isolated",
            "--seed",
            "42",
            "status",
        ])
        .unwrap();
        let presets_dir = Path::new("/tmp/repo/.manual-browser/presets");

        let status_req = build_ipc_request(
            &cli,
            DaemonCommand::Status,
            Some(PacePreset::Careful),
            Some(ConnectionMode::Isolated),
            Some(presets_dir),
            30_000,
        );
        assert_eq!(status_req.preset, None);
        assert_eq!(status_req.project_presets_dir, None);
        assert!(!status_req.explore);
        assert_eq!(status_req.pace, Some(PacePreset::Careful));
        assert_eq!(status_req.connection_mode, Some(ConnectionMode::Isolated));
        assert_eq!(status_req.seed, Some(42));

        let open_req = build_ipc_request(
            &cli,
            DaemonCommand::Open {
                url: "https://example.com".to_string(),
            },
            Some(PacePreset::Careful),
            Some(ConnectionMode::Isolated),
            Some(presets_dir),
            30_000,
        );
        assert_eq!(open_req.preset.as_deref(), Some("google-flow"));
        assert_eq!(open_req.project_presets_dir.as_deref(), Some(presets_dir));
        assert!(open_req.explore);

        for ro_cmd in [DaemonCommand::PresetStatus, DaemonCommand::ExploreStatus] {
            let ro_req = build_ipc_request(
                &cli,
                ro_cmd,
                Some(PacePreset::Careful),
                Some(ConnectionMode::Isolated),
                Some(presets_dir),
                30_000,
            );
            assert_eq!(ro_req.pace, None);
            assert_eq!(ro_req.preset, None);
            assert_eq!(ro_req.project_presets_dir, None);
            assert!(!ro_req.explore);
            assert_eq!(ro_req.connection_mode, Some(ConnectionMode::Isolated));
            assert_eq!(ro_req.seed, Some(42));
        }
    }

    #[test]
    fn test_infer_session_pace_from_persisted_meta_scales_fill_timeout() {
        let tmp = std::env::temp_dir().join(format!(
            "mb-cli-timeout-meta-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let session = crate::config::SessionId::parse("careful-sess").unwrap();
        let dir = crate::daemon::ipc::session_dir(&tmp, &session);
        std::fs::create_dir_all(&dir).unwrap();
        let meta = crate::daemon::DaemonMeta {
            pid: 1,
            binary_version: env!("CARGO_PKG_VERSION").to_string(),
            connection_mode: ConnectionMode::DefaultReuse,
            ws_url: "ws://127.0.0.1:9222/devtools/browser/test".to_string(),
            owned_targets: Vec::new(),
            target_id: None,
            last_url: None,
            pace: PacePreset::Careful,
            explicit_pace: Some(PacePreset::Careful),
            seed: 42,
            owned_chrome_pid: None,
            isolated_dir: None,
            window_id: None,
            preset_name: None,
            preset_path: None,
            preset_binding: None,
            handoff_pending: None,
            exploring: false,
        };
        std::fs::write(
            dir.join("daemon.meta.json"),
            serde_json::to_vec(&meta).unwrap(),
        )
        .unwrap();

        let text_129 = "a".repeat(129);
        let cli = args::parse_from(["manual-browser", "fill", "@e1", &text_129]).unwrap();
        let inferred = infer_session_pace_for_timeout(&cli, None, &tmp, &session, None);
        assert_eq!(inferred, PacePreset::Careful);
        assert_eq!(resolve_effective_command_timeout_ms(&cli, inferred), 87_080);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
