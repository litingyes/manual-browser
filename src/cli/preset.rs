use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::cli::args::{
    HealthStatusArg, PresetCommand, PresetExploreCommand, PresetTargetScope, ReportReasonArg,
    ReportStatusArg, resolve_preset_target_scope,
};
use crate::config::SessionId;
use crate::daemon::{DaemonCommand, IpcRequest, IpcResponse, ResponseMeta, send_without_spawn};
use crate::error::{AppError, ErrorCode};
use crate::preset::{
    CivilDate, PresetName, PresetSource, RegistryClient, SearchQuery, SecurityAuditSummary,
    ValidationReport, check_remote_update, commit_staged_install, detect_local_modifications,
    discover_presets, evaluate_journal_audit, evaluate_staleness, explore_journal_path,
    init_preset_dir_with_meta, is_symlink_or_exists, load_preset_by_name, load_preset_from_dir,
    parse_install_spec, read_explore_journal, read_optional_meta, read_source_provenance,
    search_presets, stage_remote_preset, submit_report, summarize_journal,
    synthesize_draft_from_journal_with_meta, validate_preset_toml, verify_preset_dir,
};

/// Resolves the destination presets root directory and [`PresetSource`] for `init`/`draft`/`install`.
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

fn enrich_meta_fields(dir: &Path, today: CivilDate) -> Value {
    let meta = read_optional_meta(dir);
    let prov = read_source_provenance(dir).ok().flatten();
    let version = meta
        .as_ref()
        .map(|m| m.version.clone())
        .or_else(|| prov.as_ref().and_then(|p| p.version.clone()));
    let last_verified_at = meta
        .as_ref()
        .map(|m| m.last_verified_at.clone())
        .or_else(|| prov.as_ref().and_then(|p| p.last_verified_at.clone()));
    let (stale, stale_warning) = match last_verified_at.as_deref() {
        Some(d) => evaluate_staleness(d, today),
        None => (false, None),
    };
    let rev_short = prov.as_ref().map(|p| {
        let s: String = p.rev.chars().take(8).collect();
        s
    });
    json!({
        "version": version,
        "last_verified_at": last_verified_at,
        "source_kind": prov.as_ref().map(|p| p.source_kind.as_str()),
        "rev": prov.as_ref().map(|p| p.rev.clone()),
        "rev_short": rev_short,
        "stale": stale,
        "stale_warning": stale_warning,
    })
}

fn merge_json_object(dst: &mut Value, extra: Value) {
    if let (Some(dst_obj), Value::Object(extra_map)) = (dst.as_object_mut(), extra) {
        for (k, v) in extra_map {
            dst_obj.insert(k, v);
        }
    }
}

