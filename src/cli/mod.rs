pub mod args;
pub mod doctor;
pub mod output;
pub mod skills;

use std::process::ExitCode;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::cli::args::{
    Cli, Commands, DEFAULT_IDLE_TIMEOUT_SECS, SkillsCommand, resolve_connection_mode,
    resolve_explicit_pace, resolve_session_id, to_daemon_command,
};
use crate::cli::doctor::run_doctor_with;
use crate::cli::output::{format_human_err, format_human_ok, format_json_err, format_json_ok};
use crate::cli::skills::{get_skill, list_skills};
use crate::config::{PacePreset, resolve_home_dir};
use crate::daemon::{
    DaemonCommand, DaemonStartOpts, IpcRequest, ResponseMeta, cleanup_dead_session,
    close_all_sessions, run_daemon, send_or_spawn, send_without_spawn,
};
use crate::error::{AppError, ErrorCode};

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
    let explicit_pace = resolve_explicit_pace(&cli);

    if let Commands::Daemon {
        idle_timeout_secs,
        preset,
        explore,
        project_presets_dir,
    } = cli.command
    {
        let opts = DaemonStartOpts {
            session,
            connection_mode: effective_mode,
            explicit_pace,
            seed: cli.seed,
            chrome_path: cli.chrome_path,
            connect_timeout_ms: cli.connect_timeout,
            idle_timeout_secs,
            preset,
            project_presets_dir,
            exploring: explore,
        };
        return match run_daemon(opts).await {
            Ok(()) => 0,
            Err(err) => {
                eprintln!("{}", format_human_err(&err));
                err.exit_code()
            }
        };
    }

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
            let home = resolve_home_dir();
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
        Commands::Close {
            all: true,
            keep_tab: false,
        } => {
            let home = resolve_home_dir();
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
            let home = resolve_home_dir();
            let mut req = IpcRequest::new(DaemonCommand::Status);
            req.pace = explicit_pace;
            req.connection_mode = explicit_mode;
            req.seed = cli.seed;
            req.timeout_ms = Some(cli.timeout);
            let ipc_timeout = Duration::from_millis(cli.timeout.saturating_add(5_000));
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
        Commands::Close {
            all: false,
            keep_tab,
        } => {
            let home = resolve_home_dir();
            let mut req = IpcRequest::new(DaemonCommand::Close {
                keep_tab: *keep_tab,
            });
            req.pace = explicit_pace;
            req.connection_mode = explicit_mode;
            req.seed = cli.seed;
            req.timeout_ms = Some(cli.timeout);
            let ipc_timeout = Duration::from_millis(cli.timeout.saturating_add(5_000));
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
        preset: None,
        project_presets_dir: None,
        exploring: false,
    };

    let mut req = IpcRequest::new(command);
    req.pace = explicit_pace;
    req.connection_mode = explicit_mode;
    req.seed = cli.seed;
    req.timeout_ms = Some(cli.timeout);

    // Give the client IPC read a slight cushion above command timeout so daemon-side
    // timeouts (`wait --text`, etc.) return structured responses cleanly.
    let ipc_timeout = Duration::from_millis(cli.timeout.saturating_add(5_000));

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
        let text = format_human_ok(command, data, meta);
        if !text.is_empty() {
            println!("{text}");
        }
    }
}

fn emit_error(err: &AppError, as_json: bool, meta: Option<&ResponseMeta>) {
    if as_json {
        println!("{}", format_json_err(err, meta));
    } else {
        eprintln!("{}", format_human_err(err));
    }
}
