use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::cli::args::{
    PresetCommand, PresetExploreCommand, PresetTargetScope, resolve_preset_target_scope,
};
use crate::config::SessionId;
use crate::daemon::{DaemonCommand, IpcRequest, IpcResponse, ResponseMeta, send_without_spawn};
use crate::error::{AppError, ErrorCode};
use crate::preset::{
    PresetName, PresetSource, ValidationReport, discover_presets, explore_journal_path,
    init_preset_dir, load_preset_by_name, load_preset_from_dir, read_explore_journal,
    summarize_journal, synthesize_draft_from_journal, validate_preset_toml,
};

/// Resolves the destination presets root directory and [`PresetSource`] for `init`/`draft`.
pub fn resolve_target_presets_root(
    scope: PresetTargetScope,
    project_presets_dir: Option<&Path>,
    cwd: &Path,
    home: &Path,
) -> (PathBuf, PresetSource) {
    match scope {
        PresetTargetScope::Project => {
            let root = project_presets_dir
                .map(Path::to_path_buf)
                .unwrap_or_else(|| cwd.join(".manual-browser").join("presets"));
            (root, PresetSource::Project)
        }
        PresetTargetScope::User => (home.join("presets"), PresetSource::User),
        PresetTargetScope::Auto => {
            if let Some(project_dir) = project_presets_dir {
                (project_dir.to_path_buf(), PresetSource::Project)
            } else {
                (home.join("presets"), PresetSource::User)
            }
        }
    }
}

/// Lists all discovered project and user-global presets (including invalid entries).
pub fn handle_preset_list(project_presets_dir: Option<&Path>, home: &Path) -> Value {
    let entries = discover_presets(project_presets_dir, home);
    let items: Vec<Value> = entries
        .into_iter()
        .map(|entry| {
            let toml_path = entry.dir.join("preset.toml");
            let guide_path = entry.dir.join("guide.md");
            match entry.compiled {
                Some(compiled) => json!({
                    "name": entry.name,
                    "source": entry.source.as_str(),
                    "dir": entry.dir.display().to_string(),
                    "toml_path": toml_path.display().to_string(),
                    "guide_path": guide_path.display().to_string(),
                    "has_guide": entry.has_guide,
                    "valid": true,
                    "description": compiled.description,
                    "domains": compiled.domains,
                    "default_pace": compiled.default_pace,
                    "action_rule_count": compiled.action_rules.len(),
                    "error": Value::Null,
                }),
                None => json!({
                    "name": entry.name,
                    "source": entry.source.as_str(),
                    "dir": entry.dir.display().to_string(),
                    "toml_path": toml_path.display().to_string(),
                    "guide_path": guide_path.display().to_string(),
                    "has_guide": entry.has_guide,
                    "valid": false,
                    "error": entry.error.unwrap_or_else(|| "invalid preset".to_string()),
                }),
            }
        })
        .collect();

    json!({
        "project_presets_dir": project_presets_dir.map(|p| p.display().to_string()),
        "user_presets_dir": home.join("presets").display().to_string(),
        "presets": items,
    })
}

fn locate_preset_dir(
    valid_name: &PresetName,
    project_presets_dir: Option<&Path>,
    home: &Path,
) -> Result<(PathBuf, PresetSource), AppError> {
    if let Some(project_dir) = project_presets_dir {
        let candidate = project_dir.join(valid_name.as_str());
        if candidate.exists() {
            return Ok((candidate, PresetSource::Project));
        }
    }

    let user_candidate = home.join("presets").join(valid_name.as_str());
    if user_candidate.exists() {
        return Ok((user_candidate, PresetSource::User));
    }

    Err(AppError::new(
        ErrorCode::PresetNotFound,
        format!("preset {:?} not found", valid_name.as_str()),
    )
    .with_hint("Run `manual-browser preset list` to inspect available presets."))
}