/// Lists all discovered project and user-global presets (including invalid entries and optional metadata).
pub fn handle_preset_list(project_presets_dir: Option<&Path>, home: &Path) -> Value {
    let today = CivilDate::today_utc();
    let entries = discover_presets(project_presets_dir, home);
    let items: Vec<Value> = entries
        .into_iter()
        .map(|entry| {
            let toml_path = entry.dir.join("preset.toml");
            let guide_path = entry.dir.join("guide.md");
            let mut item = match entry.compiled {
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
            };
            merge_json_object(&mut item, enrich_meta_fields(&entry.dir, today));
            item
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
        if is_symlink_or_exists(&candidate) {
            return Ok((candidate, PresetSource::Project));
        }
    }

    let user_candidate = home.join("presets").join(valid_name.as_str());
    if is_symlink_or_exists(&user_candidate) {
        return Ok((user_candidate, PresetSource::User));
    }

    Err(AppError::new(
        ErrorCode::PresetNotFound,
        format!("preset {:?} not found", valid_name.as_str()),
    )
    .with_hint("Run `manual-browser preset list` to inspect available presets."))
}

/// Inspects a preset's compiled details, file paths, metadata, and static validation state on disk.
pub fn handle_preset_show_local(
    name: &str,
    project_presets_dir: Option<&Path>,
    home: &Path,
) -> Result<Value, AppError> {
    let today = CivilDate::today_utc();
    let valid_name = PresetName::parse(name)?;
    let (dir, source) = locate_preset_dir(&valid_name, project_presets_dir, home)?;
    let toml_path = dir.join("preset.toml");
    let guide_path = dir.join("guide.md");
    let has_guide = guide_path.is_file();

    let report = match fs::read_to_string(&toml_path) {
        Ok(raw) => validate_preset_toml(&raw, valid_name.as_str(), has_guide),
        Err(err) => ValidationReport {
            valid: false,
            errors: vec![format!("failed to read {}: {err}", toml_path.display())],
            warnings: Vec::new(),
        },
    };

    let mut data = match load_preset_from_dir(&dir, source) {
        Ok(handle) => {
            let compiled = handle.compiled();
            json!({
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
            })
        }
        Err(err) => json!({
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
        }),
    };
    merge_json_object(&mut data, enrich_meta_fields(&dir, today));
    Ok(data)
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

/// Reads the `guide.md` playbook for a named preset along with optional staleness metadata.
pub fn handle_preset_guide(
    name: &str,
    project_presets_dir: Option<&Path>,
    home: &Path,
) -> Result<Value, AppError> {
    let handle = load_preset_by_name(name, project_presets_dir, home)?;
    let content = handle.read_guide()?;
    let mut data = json!({
        "name": handle.name(),
        "source": handle.source().as_str(),
        "guide_path": handle.guide_path().display().to_string(),
        "content": content,
    });
    merge_json_object(
        &mut data,
        enrich_meta_fields(handle.dir(), CivilDate::today_utc()),
    );
    Ok(data)
}

/// Creates a starter `preset.toml`, `guide.md`, and optional `meta.toml` directory.
#[allow(clippy::too_many_arguments)]
pub fn handle_preset_init(
    name: &str,
    domain: Option<&str>,
    project: bool,
    user: bool,
    force: bool,
    with_meta: bool,
    project_presets_dir: Option<&Path>,
    cwd: &Path,
    home: &Path,
) -> Result<Value, AppError> {
    let scope = resolve_preset_target_scope(project, user)?;
    let (target_root, source) = resolve_target_presets_root(scope, project_presets_dir, cwd, home);
    let files = init_preset_dir_with_meta(name, domain, &target_root, force, with_meta)?;

    Ok(json!({
        "name": name,
        "source": source.as_str(),
        "dir": files.dir.display().to_string(),
        "toml_path": files.toml_path.display().to_string(),
        "guide_path": files.guide_path.display().to_string(),
        "meta_path": files.meta_path.map(|p| p.display().to_string()),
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
                match fs::read_to_string(&toml_path) {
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
        .with_hint(
            "Fix the reported preset.toml errors and re-run `manual-browser preset validate`.",
        ));
    }

    Ok(payload)
}

/// Runs static verification (structure, symlinks, schema, meta, headings, lint), optional
/// `--live` audit, and optional offline `--from-session` multi-state journal audit.
#[allow(clippy::too_many_arguments)]
pub async fn handle_preset_verify(
    name: Option<&str>,
    live: bool,
    from_session: Option<&str>,
    strict: bool,
    project_presets_dir: Option<&Path>,
    home: &Path,
    session: &SessionId,
    base_req: IpcRequest,
    ipc_timeout: Duration,
) -> Result<(Value, Option<ResponseMeta>), AppError> {
    if live && name.is_none() {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            "`preset verify --live` requires a preset <name>",
        ));
    }
    if from_session.is_some() && name.is_none() {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            "`preset verify --from-session` requires a preset <name>",
        ));
    }

    let today = CivilDate::today_utc();
    let reports = match name {
        Some(raw) => {
            let valid_name = PresetName::parse(raw)?;
            let (dir, _) = locate_preset_dir(&valid_name, project_presets_dir, home)?;
            vec![verify_preset_dir(&dir, valid_name.as_str(), strict, today)]
        }
        None => discover_presets(project_presets_dir, home)
            .into_iter()
            .map(|entry| verify_preset_dir(&entry.dir, &entry.name, strict, today))
            .collect(),
    };

    let invalid_names: Vec<String> = reports
        .iter()
        .filter(|r| !r.valid)
        .map(|r| r.name.clone())
        .collect();
    let invalid_count = invalid_names.len();

    let mut journal_report = Value::Null;
    if let (Some(raw_session), 0) = (from_session, invalid_count) {
        let preset_name = name.expect("checked Some");
        let journal_session = SessionId::parse(raw_session)?;
        let journal_path = explore_journal_path(home, &journal_session);
        let events = read_explore_journal(&journal_path)?;
        let handle = load_preset_by_name(preset_name, project_presets_dir, home)?;
        let report = evaluate_journal_audit(
            handle.compiled(),
            journal_session.as_str(),
            &journal_path,
            &events,
        );
        journal_report = serde_json::to_value(&report).map_err(|err| {
            AppError::new(
                ErrorCode::DaemonError,
                format!("failed to serialize journal audit report: {err}"),
            )
        })?;
    }

    let mut live_report = Value::Null;
    let mut live_meta = None;
    if live && invalid_count == 0 {
        let preset_name = name.expect("checked Some");
        let cmd = DaemonCommand::PresetVerifyLive {
            name: preset_name.to_string(),
            project_presets_dir: project_presets_dir.map(Path::to_path_buf),
        };
        let req = sanitize_read_only_preset_req(base_req, cmd);
        match send_without_spawn(home, session, &req, ipc_timeout).await? {
            Some(resp) if resp.ok => {
                live_report = resp.data.unwrap_or(Value::Null);
                live_meta = Some(resp.meta);
            }
            Some(resp) => {
                let err = resp.error.unwrap_or_else(|| {
                    AppError::new(ErrorCode::DaemonError, "live verification failed")
                });
                return Err(err);
            }
            None => {
                return Err(AppError::new(
                    ErrorCode::DaemonError,
                    format!("session {:?} is not running", session.as_str()),
                )
                .with_hint("Start a session and open the target site before running `preset verify --live`."));
            }
        }
    }

    let payload = json!({
        "valid": invalid_count == 0,
        "strict": strict,
        "checked": reports.len(),
        "invalid_count": invalid_count,
        "results": reports,
        "live": live_report,
        "journal": journal_report,
    });

    if invalid_count > 0 {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            format!(
                "{invalid_count} preset(s) failed verification: {}",
                invalid_names.join(", ")
            ),
        )
        .with_details(payload)
        .with_hint("Fix the reported errors and re-run `manual-browser preset verify`."));
    }

    Ok((payload, live_meta))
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
    with_meta: bool,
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
    let (files, summary) = synthesize_draft_from_journal_with_meta(
        name,
        &journal_path,
        &target_root,
        force,
        with_meta,
    )?;

    Ok(json!({
        "name": name,
        "source": source.as_str(),
        "from_session": target_session.as_str(),
        "journal_path": journal_path.display().to_string(),
        "dir": files.dir.display().to_string(),
        "toml_path": files.toml_path.display().to_string(),
        "guide_path": files.guide_path.display().to_string(),
        "meta_path": files.meta_path.map(|p| p.display().to_string()),
        "summary": summary,
    }))
}

fn format_security_gate_text(summary: &SecurityAuditSummary) -> String {
    let mut lines = vec![
        format!(
            "Security audit summary for {:?} ({})",
            summary.local_name, summary.source_label
        ),
        format!("  rev: {}", summary.rev),
        format!("  domains: {}", summary.domains.join(", ")),
        format!("  allow_domains: {}", summary.allow_domains.join(", ")),
        format!(
            "  rules: deny_urls={}, handoff_urls={}, action_rules={}",
            summary.deny_url_count,
            summary.handoff_url_count,
            summary.action_rules.len()
        ),
        format!("  guide.md: {} line(s)", summary.guide_lines),
    ];
    for rule in &summary.action_rules {
        lines.push(format!(
            "    - {} [{}] ({})",
            rule.id,
            rule.mode,
            rule.commands.join(",")
        ));
    }
    for hw in &summary.highlighted_warnings {
        lines.push(format!("  WARNING: {hw}"));
    }
    lines.join("\n")
}

fn confirm_gate_with_tty(
    yes: bool,
    is_tty: bool,
    prompt_text: &str,
    details: Value,
    err_code: ErrorCode,
    err_msg: &str,
    hint: &str,
) -> Result<(), AppError> {
    if yes {
        return Ok(());
    }
    if is_tty {
        let mut stderr = io::stderr();
        let _ = writeln!(stderr, "{prompt_text}");
        let _ = write!(stderr, "Proceed? [y/N]: ");
        let _ = stderr.flush();
        let mut input = String::new();
        io::stdin().read_line(&mut input).map_err(|err| {
            AppError::new(
                ErrorCode::DaemonError,
                format!("failed to read confirmation: {err}"),
            )
        })?;
        let trimmed = input.trim();
        if trimmed.eq_ignore_ascii_case("y") || trimmed.eq_ignore_ascii_case("yes") {
            return Ok(());
        }
        return Err(AppError::new(err_code, "operation cancelled by user").with_details(details));
    }
    Err(AppError::new(err_code, err_msg)
        .with_hint(hint)
        .with_details(details))
}

fn confirm_gate(
    yes: bool,
    prompt_text: &str,
    details: Value,
    err_code: ErrorCode,
    err_msg: &str,
    hint: &str,
) -> Result<(), AppError> {
    confirm_gate_with_tty(
        yes,
        io::stdin().is_terminal(),
        prompt_text,
        details,
        err_code,
        err_msg,
        hint,
    )
}