/// Inspects a preset's compiled details, file paths, and static validation state on disk.
pub fn handle_preset_show_local(
    name: &str,
    project_presets_dir: Option<&Path>,
    home: &Path,
) -> Result<Value, AppError> {
    let valid_name = PresetName::parse(name)?;
    let (dir, source) = locate_preset_dir(&valid_name, project_presets_dir, home)?;
    let toml_path = dir.join("preset.toml");
    let guide_path = dir.join("guide.md");
    let has_guide = guide_path.is_file();

    let report = match std::fs::read_to_string(&toml_path) {
        Ok(raw) => validate_preset_toml(&raw, valid_name.as_str(), has_guide),
        Err(err) => ValidationReport {
            valid: false,
            errors: vec![format!(
                "failed to read {}: {err}",
                toml_path.display()
            )],
            warnings: Vec::new(),
        },
    };

    match load_preset_from_dir(&dir, source) {
        Ok(handle) => {
            let compiled = handle.compiled();
            Ok(json!({
                "name": handle.name(),
                "source": handle.source().as_str(),
                "dir": handle.dir().display().to_string(),
                "toml_path": handle.toml_path().display().to_string(),
                "guide_path": handle.guide_path().display().to_string(),
                "has_guide": handle.has_guide(),
                "valid": true,
                "validation": report,
                "description": compiled.description,
                "domains": compiled.domains,
                "allow_domains": compiled.allow_domains,
                "deny_urls": compiled.deny_urls,
                "handoff_urls": compiled.handoff_urls,
                "handoff_text_patterns": compiled.handoff_text_patterns,
                "handoff_text_regex": compiled.spec.access.handoff_text_regex,
                "default_pace": compiled.default_pace,
                "budget": compiled.budget,
                "action_rules": compiled.spec.action_rules,
                "error": Value::Null,
                "live": Value::Null,
            }))
        }
        Err(err) => Ok(json!({
            "name": valid_name.as_str(),
            "source": source.as_str(),
            "dir": dir.display().to_string(),
            "toml_path": toml_path.display().to_string(),
            "guide_path": guide_path.display().to_string(),
            "has_guide": has_guide,
            "valid": false,
            "validation": report,
            "error": err.message,
            "live": Value::Null,
        })),
    }
}

fn sanitize_read_only_preset_req(mut req: IpcRequest, command: DaemonCommand) -> IpcRequest {
    req.command = command;
    req.preset = None;
    req.project_presets_dir = None;
    req.explore = false;
    req.pace = None;
    req
}

/// Inspects a preset locally and merges live session status if a matching daemon is running.
pub async fn handle_preset_show(
    name: &str,
    project_presets_dir: Option<&Path>,
    home: &Path,
    session: &SessionId,
    status_req: IpcRequest,
    ipc_timeout: Duration,
) -> Result<(Value, Option<ResponseMeta>), AppError> {
    let mut data = handle_preset_show_local(name, project_presets_dir, home)?;
    let status_req = sanitize_read_only_preset_req(status_req, DaemonCommand::PresetStatus);

    let mut live_meta = None;
    if let Ok(Some(resp)) = send_without_spawn(home, session, &status_req, ipc_timeout).await {
        if resp.ok {
            if let Some(live_data) = resp.data {
                let bound = live_data
                    .get("bound")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let live_name = live_data.get("name").and_then(Value::as_str);
                if bound && live_name == data.get("name").and_then(Value::as_str) {
                    if let Some(obj) = data.as_object_mut() {
                        obj.insert("live".to_string(), live_data);
                    }
                    live_meta = Some(resp.meta);
                }
            }
        }
    }

    Ok((data, live_meta))
}

/// Reads the `guide.md` playbook for a named preset.
pub fn handle_preset_guide(
    name: &str,
    project_presets_dir: Option<&Path>,
    home: &Path,
) -> Result<Value, AppError> {
    let handle = load_preset_by_name(name, project_presets_dir, home)?;
    let content = handle.read_guide()?;
    Ok(json!({
        "name": handle.name(),
        "source": handle.source().as_str(),
        "guide_path": handle.guide_path().display().to_string(),
        "content": content,
    }))
}

/// Creates a starter `preset.toml` and `guide.md` directory.
#[allow(clippy::too_many_arguments)]
pub fn handle_preset_init(
    name: &str,
    domain: Option<&str>,
    project: bool,
    user: bool,
    force: bool,
    project_presets_dir: Option<&Path>,
    cwd: &Path,
    home: &Path,
) -> Result<Value, AppError> {
    let scope = resolve_preset_target_scope(project, user)?;
    let (target_root, source) = resolve_target_presets_root(scope, project_presets_dir, cwd, home);
    let files = init_preset_dir(name, domain, &target_root, force)?;

    Ok(json!({
        "name": name,
        "source": source.as_str(),
        "dir": files.dir.display().to_string(),
        "toml_path": files.toml_path.display().to_string(),
        "guide_path": files.guide_path.display().to_string(),
    }))
}