fn github_token_env() -> Option<String> {
    std::env::var("GITHUB_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

#[allow(clippy::too_many_arguments)]
async fn handle_preset_search(
    query: Option<&str>,
    domain: Option<&str>,
    tag: Option<&str>,
    status: Option<HealthStatusArg>,
    registry: Option<&str>,
    limit: u32,
    registry_timeout_ms: u64,
) -> Result<Value, AppError> {
    let client = RegistryClient::new(registry, registry_timeout_ms, github_token_env())?;
    let res = search_presets(
        &client,
        &SearchQuery {
            q: query.map(str::to_string),
            domain: domain.map(str::to_string),
            tag: tag.map(str::to_string),
            status: status.map(|s| s.as_str().to_string()),
            limit,
            offset: 0,
        },
    )
    .await?;
    Ok(json!({
        "registry_url": client.registry_base_str(),
        "rev": res.rev,
        "total": res.total,
        "items": res.items,
    }))
}

#[allow(clippy::too_many_arguments)]
async fn handle_preset_install(
    spec_raw: &str,
    as_name: Option<&str>,
    project: bool,
    user: bool,
    registry: Option<&str>,
    yes: bool,
    dry_run: bool,
    force: bool,
    registry_timeout_ms: u64,
    project_presets_dir: Option<&Path>,
    cwd: &Path,
    home: &Path,
) -> Result<Value, AppError> {
    let scope = resolve_preset_target_scope(project, user)?;
    let (target_root, source) = resolve_target_presets_root(scope, project_presets_dir, cwd, home);
    let spec = parse_install_spec(spec_raw)?;
    let client = RegistryClient::new(registry, registry_timeout_ms, github_token_env())?;

    let staged = stage_remote_preset(&client, &spec, &target_root, as_name, force).await?;
    let summary = staged.summary.clone();

    if dry_run {
        return Ok(json!({
            "installed": false,
            "dry_run": true,
            "source": source.as_str(),
            "target_dir": target_root.join(&summary.local_name).display().to_string(),
            "summary": summary,
        }));
    }

    let target_dir = target_root.join(&summary.local_name);
    if is_symlink_or_exists(&target_dir) && !force {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!(
                "preset directory already exists at {}",
                target_dir.display()
            ),
        )
        .with_hint("Use `manual-browser preset update` or pass --force to replace it."));
    }

    let details = json!({
        "installed": false,
        "confirmation_required": true,
        "target_dir": target_dir.display().to_string(),
        "summary": summary,
    });
    confirm_gate(
        yes,
        &format_security_gate_text(&summary),
        details,
        ErrorCode::RegistryError,
        "installation aborted: confirmation required in non-interactive mode",
        "Inspect the security summary with `--dry-run`, then re-run with `--yes` after approval.",
    )?;

    let prov = commit_staged_install(staged, &target_dir, force)?;
    Ok(json!({
        "installed": true,
        "name": summary.local_name,
        "source": source.as_str(),
        "target_dir": target_dir.display().to_string(),
        "provenance": prov,
        "summary": summary,
    }))
}

#[allow(clippy::too_many_arguments)]
async fn handle_preset_update(
    name: Option<&str>,
    all: bool,
    project: bool,
    user: bool,
    registry: Option<&str>,
    yes: bool,
    force: bool,
    registry_timeout_ms: u64,
    project_presets_dir: Option<&Path>,
    home: &Path,
) -> Result<Value, AppError> {
    let scope = resolve_preset_target_scope(project, user)?;
    let targets: Vec<(String, PresetSource, PathBuf)> = match (name, all) {
        (Some(raw), false) => {
            let valid = PresetName::parse(raw)?;
            let (dir, src) = match scope {
                PresetTargetScope::Project => {
                    let root = project_presets_dir.ok_or_else(|| {
                        AppError::new(
                            ErrorCode::PresetNotFound,
                            format!(
                                "no project presets directory found for {:?}",
                                valid.as_str()
                            ),
                        )
                    })?;
                    let cand = root.join(valid.as_str());
                    if !is_symlink_or_exists(&cand) {
                        return Err(AppError::new(
                            ErrorCode::PresetNotFound,
                            format!("preset {:?} not found in project root", valid.as_str()),
                        ));
                    }
                    (cand, PresetSource::Project)
                }
                PresetTargetScope::User => {
                    let cand = home.join("presets").join(valid.as_str());
                    if !is_symlink_or_exists(&cand) {
                        return Err(AppError::new(
                            ErrorCode::PresetNotFound,
                            format!("preset {:?} not found in user root", valid.as_str()),
                        ));
                    }
                    (cand, PresetSource::User)
                }
                PresetTargetScope::Auto => locate_preset_dir(&valid, project_presets_dir, home)?,
            };
            vec![(valid.as_str().to_string(), src, dir)]
        }
        (None, true) => {
            let proj_filter = match scope {
                PresetTargetScope::User => None,
                PresetTargetScope::Project | PresetTargetScope::Auto => project_presets_dir,
            };
            let entries = discover_presets(proj_filter, home);
            entries
                .into_iter()
                .filter(|e| match scope {
                    PresetTargetScope::Project => e.source == PresetSource::Project,
                    PresetTargetScope::User => e.source == PresetSource::User,
                    PresetTargetScope::Auto => true,
                })
                .map(|e| (e.name, e.source, e.dir))
                .collect()
        }
        _ => {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                "`preset update` requires either <name> or `--all`",
            ));
        }
    };

    let mut updated = Vec::new();
    let mut up_to_date = Vec::new();
    let mut skipped = Vec::new();

    for (local_name, source, dir) in targets {
        let Some(prov) = read_source_provenance(&dir)? else {
            if all {
                skipped
                    .push(json!({ "name": local_name, "reason": "local_preset_no_source_json" }));
                continue;
            }
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                format!(
                    "preset {local_name:?} was not installed from a remote source (missing .source.json)"
                ),
            ));
        };

        let diffs = detect_local_modifications(&dir, &prov);
        if !diffs.is_empty() && !force {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                format!(
                    "preset {local_name:?} has local modifications ({}); pass --force to overwrite",
                    diffs.join(", ")
                ),
            ));
        }

        let effective_registry = registry.or(prov.registry_url.as_deref());
        let client =
            RegistryClient::new(effective_registry, registry_timeout_ms, github_token_env())?;
        let remote = check_remote_update(&client, &prov).await?;
        if remote.latest_rev == prov.rev {
            up_to_date.push(json!({ "name": local_name, "rev": prov.rev }));
            continue;
        }

        let parent = dir
            .parent()
            .ok_or_else(|| AppError::new(ErrorCode::DaemonError, "preset dir has no parent"))?;
        let staged =
            stage_remote_preset(&client, &remote.spec, parent, Some(&local_name), force).await?;
        let summary = staged.summary.clone();
        let details = json!({
            "updated": false,
            "confirmation_required": true,
            "name": local_name,
            "from_rev": prov.rev,
            "to_rev": summary.rev,
            "summary": summary,
        });
        confirm_gate(
            yes,
            &format!(
                "Update {local_name} ({} -> {})\n{}",
                &prov.rev[..prov.rev.len().min(8)],
                &summary.rev[..summary.rev.len().min(8)],
                format_security_gate_text(&summary)
            ),
            details,
            ErrorCode::RegistryError,
            "update aborted: confirmation required in non-interactive mode",
            "Re-run with `--yes` after reviewing the update summary.",
        )?;

        let new_prov = commit_staged_install(staged, &dir, true)?;
        updated.push(json!({
            "name": local_name,
            "source": source.as_str(),
            "from_rev": prov.rev,
            "to_rev": new_prov.rev,
            "version": new_prov.version,
        }));
    }

    Ok(json!({
        "updated": updated,
        "up_to_date": up_to_date,
        "skipped": skipped,
    }))
}

fn handle_preset_remove(
    name: &str,
    project: bool,
    user: bool,
    yes: bool,
    project_presets_dir: Option<&Path>,
    home: &Path,
) -> Result<Value, AppError> {
    handle_preset_remove_with_tty(
        name,
        project,
        user,
        yes,
        io::stdin().is_terminal(),
        project_presets_dir,
        home,
    )
}