fn build_validation_entry(name: &str, source: PresetSource, dir: &Path) -> Value {
    let toml_path = dir.join("preset.toml");
    let guide_path = dir.join("guide.md");
    let has_guide = guide_path.is_file();

    let report = match PresetName::parse(name) {
        Err(err) => ValidationReport {
            valid: false,
            errors: vec![err.message],
            warnings: Vec::new(),
        },
        Ok(valid_name) => {
            if !dir.is_dir() {
                ValidationReport {
                    valid: false,
                    errors: vec![format!("preset path {} is not a directory", dir.display())],
                    warnings: Vec::new(),
                }
            } else {
                match std::fs::read_to_string(&toml_path) {
                    Ok(raw) => validate_preset_toml(&raw, valid_name.as_str(), has_guide),
                    Err(err) => ValidationReport {
                        valid: false,
                        errors: vec![format!("failed to read {}: {err}", toml_path.display())],
                        warnings: Vec::new(),
                    },
                }
            }
        }
    };

    json!({
        "name": name,
        "source": source.as_str(),
        "dir": dir.display().to_string(),
        "toml_path": toml_path.display().to_string(),
        "has_guide": has_guide,
        "valid": report.valid,
        "errors": report.errors,
        "warnings": report.warnings,
    })
}

/// Validates one named preset or all discovered presets, failing with `PresetInvalid` (exit 2) on error.
pub fn handle_preset_validate(
    name: Option<&str>,
    project_presets_dir: Option<&Path>,
    home: &Path,
) -> Result<Value, AppError> {
    let results: Vec<Value> = match name {
        Some(raw) => {
            let valid_name = PresetName::parse(raw)?;
            let (dir, source) = locate_preset_dir(&valid_name, project_presets_dir, home)?;
            vec![build_validation_entry(valid_name.as_str(), source, &dir)]
        }
        None => discover_presets(project_presets_dir, home)
            .into_iter()
            .map(|entry| build_validation_entry(&entry.name, entry.source, &entry.dir))
            .collect(),
    };

    let invalid_names: Vec<String> = results
        .iter()
        .filter(|item| item.get("valid").and_then(Value::as_bool) != Some(true))
        .filter_map(|item| item.get("name").and_then(Value::as_str).map(String::from))
        .collect();
    let invalid_count = invalid_names.len();

    let payload = json!({
        "valid": invalid_count == 0,
        "checked": results.len(),
        "invalid_count": invalid_count,
        "results": results,
    });

    if invalid_count > 0 {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            format!(
                "{invalid_count} preset(s) failed validation: {}",
                invalid_names.join(", ")
            ),
        )
        .with_details(payload)
        .with_hint("Fix the reported preset.toml errors and re-run `manual-browser preset validate`."));
    }

    Ok(payload)
}

/// Reads and summarizes a session's local exploration journal (`$MANUAL_BROWSER_HOME/explore/<session>.jsonl`).
pub fn handle_explore_summary(
    from_session: Option<&str>,
    default_session: &SessionId,
    home: &Path,
) -> Result<Value, AppError> {
    let target_session = match from_session {
        Some(raw) => SessionId::parse(raw)?,
        None => default_session.clone(),
    };
    let journal_path = explore_journal_path(home, &target_session);
    let events = read_explore_journal(&journal_path)?;
    let summary = summarize_journal(&events);

    Ok(json!({
        "session": target_session.as_str(),
        "journal_path": journal_path.display().to_string(),
        "summary": summary,
    }))
}