fn handle_preset_remove_with_tty(
    name: &str,
    project: bool,
    user: bool,
    yes: bool,
    is_tty: bool,
    project_presets_dir: Option<&Path>,
    home: &Path,
) -> Result<Value, AppError> {
    let scope = resolve_preset_target_scope(project, user)?;
    let valid = PresetName::parse(name)?;
    let (target_dir, source) = match scope {
        PresetTargetScope::Project => {
            let root = project_presets_dir.ok_or_else(|| {
                AppError::new(
                    ErrorCode::PresetNotFound,
                    format!(
                        "no project presets directory found for {:?}",
                        valid.as_str()
                    ),
                )
            })?;
            let cand = root.join(valid.as_str());
            if !is_symlink_or_exists(&cand) {
                return Err(AppError::new(
                    ErrorCode::PresetNotFound,
                    format!("preset {:?} not found in project root", valid.as_str()),
                ));
            }
            (cand, PresetSource::Project)
        }
        PresetTargetScope::User => {
            let cand = home.join("presets").join(valid.as_str());
            if !is_symlink_or_exists(&cand) {
                return Err(AppError::new(
                    ErrorCode::PresetNotFound,
                    format!("preset {:?} not found in user root", valid.as_str()),
                ));
            }
            (cand, PresetSource::User)
        }
        PresetTargetScope::Auto => locate_preset_dir(&valid, project_presets_dir, home)?,
    };

    let meta = fs::symlink_metadata(&target_dir).map_err(|err| {
        AppError::new(
            ErrorCode::PresetInvalid,
            format!("cannot stat {}: {err}", target_dir.display()),
        )
    })?;
    if meta.file_type().is_symlink() {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            format!(
                "refusing to recursively remove symlinked preset directory {}",
                target_dir.display()
            ),
        ));
    }
    if !meta.is_dir() {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            format!("preset path {} is not a directory", target_dir.display()),
        ));
    }

    let user_copy_exists = source == PresetSource::Project
        && is_symlink_or_exists(&home.join("presets").join(valid.as_str()));
    let shadow_note = user_copy_exists
        .then(|| "note: a user-global preset with the same name will remain".to_string());

    let details = json!({
        "removed": false,
        "confirmation_required": true,
        "name": valid.as_str(),
        "source": source.as_str(),
        "dir": target_dir.display().to_string(),
        "user_copy_remains": user_copy_exists,
    });
    let prompt = format!(
        "Remove preset {:?} [{}] at {} (rolling budget ledgers are preserved)",
        valid.as_str(),
        source.as_str(),
        target_dir.display()
    );
    confirm_gate_with_tty(
        yes,
        is_tty,
        &prompt,
        details,
        ErrorCode::InvalidArgs,
        "removal aborted: confirmation required in non-interactive mode",
        "Pass `--yes` to confirm preset directory removal.",
    )?;

    fs::remove_dir_all(&target_dir).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to remove {}: {err}", target_dir.display()),
        )
    })?;

    if let Some(ref note) = shadow_note {
        eprintln!("{note}");
    }

    Ok(json!({
        "removed": true,
        "name": valid.as_str(),
        "source": source.as_str(),
        "dir": target_dir.display().to_string(),
        "user_copy_remains": user_copy_exists,
        "ledger_preserved": true,
    }))
}

#[allow(clippy::too_many_arguments)]
async fn handle_preset_report(
    name: &str,
    status: ReportStatusArg,
    reason: Option<ReportReasonArg>,
    note: Option<&str>,
    registry: Option<&str>,
    token: Option<&str>,
    registry_timeout_ms: u64,
    project_presets_dir: Option<&Path>,
    home: &Path,
) -> Result<Value, AppError> {
    let valid = PresetName::parse(name)?;
    let local_prov = locate_preset_dir(&valid, project_presets_dir, home)
        .ok()
        .and_then(|(dir, _)| read_source_provenance(&dir).ok().flatten());
    let installed_rev = local_prov.as_ref().map(|p| p.rev.as_str());
    let effective_reg =
        registry.or_else(|| local_prov.as_ref().and_then(|p| p.registry_url.as_deref()));

    let client = RegistryClient::new(effective_reg, registry_timeout_ms, github_token_env())?;
    let resp = submit_report(
        &client,
        valid.as_str(),
        status.as_str(),
        reason.map(|r| r.as_str()),
        note,
        token,
        installed_rev,
    )
    .await?;
    Ok(json!({
        "ok": resp.ok,
        "name": valid.as_str(),
        "report_id": resp.report_id,
        "health": resp.health,
        "page_url": resp.page_url,
        "fix_pr_url": resp.fix_pr_url,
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
    registry_timeout_ms: u64,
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
        PresetCommand::Init(args) => Ok(PresetDispatchOutcome::Local {
            data: handle_preset_init(
                &args.name,
                args.domain.as_deref(),
                args.project,
                args.user,
                args.force,
                args.with_meta,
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
        PresetCommand::Verify(args) => {
            let (data, meta) = handle_preset_verify(
                args.name.as_deref(),
                args.live,
                args.from_session.as_deref(),
                args.strict,
                project_presets_dir,
                home,
                session,
                base_req,
                ipc_timeout,
            )
            .await?;
            Ok(PresetDispatchOutcome::Local { data, meta })
        }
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
            PresetExploreCommand::Capture { note } => {
                let req = sanitize_read_only_preset_req(
                    base_req,
                    DaemonCommand::ExploreCapture { note: note.clone() },
                );
                send_explore_live(home, session, &req, ipc_timeout).await
            }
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
        PresetCommand::Draft(args) => Ok(PresetDispatchOutcome::Local {
            data: handle_preset_draft(
                &args.name,
                args.from_session.as_deref(),
                session,
                args.project,
                args.user,
                args.force,
                args.with_meta,
                project_presets_dir,
                cwd,
                home,
            )?,
            meta: None,
        }),
        PresetCommand::Search(args) => Ok(PresetDispatchOutcome::Local {
            data: handle_preset_search(
                args.query.as_deref(),
                args.domain.as_deref(),
                args.tag.as_deref(),
                args.status,
                args.registry.as_deref(),
                args.limit,
                registry_timeout_ms,
            )
            .await?,
            meta: None,
        }),
        PresetCommand::Install(args) => Ok(PresetDispatchOutcome::Local {
            data: handle_preset_install(
                &args.spec,
                args.as_name.as_deref(),
                args.project,
                args.user,
                args.registry.as_deref(),
                args.yes,
                args.dry_run,
                args.force,
                registry_timeout_ms,
                project_presets_dir,
                cwd,
                home,
            )
            .await?,
            meta: None,
        }),
        PresetCommand::Update(args) => Ok(PresetDispatchOutcome::Local {
            data: handle_preset_update(
                args.name.as_deref(),
                args.all,
                args.project,
                args.user,
                args.registry.as_deref(),
                args.yes,
                args.force,
                registry_timeout_ms,
                project_presets_dir,
                home,
            )
            .await?,
            meta: None,
        }),
        PresetCommand::Remove(args) => Ok(PresetDispatchOutcome::Local {
            data: handle_preset_remove(
                &args.name,
                args.project,
                args.user,
                args.yes,
                project_presets_dir,
                home,
            )?,
            meta: None,
        }),
        PresetCommand::Report(args) => Ok(PresetDispatchOutcome::Local {
            data: handle_preset_report(
                &args.name,
                args.status,
                args.reason,
                args.note.as_deref(),
                args.registry.as_deref(),
                args.token.as_deref(),
                registry_timeout_ms,
                project_presets_dir,
                home,
            )
            .await?,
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
            let dir = std::env::temp_dir()
                .join(format!("mb-cli-preset-{label}-{}", Uuid::new_v4().simple()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn test_preset_cli_init_list_validate_guide_and_draft_roundtrip() {
        let temp = TempDir::new("roundtrip");
        let home = temp.path().join("home");
        let project_root = temp.path().join("repo");
        let project_presets = project_root.join(".manual-browser").join("presets");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&project_presets).unwrap();

        let init_data = handle_preset_init(
            "demo-site",
            Some("demo.example.com"),
            true,
            false,
            false,
            true,
            Some(&project_presets),
            &project_root,
            &home,
        )
        .expect("preset init should succeed");
        assert_eq!(init_data["name"], "demo-site");
        assert_eq!(init_data["source"], "project");
        assert!(project_presets.join("demo-site/preset.toml").is_file());
        assert!(project_presets.join("demo-site/guide.md").is_file());
        assert!(project_presets.join("demo-site/meta.toml").is_file());

        let list_data = handle_preset_list(Some(&project_presets), &home);
        let presets = list_data["presets"].as_array().unwrap();
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0]["name"], "demo-site");
        assert_eq!(presets[0]["valid"], true);
        assert_eq!(presets[0]["version"], "0.1.0");

        let val_ok =
            handle_preset_validate(Some("demo-site"), Some(&project_presets), &home).unwrap();
        assert_eq!(val_ok["valid"], true);

        let guide_data = handle_preset_guide("demo-site", Some(&project_presets), &home).unwrap();
        assert!(
            guide_data["content"]
                .as_str()
                .unwrap()
                .contains("demo-site")
        );
        assert_eq!(guide_data["stale"], false);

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
            true,
            Some(&project_presets),
            &project_root,
            &home,
        )
        .unwrap();
        assert_eq!(draft_data["name"], "drafted-site");
        assert_eq!(draft_data["source"], "user");
        assert!(home.join("presets/drafted-site/meta.toml").is_file());

        let broken_dir = project_presets.join("broken-site");
        fs::create_dir_all(&broken_dir).unwrap();
        fs::write(broken_dir.join("preset.toml"), "not valid = [toml").unwrap();
        let err = handle_preset_validate(None, Some(&project_presets), &home).unwrap_err();
        assert_eq!(err.code, ErrorCode::PresetInvalid);
        assert_eq!(err.exit_code(), 2);
    }

    #[tokio::test]
    async fn test_preset_cli_scope_resolution_and_offline_live_errors() {
        let temp = TempDir::new("offline");
        let home = temp.path().join("home");
        let cwd = temp.path().join("work");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&cwd).unwrap();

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

        let conflict =
            handle_preset_init("demo", None, true, true, false, false, None, &cwd, &home)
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
            5_000,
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
            5_000,
        )
        .await
        {
            Ok(_) => panic!("expected offline explore start to fail"),
            Err(err) => err,
        };
        assert_eq!(explore_err.code, ErrorCode::DaemonError);
        assert!(
            explore_err
                .hint
                .as_deref()
                .unwrap_or("")
                .contains("manual-browser --explore open <url>")
        );
    }

    #[test]
    fn test_read_only_preset_requests_sanitize_capture_and_verify_live() {
        use crate::config::{ConnectionMode, PacePreset};

        for cmd in [
            DaemonCommand::PresetStatus,
            DaemonCommand::ExploreStatus,
            DaemonCommand::ExploreCapture {
                note: Some("modal".to_string()),
            },
            DaemonCommand::PresetVerifyLive {
                name: "demo".to_string(),
                project_presets_dir: Some(PathBuf::from("/tmp/repo/.manual-browser/presets")),
            },
        ] {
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
            if let DaemonCommand::PresetVerifyLive {
                project_presets_dir,
                ..
            } = sanitized.command
            {
                assert_eq!(
                    project_presets_dir,
                    Some(PathBuf::from("/tmp/repo/.manual-browser/presets"))
                );
            }
        }
    }

    #[test]
    fn test_list_show_guide_surface_meta_and_90_day_stale_warning() {
        let temp = TempDir::new("stale-meta");
        let home = temp.path().join("home");
        let presets = home.join("presets");
        fs::create_dir_all(&presets).unwrap();

        let files =
            init_preset_dir_with_meta("old-site", Some("old.example.com"), &presets, false, true)
                .unwrap();
        let meta_path = files.meta_path.unwrap();
        let old_date =
            CivilDate::from_days_since_epoch(CivilDate::today_utc().days_since_epoch() - 120);
        let old_meta = format!(
            "meta_version = 1\nversion = \"1.2.0\"\nmaintainers = [\"octocat\"]\nlicense = \"MIT\"\nlast_verified_at = \"{old_date}\"\n"
        );
        fs::write(&meta_path, old_meta).unwrap();

        let list_data = handle_preset_list(None, &home);
        let item = &list_data["presets"][0];
        assert_eq!(item["version"], "1.2.0");
        assert_eq!(item["stale"], true);
        assert!(
            item["stale_warning"]
                .as_str()
                .unwrap()
                .contains("120 days ago")
        );

        let show_data = handle_preset_show_local("old-site", None, &home).unwrap();
        assert_eq!(show_data["stale"], true);
        let guide_data = handle_preset_guide("old-site", None, &home).unwrap();
        assert_eq!(guide_data["stale"], true);
    }

    #[test]
    fn test_confirm_gate_rejects_non_tty_without_yes_and_remove_symlink_guard() {
        let temp = TempDir::new("rm-guard");
        let home = temp.path().join("home");
        let proj = temp.path().join("repo/.manual-browser/presets");
        fs::create_dir_all(home.join("presets")).unwrap();
        fs::create_dir_all(&proj).unwrap();

        init_preset_dir_with_meta(
            "dup",
            Some("dup.example.com"),
            &home.join("presets"),
            false,
            false,
        )
        .unwrap();
        init_preset_dir_with_meta("dup", Some("dup.example.com"), &proj, false, false).unwrap();

        let err =
            handle_preset_remove_with_tty("dup", false, false, false, false, Some(&proj), &home)
                .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidArgs);
        assert_eq!(err.details.unwrap()["confirmation_required"], true);

        let ok =
            handle_preset_remove_with_tty("dup", false, false, true, false, Some(&proj), &home)
                .unwrap();
        assert_eq!(ok["removed"], true);
        assert_eq!(ok["source"], "project");
        assert_eq!(ok["user_copy_remains"], true);
        assert_eq!(ok["ledger_preserved"], true);
        assert!(!proj.join("dup").exists());
        assert!(home.join("presets/dup").is_dir());

        #[cfg(unix)]
        {
            let link_target = temp.path().join("outside");
            fs::create_dir_all(&link_target).unwrap();
            let link_path = home.join("presets/sym");
            std::os::unix::fs::symlink(&link_target, &link_path).unwrap();
            let sym_err =
                handle_preset_remove("sym", false, true, true, Some(&proj), &home).unwrap_err();
            assert_eq!(sym_err.code, ErrorCode::PresetInvalid);
            assert!(link_target.exists(), "must never delete symlink target");
        }
    }
}