/// Synthesizes a starter preset from a recorded exploration journal.
#[allow(clippy::too_many_arguments)]
pub fn handle_preset_draft(
    name: &str,
    from_session: Option<&str>,
    default_session: &SessionId,
    project: bool,
    user: bool,
    force: bool,
    project_presets_dir: Option<&Path>,
    cwd: &Path,
    home: &Path,
) -> Result<Value, AppError> {
    let scope = resolve_preset_target_scope(project, user)?;
    let target_session = match from_session {
        Some(raw) => SessionId::parse(raw)?,
        None => default_session.clone(),
    };
    let journal_path = explore_journal_path(home, &target_session);
    let (target_root, source) = resolve_target_presets_root(scope, project_presets_dir, cwd, home);
    let (files, summary) =
        synthesize_draft_from_journal(name, &journal_path, &target_root, force)?;

    Ok(json!({
        "name": name,
        "source": source.as_str(),
        "from_session": target_session.as_str(),
        "journal_path": journal_path.display().to_string(),
        "dir": files.dir.display().to_string(),
        "toml_path": files.toml_path.display().to_string(),
        "guide_path": files.guide_path.display().to_string(),
        "summary": summary,
    }))
}

/// Result of executing a `Commands::Preset` CLI command.
pub enum PresetDispatchOutcome {
    Local {
        data: Value,
        meta: Option<ResponseMeta>,
    },
    Ipc(IpcResponse),
}

/// Dispatches all `manual-browser preset ...` subcommands without auto-spawning Chrome.
#[allow(clippy::too_many_arguments)]
pub async fn dispatch_preset_command(
    action: &PresetCommand,
    project_presets_dir: Option<&Path>,
    cwd: &Path,
    home: &Path,
    session: &SessionId,
    base_req: IpcRequest,
    ipc_timeout: Duration,
) -> Result<PresetDispatchOutcome, AppError> {
    match action {
        PresetCommand::List => Ok(PresetDispatchOutcome::Local {
            data: handle_preset_list(project_presets_dir, home),
            meta: None,
        }),
        PresetCommand::Show { name } => {
            let (data, meta) = handle_preset_show(
                name,
                project_presets_dir,
                home,
                session,
                base_req,
                ipc_timeout,
            )
            .await?;
            Ok(PresetDispatchOutcome::Local { data, meta })
        }
        PresetCommand::Guide { name } => Ok(PresetDispatchOutcome::Local {
            data: handle_preset_guide(name, project_presets_dir, home)?,
            meta: None,
        }),
        PresetCommand::Init {
            name,
            domain,
            project,
            user,
            force,
        } => Ok(PresetDispatchOutcome::Local {
            data: handle_preset_init(
                name,
                domain.as_deref(),
                *project,
                *user,
                *force,
                project_presets_dir,
                cwd,
                home,
            )?,
            meta: None,
        }),
        PresetCommand::Validate { name } => Ok(PresetDispatchOutcome::Local {
            data: handle_preset_validate(name.as_deref(), project_presets_dir, home)?,
            meta: None,
        }),
        PresetCommand::Resume => {
            let mut req = base_req;
            req.command = DaemonCommand::PresetResume;
            match send_without_spawn(home, session, &req, ipc_timeout).await? {
                Some(resp) => Ok(PresetDispatchOutcome::Ipc(resp)),
                None => Err(AppError::new(
                    ErrorCode::DaemonError,
                    format!("session {:?} is not running", session.as_str()),
                )
                .with_hint("Start a session first (e.g. `manual-browser open <url>`).")),
            }
        }
        PresetCommand::Explore { action } => match action {
            PresetExploreCommand::Summary { from_session } => Ok(PresetDispatchOutcome::Local {
                data: handle_explore_summary(from_session.as_deref(), session, home)?,
                meta: None,
            }),
            PresetExploreCommand::Start { fresh } => {
                let mut req = base_req;
                req.command = DaemonCommand::ExploreStart { fresh: *fresh };
                send_explore_live(home, session, &req, ipc_timeout).await
            }
            PresetExploreCommand::Stop => {
                let mut req = base_req;
                req.command = DaemonCommand::ExploreStop;
                req.explore = false;
                send_explore_live(home, session, &req, ipc_timeout).await
            }
            PresetExploreCommand::Status => {
                let req = sanitize_read_only_preset_req(base_req, DaemonCommand::ExploreStatus);
                send_explore_live(home, session, &req, ipc_timeout).await
            }
        },
        PresetCommand::Draft {
            name,
            from_session,
            project,
            user,
            force,
        } => Ok(PresetDispatchOutcome::Local {
            data: handle_preset_draft(
                name,
                from_session.as_deref(),
                session,
                *project,
                *user,
                *force,
                project_presets_dir,
                cwd,
                home,
            )?,
            meta: None,
        }),
    }
}

async fn send_explore_live(
    home: &Path,
    session: &SessionId,
    req: &IpcRequest,
    ipc_timeout: Duration,
) -> Result<PresetDispatchOutcome, AppError> {
    match send_without_spawn(home, session, req, ipc_timeout).await? {
        Some(resp) => Ok(PresetDispatchOutcome::Ipc(resp)),
        None => Err(AppError::new(
            ErrorCode::DaemonError,
            format!("session {:?} is not running", session.as_str()),
        )
        .with_hint("Start exploring with `manual-browser --explore open <url>`.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SessionId;
    use crate::error::ErrorCode;
    use crate::preset::{ExploreEvent, ExploreRecorder};
    use uuid::Uuid;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "mb-cli-preset-{label}-{}",
                Uuid::new_v4().simple()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn test_preset_cli_init_list_validate_guide_and_draft_roundtrip() {
        let temp = TempDir::new("roundtrip");
        let home = temp.path().join("home");
        let project_root = temp.path().join("repo");
        let project_presets = project_root.join(".manual-browser").join("presets");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&project_presets).unwrap();

        // 1. `preset init` into project presets dir
        let init_data = handle_preset_init(
            "demo-site",
            Some("demo.example.com"),
            true,
            false,
            false,
            Some(&project_presets),
            &project_root,
            &home,
        )
        .expect("preset init should succeed");
        assert_eq!(init_data["name"], "demo-site");
        assert_eq!(init_data["source"], "project");
        assert!(project_presets.join("demo-site/preset.toml").is_file());
        assert!(project_presets.join("demo-site/guide.md").is_file());

        // 2. `preset list` includes demo-site as valid
        let list_data = handle_preset_list(Some(&project_presets), &home);
        let presets = list_data["presets"].as_array().unwrap();
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0]["name"], "demo-site");
        assert_eq!(presets[0]["valid"], true);

        // 3. `preset validate` passes on valid preset
        let val_ok =
            handle_preset_validate(Some("demo-site"), Some(&project_presets), &home).unwrap();
        assert_eq!(val_ok["valid"], true);

        // 4. `preset guide` reads guide.md
        let guide_data =
            handle_preset_guide("demo-site", Some(&project_presets), &home).unwrap();
        assert!(guide_data["content"].as_str().unwrap().contains("demo-site"));

        // 5. Explore journal + `preset explore summary` + `preset draft`
        let s1 = SessionId::parse("s1").unwrap();
        let mut rec = ExploreRecorder::new(&home, &s1, true).unwrap();
        rec.record(ExploreEvent::Nav {
            ts_ms: 1000,
            seq: None,
            command: "open".to_string(),
            host: "app.example.com".to_string(),
            path_pattern: "/projects/*".to_string(),
            title: Some("Projects".to_string()),
            interval_ms: None,
            delta_added: Vec::new(),
            delta_removed: Vec::new(),
        })
        .unwrap();
        rec.record(ExploreEvent::Interaction {
            ts_ms: 2500,
            seq: None,
            command: "click".to_string(),
            host: "app.example.com".to_string(),
            path_pattern: "/projects/*".to_string(),
            after_host: None,
            after_path_pattern: None,
            role: Some("button".to_string()),
            name: Some("Create".to_string()),
            input_type: None,
            key: None,
            interval_ms: Some(1500),
            delta_added: Vec::new(),
            delta_removed: Vec::new(),
        })
        .unwrap();
        drop(rec);

        let summary_data = handle_explore_summary(Some("s1"), &s1, &home).unwrap();
        assert_eq!(summary_data["summary"]["event_count"], 2);

        let draft_data = handle_preset_draft(
            "drafted-site",
            Some("s1"),
            &s1,
            false,
            true,
            false,
            Some(&project_presets),
            &project_root,
            &home,
        )
        .unwrap();
        assert_eq!(draft_data["name"], "drafted-site");
        assert_eq!(draft_data["source"], "user");
        assert!(home.join("presets/drafted-site/preset.toml").is_file());

        // 6. Corrupt a preset and verify `preset validate` returns `PresetInvalid` (exit code 2)
        let broken_dir = project_presets.join("broken-site");
        std::fs::create_dir_all(&broken_dir).unwrap();
        std::fs::write(broken_dir.join("preset.toml"), "not valid = [toml").unwrap();

        let list_with_broken = handle_preset_list(Some(&project_presets), &home);
        let broken_entry = list_with_broken["presets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "broken-site")
            .unwrap();
        assert_eq!(broken_entry["valid"], false);
        assert!(broken_entry["error"].as_str().is_some());

        let err = handle_preset_validate(None, Some(&project_presets), &home).unwrap_err();
        assert_eq!(err.code, ErrorCode::PresetInvalid);
        assert_eq!(err.exit_code(), 2);
    }

    #[tokio::test]
    async fn test_preset_cli_scope_resolution_and_offline_live_errors() {
        let temp = TempDir::new("offline");
        let home = temp.path().join("home");
        let cwd = temp.path().join("work");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();

        // Auto without project root -> user root; Project without existing root -> cwd/.manual-browser/presets
        assert_eq!(
            resolve_target_presets_root(PresetTargetScope::Auto, None, &cwd, &home),
            (home.join("presets"), PresetSource::User)
        );
        assert_eq!(
            resolve_target_presets_root(PresetTargetScope::Project, None, &cwd, &home),
            (
                cwd.join(".manual-browser").join("presets"),
                PresetSource::Project
            )
        );

        let conflict = handle_preset_init(
            "demo",
            None,
            true,
            true,
            false,
            None,
            &cwd,
            &home,
        )
        .unwrap_err();
        assert_eq!(conflict.code, ErrorCode::InvalidArgs);
        assert_eq!(conflict.exit_code(), 2);

        let session = SessionId::parse("offline-s1").unwrap();
        let timeout = Duration::from_millis(500);

        let resume_err = match dispatch_preset_command(
            &PresetCommand::Resume,
            None,
            &cwd,
            &home,
            &session,
            IpcRequest::new(DaemonCommand::PresetResume),
            timeout,
        )
        .await
        {
            Ok(_) => panic!("expected offline resume to fail"),
            Err(err) => err,
        };
        assert_eq!(resume_err.code, ErrorCode::DaemonError);

        let explore_err = match dispatch_preset_command(
            &PresetCommand::Explore {
                action: PresetExploreCommand::Start { fresh: false },
            },
            None,
            &cwd,
            &home,
            &session,
            IpcRequest::new(DaemonCommand::ExploreStart { fresh: false }),
            timeout,
        )
        .await
        {
            Ok(_) => panic!("expected offline explore start to fail"),
            Err(err) => err,
        };
        assert_eq!(explore_err.code, ErrorCode::DaemonError);
        assert!(explore_err
            .hint
            .as_deref()
            .unwrap_or("")
            .contains("manual-browser --explore open <url>"));
    }

    #[test]
    fn test_read_only_preset_requests_clear_pace_preset_and_explore() {
        use crate::config::{ConnectionMode, PacePreset};

        for cmd in [DaemonCommand::PresetStatus, DaemonCommand::ExploreStatus] {
            let mut dirty = IpcRequest::new(DaemonCommand::PresetResume);
            dirty.pace = Some(PacePreset::Brisk);
            dirty.preset = Some("demo".to_string());
            dirty.project_presets_dir = Some(PathBuf::from("/tmp/repo/.manual-browser/presets"));
            dirty.explore = true;
            dirty.connection_mode = Some(ConnectionMode::Isolated);
            dirty.seed = Some(77);
            dirty.timeout_ms = Some(1234);

            let sanitized = sanitize_read_only_preset_req(dirty, cmd);
            assert_eq!(sanitized.pace, None);
            assert_eq!(sanitized.preset, None);
            assert_eq!(sanitized.project_presets_dir, None);
            assert!(!sanitized.explore);
            assert_eq!(sanitized.connection_mode, Some(ConnectionMode::Isolated));
            assert_eq!(sanitized.seed, Some(77));
            assert_eq!(sanitized.timeout_ms, Some(1234));
        }
    }
}
