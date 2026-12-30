use serde_json::{Value, json};

use crate::cli::args::{Commands, PresetCommand, PresetExploreCommand, SkillsCommand, TabCommand};
use crate::daemon::ResponseMeta;
use crate::error::AppError;
use crate::preset::PresetWarning;

/// Formats a successful JSON envelope (`{ ok: true, data, meta }`).
pub fn format_json_ok(data: &Value, meta: &ResponseMeta) -> String {
    let envelope = json!({
        "ok": true,
        "data": data,
        "meta": meta,
    });
    serde_json::to_string(&envelope).unwrap_or_else(|_| "{\"ok\":true}".to_string())
}

/// Formats an error JSON envelope (`{ ok: false, error, meta? }`).
pub fn format_json_err(err: &AppError, meta: Option<&ResponseMeta>) -> String {
    let envelope = match meta {
        Some(m) => json!({
            "ok": false,
            "error": err,
            "meta": m,
        }),
        None => json!({
            "ok": false,
            "error": err,
        }),
    };
    serde_json::to_string(&envelope)
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":{\"code\":\"daemon_error\",\"message\":\"serialization failed\"}}".to_string())
}

/// Formats an error with optional recovery hint for human-readable stderr output.
pub fn format_human_err(err: &AppError) -> String {
    let mut out = format!("error[{}]: {}", err.code, err.message);
    if let Some(ref hint) = err.hint {
        out.push_str("\nhint: ");
        out.push_str(hint);
    }
    out
}

/// Formats non-fatal [`PresetWarning`] records for human-readable stderr output.
pub fn format_human_warnings(warnings: &[PresetWarning]) -> Vec<String> {
    warnings
        .iter()
        .map(|w| {
            format!(
                "warning[{}] ({} at {}): {}",
                w.code,
                w.preset,
                w.path.display(),
                w.message
            )
        })
        .collect()
}

/// Formats command result data for human-readable stdout output.
pub fn format_human_ok(command: &Commands, data: &Value, meta: &ResponseMeta) -> String {
    match command {
        Commands::Open { .. } | Commands::Back | Commands::Forward | Commands::Reload { .. } => {
            let url = data.get("url").and_then(Value::as_str).unwrap_or("");
            let title = data.get("title").and_then(Value::as_str).unwrap_or("");
            if title.is_empty() {
                url.to_string()
            } else {
                format!("{title} — {url}")
            }
        }
        Commands::Snapshot(_) => data
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Commands::Get(_) => format_get(data),
        Commands::Screenshot(_) => data
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Commands::Click { .. } => format_pointer_action("clicked", data),
        Commands::Dblclick { .. } => format_pointer_action("double-clicked", data),
        Commands::Hover { .. } => format_pointer_action("hovered", data),
        Commands::Fill(_) => format_text_action("filled", data),
        Commands::Type(_) => format_text_action("typed", data),
        Commands::Press { .. } => {
            let key = data.get("key").and_then(Value::as_str).unwrap_or("");
            format!("pressed {key}")
        }
        Commands::Scroll(_) => {
            let dir = data.get("direction").and_then(Value::as_str).unwrap_or("");
            let px = data.get("px").and_then(Value::as_f64).unwrap_or(0.0);
            format!("scrolled {dir} {px:.0}px")
        }
        Commands::Wait(_) => {
            if let Some(text) = data.get("text").and_then(Value::as_str) {
                format!("matched {text:?}")
            } else {
                let ms = data.get("waited_ms").and_then(Value::as_u64).unwrap_or(0);
                format!("waited {ms}ms")
            }
        }
        Commands::Tab { action } => match action {
            TabCommand::List => format_tab_list(data),
            TabCommand::New { .. } | TabCommand::Use { .. } => {
                let tid = data.get("target_id").and_then(Value::as_str).unwrap_or("");
                let url = data.get("url").and_then(Value::as_str).unwrap_or("");
                if url.is_empty() {
                    tid.to_string()
                } else {
                    format!("{tid}  {url}")
                }
            }
            TabCommand::Close { .. } => {
                let tid = data.get("closed").and_then(Value::as_str).unwrap_or("");
                format!("closed {tid}")
            }
        },
        Commands::Status => format_status(data),
        Commands::Close(args) => {
            if args.all {
                let count = data
                    .get("closed_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                format!("closed {count} session(s)")
            } else if data
                .get("already_stopped")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                format!("session {} is not running", meta.session)
            } else {
                format!("closed session {}", meta.session)
            }
        }
        Commands::Doctor => format_doctor(data),
        Commands::Skills { action } => match action {
            SkillsCommand::List => {
                let mut lines = Vec::new();
                if let Some(skills) = data.get("skills").and_then(Value::as_array) {
                    for s in skills {
                        let name = s.get("name").and_then(Value::as_str).unwrap_or("");
                        let ver = s.get("version").and_then(Value::as_str).unwrap_or("");
                        let desc = s.get("description").and_then(Value::as_str).unwrap_or("");
                        lines.push(format!("{name}  v{ver}  {desc}"));
                    }
                }
                lines.join("\n")
            }
            SkillsCommand::Get { .. } => data
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_end_matches('\n')
                .to_string(),
        },
        Commands::Preset { action } => format_preset(action, data),
        Commands::Daemon(_) => String::new(),
    }
}

fn format_preset(action: &PresetCommand, data: &Value) -> String {
    match action {
        PresetCommand::List => format_preset_list(data),
        PresetCommand::Show { .. } => format_preset_show(data),
        PresetCommand::Guide { .. } => data
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_end_matches('\n')
            .to_string(),
        PresetCommand::Init(_) => {
            let name = data.get("name").and_then(Value::as_str).unwrap_or("");
            let source = data.get("source").and_then(Value::as_str).unwrap_or("");
            let toml_path = data.get("toml_path").and_then(Value::as_str).unwrap_or("");
            let guide_path = data.get("guide_path").and_then(Value::as_str).unwrap_or("");
            let mut out = format!(
                "initialized preset {name} [{source}]\n  preset.toml: {toml_path}\n  guide.md: {guide_path}"
            );
            if let Some(meta_path) = data.get("meta_path").and_then(Value::as_str) {
                out.push_str(&format!("\n  meta.toml: {meta_path}"));
            }
            out.push_str(&format!(
                "\nhint: edit preset.toml and run `manual-browser preset verify {name}` (or `preset validate {name}`)"
            ));
            out
        }
        PresetCommand::Validate { .. } => format_preset_validate(data),
        PresetCommand::Verify(_) => format_preset_verify(data),
        PresetCommand::Resume => {
            let resumed = data
                .get("resumed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !resumed {
                return data
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("no preset bound to this session")
                    .to_string();
            }
            let preset = data.get("preset").and_then(Value::as_str).unwrap_or("");
            let checked = data
                .get("checked_tabs")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let cleared = data.get("cleared_handoff").is_some_and(|v| !v.is_null());
            if cleared {
                format!(
                    "resumed preset {preset} (cleared pending handoff; checked {checked} tab(s))"
                )
            } else {
                format!("preset {preset} active (no pending handoff; checked {checked} tab(s))")
            }
        }
        PresetCommand::Explore { action } => match action {
            PresetExploreCommand::Start { .. }
            | PresetExploreCommand::Stop
            | PresetExploreCommand::Status => {
                let exploring = data
                    .get("exploring")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let path = data
                    .get("journal_path")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let count = data.get("event_count").and_then(Value::as_u64).unwrap_or(0);
                let pace = data.get("pace").and_then(Value::as_str).unwrap_or("");
                format!(
                    "exploring: {exploring}\njournal_path: {path}\nevent_count: {count}\npace: {pace}"
                )
            }
            PresetExploreCommand::Capture { .. } => format_explore_capture(data),
            PresetExploreCommand::Summary { .. } => format_explore_summary(data),
        },
        PresetCommand::Draft(_) => {
            let name = data.get("name").and_then(Value::as_str).unwrap_or("");
            let source = data.get("source").and_then(Value::as_str).unwrap_or("");
            let from_session = data
                .get("from_session")
                .and_then(Value::as_str)
                .unwrap_or("");
            let toml_path = data.get("toml_path").and_then(Value::as_str).unwrap_or("");
            let guide_path = data.get("guide_path").and_then(Value::as_str).unwrap_or("");
            let event_count = data
                .pointer("/summary/event_count")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let mut out = format!(
                "drafted preset {name} [{source}] from session {from_session} ({event_count} events)\n  preset.toml: {toml_path}\n  guide.md: {guide_path}"
            );
            if let Some(meta_path) = data.get("meta_path").and_then(Value::as_str) {
                out.push_str(&format!("\n  meta.toml: {meta_path}"));
            }
            out.push_str(&format!(
                "\nhint: review the generated files and run `manual-browser preset verify {name}`"
            ));
            out
        }
        PresetCommand::Search(_) => format_preset_search(data),
        PresetCommand::Install(_) => format_preset_install(data),
        PresetCommand::Update(_) => format_preset_update(data),
        PresetCommand::Remove(_) => format_preset_remove(data),
        PresetCommand::Report(_) => format_preset_report(data),
    }
}

fn format_preset_list(data: &Value) -> String {
    let Some(presets) = data.get("presets").and_then(Value::as_array) else {
        return "No presets found.".to_string();
    };
    if presets.is_empty() {
        return "No presets found.".to_string();
    }
    let mut lines = Vec::with_capacity(presets.len());
    for p in presets {
        let name = p.get("name").and_then(Value::as_str).unwrap_or("");
        let source = p.get("source").and_then(Value::as_str).unwrap_or("");
        let valid = p.get("valid").and_then(Value::as_bool).unwrap_or(false);
        let has_guide = p.get("has_guide").and_then(Value::as_bool).unwrap_or(false);
        if valid {
            let domains = p
                .get("domains")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            let desc = p.get("description").and_then(Value::as_str).unwrap_or("");
            let guide_label = if has_guide { "yes" } else { "no" };
            if desc.is_empty() {
                lines.push(format!(
                    "{name}  [{source}]  valid  domains=[{domains}]  guide={guide_label}"
                ));
            } else {
                lines.push(format!(
                    "{name}  [{source}]  valid  domains=[{domains}]  guide={guide_label}  {desc}"
                ));
            }
        } else {
            let err = p
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("invalid preset");
            lines.push(format!("{name}  [{source}]  INVALID  error={err}"));
        }
    }
    lines.join("\n")
}

fn format_preset_show(data: &Value) -> String {
    let mut lines = Vec::new();
    let name = data.get("name").and_then(Value::as_str).unwrap_or("");
    let source = data.get("source").and_then(Value::as_str).unwrap_or("");
    let valid = data.get("valid").and_then(Value::as_bool).unwrap_or(false);
    let toml_path = data.get("toml_path").and_then(Value::as_str).unwrap_or("");
    let guide_path = data.get("guide_path").and_then(Value::as_str).unwrap_or("");
    let has_guide = data
        .get("has_guide")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    lines.push(format!("preset: {name} [{source}]"));
    lines.push(format!("valid: {valid}"));
    lines.push(format!("preset.toml: {toml_path}"));
    lines.push(format!(
        "guide.md: {} ({})",
        guide_path,
        if has_guide { "present" } else { "missing" }
    ));

    if valid {
        if let Some(desc) = data.get("description").and_then(Value::as_str) {
            if !desc.is_empty() {
                lines.push(format!("description: {desc}"));
            }
        }
        if let Some(domains) = data.get("domains").and_then(Value::as_array) {
            let joined: Vec<&str> = domains.iter().filter_map(Value::as_str).collect();
            lines.push(format!("domains: {}", joined.join(", ")));
        }
        if let Some(allow) = data.get("allow_domains").and_then(Value::as_array) {
            let joined: Vec<&str> = allow.iter().filter_map(Value::as_str).collect();
            lines.push(format!("allow_domains: {}", joined.join(", ")));
        }
        if let Some(pace) = data.get("default_pace").and_then(Value::as_str) {
            lines.push(format!("default_pace: {pace}"));
        }
        let rules_count = data
            .get("action_rules")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        lines.push(format!("action_rules: {rules_count}"));
    } else if let Some(err) = data.get("error").and_then(Value::as_str) {
        lines.push(format!("error: {err}"));
    }

    if let Some(warnings) = data
        .pointer("/validation/warnings")
        .and_then(Value::as_array)
    {
        for w in warnings.iter().filter_map(Value::as_str) {
            lines.push(format!("warning: {w}"));
        }
    }

    if let Some(live) = data.get("live").filter(|v| !v.is_null()) {
        let binding = live.get("binding").and_then(Value::as_str).unwrap_or("");
        let writes_min = live
            .pointer("/usage/writes_last_min")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let writes_hr = live
            .pointer("/usage/writes_last_hour")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let writes_sess = live
            .pointer("/usage/writes_this_session")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let handoff = live.get("handoff_pending").is_some_and(|v| !v.is_null());
        lines.push(format!(
            "live: active (binding={binding}, writes_min={writes_min}, writes_hour={writes_hr}, writes_session={writes_sess}, handoff_pending={handoff})"
        ));
    }

    lines.join("\n")
}

fn format_preset_validate(data: &Value) -> String {
    let checked = data.get("checked").and_then(Value::as_u64).unwrap_or(0);
    if checked == 0 {
        return "No presets found to validate.".to_string();
    }
    let mut lines = Vec::new();
    if let Some(results) = data.get("results").and_then(Value::as_array) {
        for r in results {
            let name = r.get("name").and_then(Value::as_str).unwrap_or("");
            let source = r.get("source").and_then(Value::as_str).unwrap_or("");
            let valid = r.get("valid").and_then(Value::as_bool).unwrap_or(false);
            let status = if valid { "ok" } else { "INVALID" };
            lines.push(format!("{name} [{source}]: {status}"));
            if let Some(warnings) = r.get("warnings").and_then(Value::as_array) {
                for w in warnings.iter().filter_map(Value::as_str) {
                    lines.push(format!("  warning: {w}"));
                }
            }
            if let Some(errors) = r.get("errors").and_then(Value::as_array) {
                for e in errors.iter().filter_map(Value::as_str) {
                    lines.push(format!("  error: {e}"));
                }
            }
        }
    }
    lines.join("\n")
}

fn format_explore_summary(data: &Value) -> String {
    let session = data.get("session").and_then(Value::as_str).unwrap_or("");
    let path = data
        .get("journal_path")
        .and_then(Value::as_str)
        .unwrap_or("");
    let summary = data.get("summary").unwrap_or(&Value::Null);
    let event_count = summary
        .get("event_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let median_ms = summary
        .get("median_write_interval_ms")
        .and_then(Value::as_u64)
        .map_or_else(|| "none".to_string(), |ms| format!("{ms}ms"));

    let mut lines = vec![
        format!("session: {session}"),
        format!("journal_path: {path}"),
        format!("events: {event_count}"),
        format!("median_write_interval: {median_ms}"),
    ];

    if let Some(hosts) = summary.get("hosts").and_then(Value::as_array) {
        if !hosts.is_empty() {
            lines.push("hosts:".to_string());
            for h in hosts {
                let host = h.get("host").and_then(Value::as_str).unwrap_or("");
                let count = h.get("count").and_then(Value::as_u64).unwrap_or(0);
                lines.push(format!("  - {host} ({count})"));
            }
        }
    }
    if let Some(routes) = summary.get("routes").and_then(Value::as_array) {
        if !routes.is_empty() {
            lines.push(format!("routes: {}", routes.len()));
            for r in routes.iter().take(10) {
                let host = r.get("host").and_then(Value::as_str).unwrap_or("");
                let path_pat = r.get("path_pattern").and_then(Value::as_str).unwrap_or("");
                let visits = r.get("visits").and_then(Value::as_u64).unwrap_or(0);
                lines.push(format!("  - {host}{path_pat} ({visits}x)"));
            }
        }
    }
    if let Some(interactions) = summary.get("interactions").and_then(Value::as_array) {
        lines.push(format!("interactions: {}", interactions.len()));
    }
    if let Some(signals) = summary.get("signals").and_then(Value::as_array) {
        if !signals.is_empty() {
            let joined: Vec<&str> = signals.iter().filter_map(Value::as_str).collect();
            lines.push(format!("signals: {}", joined.join(", ")));
        }
    }
    if let Some(steps) = summary.get("steps").and_then(Value::as_array) {
        if !steps.is_empty() {
            lines.push(format!("timeline ({} step(s)):", steps.len()));
            for (idx, step) in steps.iter().take(20).enumerate() {
                let s = step.get("summary").and_then(Value::as_str).unwrap_or("");
                let host = step.get("host").and_then(Value::as_str).unwrap_or("");
                let path_pat = step
                    .get("path_pattern")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                lines.push(format!("  {}. {s} @ {host}{path_pat}", idx + 1));
            }
        }
    }
    if let Some(waits) = summary.get("wait_signals").and_then(Value::as_array) {
        if !waits.is_empty() {
            lines.push("wait_signals:".to_string());
            for ws in waits {
                let text = ws.get("wait_text").and_then(Value::as_str).unwrap_or("");
                let ok = ws.get("matched_count").and_then(Value::as_u64).unwrap_or(0);
                let to = ws.get("timeout_count").and_then(Value::as_u64).unwrap_or(0);
                lines.push(format!("  - {text:?} (matched={ok}, timeout={to})"));
            }
        }
    }

    lines.join("\n")
}

fn format_explore_capture(data: &Value) -> String {
    let host = data.get("host").and_then(Value::as_str).unwrap_or("");
    let path_pat = data
        .get("path_pattern")
        .and_then(Value::as_str)
        .unwrap_or("");
    let refs = data.get("ref_count").and_then(Value::as_u64).unwrap_or(0);
    let lms = data
        .get("landmark_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut lines = vec![format!(
        "captured {host}{path_pat} ({refs} refs, {lms} landmarks)"
    )];
    if let Some(note) = data.get("note").and_then(Value::as_str) {
        lines.push(format!("  note: {note}"));
    }
    if let Some(added) = data.get("delta_added").and_then(Value::as_array) {
        if !added.is_empty() {
            let joined: Vec<&str> = added.iter().filter_map(Value::as_str).collect();
            lines.push(format!("  + {}", joined.join(", ")));
        }
    }
    if let Some(removed) = data.get("delta_removed").and_then(Value::as_array) {
        if !removed.is_empty() {
            let joined: Vec<&str> = removed.iter().filter_map(Value::as_str).collect();
            lines.push(format!("  - {}", joined.join(", ")));
        }
    }
    lines.join("\n")
}

fn format_rule_samples(samples: Option<&Value>) -> String {
    let Some(arr) = samples.and_then(Value::as_array) else {
        return String::new();
    };
    let parts: Vec<String> = arr
        .iter()
        .take(3)
        .filter_map(|s| {
            let role = s.get("role").and_then(Value::as_str)?;
            let name = s.get("name").and_then(Value::as_str).unwrap_or("");
            Some(format!("{role} {name:?}"))
        })
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!(" [{}]", parts.join(", "))
    }
}

fn format_preset_verify(data: &Value) -> String {
    let mut lines = Vec::new();
    if let Some(results) = data.get("results").and_then(Value::as_array) {
        if results.is_empty() {
            return "No presets found to verify.".to_string();
        }
        for r in results {
            let name = r.get("name").and_then(Value::as_str).unwrap_or("");
            let valid = r.get("valid").and_then(Value::as_bool).unwrap_or(false);
            let strict = r.get("strict").and_then(Value::as_bool).unwrap_or(false);
            let mode = if strict { "strict" } else { "standard" };
            let status = if valid { "ok" } else { "INVALID" };
            lines.push(format!("{name} [{mode}]: {status}"));
            if let Some(warnings) = r.get("warnings").and_then(Value::as_array) {
                for w in warnings.iter().filter_map(Value::as_str) {
                    lines.push(format!("  warning: {w}"));
                }
            }
            if let Some(errors) = r.get("errors").and_then(Value::as_array) {
                for e in errors.iter().filter_map(Value::as_str) {
                    lines.push(format!("  error: {e}"));
                }
            }
        }
    }
    if let Some(live) = data.get("live").filter(|v| !v.is_null()) {
        let host = live.get("host").and_then(Value::as_str).unwrap_or("");
        let dom_ok = live
            .get("domain_match")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let allow_ok = live
            .get("allow_domains_ok")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        lines.push(format!(
            "live: host={host} domain_match={dom_ok} allow_domains_ok={allow_ok}"
        ));
        if let Some(url_signals) = live.get("url_signals").and_then(Value::as_array) {
            for sig in url_signals {
                let kind = sig.get("kind").and_then(Value::as_str).unwrap_or("url");
                let scope = sig.get("scope").and_then(Value::as_str).unwrap_or("");
                let pattern = sig.get("pattern").and_then(Value::as_str).unwrap_or("");
                lines.push(format!("  signal [{kind}/{scope}]: {pattern}"));
            }
        }
        if let Some(text_signals) = live.get("text_signals").and_then(Value::as_array) {
            for sig in text_signals {
                let kind = sig.get("kind").and_then(Value::as_str).unwrap_or("text");
                let scope = sig.get("scope").and_then(Value::as_str).unwrap_or("");
                let pattern = sig.get("pattern").and_then(Value::as_str).unwrap_or("");
                lines.push(format!("  signal [{kind}/{scope}]: {pattern}"));
            }
        }
        let mut saw_unmatched = false;
        if let Some(rules) = live.get("action_rules").and_then(Value::as_array) {
            for r in rules {
                let id = r.get("id").and_then(Value::as_str).unwrap_or("");
                let status = r.get("status").and_then(Value::as_str).unwrap_or("");
                let count = r.get("match_count").and_then(Value::as_u64).unwrap_or(0);
                if status == "rule_unmatched_on_route" {
                    saw_unmatched = true;
                }
                let samples = format_rule_samples(r.get("samples"));
                lines.push(format!("  rule {id}: {status} (matches={count}){samples}"));
            }
        }
        if let Some(warnings) = live.get("warnings").and_then(Value::as_array) {
            for w in warnings.iter().filter_map(Value::as_str) {
                lines.push(format!("  warning: {w}"));
            }
        }
        if saw_unmatched {
            lines.push(
                "  hint: open collapsed menus/dialogs and re-run `--live`, or capture states with `preset explore capture` and audit with `--from-session <session>`"
                    .to_string(),
            );
        }
    }
    if let Some(journal) = data.get("journal").filter(|v| !v.is_null()) {
        let session = journal.get("session").and_then(Value::as_str).unwrap_or("");
        let events = journal
            .get("event_count")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let captures = journal
            .get("capture_count")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let interactions = journal
            .get("interaction_count")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        lines.push(format!(
            "journal: session={session} events={events} captures={captures} interactions={interactions}"
        ));
        if let Some(unallowed) = journal.get("unallowed_hosts").and_then(Value::as_array) {
            let joined: Vec<&str> = unallowed.iter().filter_map(Value::as_str).collect();
            if !joined.is_empty() {
                lines.push(format!("  unallowed_hosts: {}", joined.join(", ")));
            }
        }
        if let Some(signals) = journal.get("observed_signals").and_then(Value::as_array) {
            let joined: Vec<&str> = signals.iter().filter_map(Value::as_str).collect();
            if !joined.is_empty() {
                lines.push(format!("  observed_signals: {}", joined.join(", ")));
            }
        }
        if let Some(rules) = journal.get("action_rules").and_then(Value::as_array) {
            for r in rules {
                let id = r.get("id").and_then(Value::as_str).unwrap_or("");
                let status = r.get("status").and_then(Value::as_str).unwrap_or("");
                let states = r.get("matched_states").and_then(Value::as_u64).unwrap_or(0);
                let max_matches = r
                    .get("max_matches_in_state")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let samples = format_rule_samples(r.get("samples"));
                lines.push(format!(
                    "  rule {id}: {status} (states={states}, max_matches={max_matches}){samples}"
                ));
            }
        }
        if let Some(warnings) = journal.get("warnings").and_then(Value::as_array) {
            for w in warnings.iter().filter_map(Value::as_str) {
                lines.push(format!("  warning: {w}"));
            }
        }
    }
    lines.join("\n")
}

fn format_preset_search(data: &Value) -> String {
    let Some(items) = data.get("items").and_then(Value::as_array) else {
        return "No matching presets.".to_string();
    };
    if items.is_empty() {
        return "No matching presets.".to_string();
    }
    let mut lines = Vec::with_capacity(items.len());
    for item in items {
        let name = item.get("name").and_then(Value::as_str).unwrap_or("");
        let ver = item.get("version").and_then(Value::as_str).unwrap_or("-");
        let health = item
            .pointer("/health/status")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let verified = item
            .get("last_verified_at")
            .and_then(Value::as_str)
            .unwrap_or("-");
        let domains = item
            .get("domains")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        let desc = item
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("");
        lines.push(format!(
            "{name}  v{ver}  [{health}]  [{domains}]  verified={verified}  {desc}"
        ));
    }
    lines.join("\n")
}

fn format_preset_install(data: &Value) -> String {
    let mut lines = Vec::new();
    let installed = data
        .get("installed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let dry_run = data
        .get("dry_run")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let name = data
        .pointer("/summary/local_name")
        .or_else(|| data.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let target = data.get("target_dir").and_then(Value::as_str).unwrap_or("");
    if installed {
        lines.push(format!("installed preset {name} -> {target}"));
    } else if dry_run {
        lines.push(format!(
            "dry-run security audit for {name} (not installed):"
        ));
    } else {
        lines.push(format!("security audit for {name}:"));
    }
    if let Some(summary) = data.get("summary") {
        let rev = summary.get("rev").and_then(Value::as_str).unwrap_or("");
        let domains = summary
            .get("domains")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        lines.push(format!("  rev: {rev}"));
        lines.push(format!("  domains: {domains}"));
        if let Some(hw) = summary
            .get("highlighted_warnings")
            .and_then(Value::as_array)
        {
            for w in hw.iter().filter_map(Value::as_str) {
                lines.push(format!("  WARNING: {w}"));
            }
        }
    }
    lines.join("\n")
}

fn format_preset_update(data: &Value) -> String {
    if data.get("confirmation_required").and_then(Value::as_bool) == Some(true) {
        return format_preset_install(data);
    }
    let updated = data
        .get("updated")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let up_to_date = data
        .get("up_to_date")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let skipped = data
        .get("skipped")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    format!("update summary: updated={updated}, up_to_date={up_to_date}, skipped={skipped}")
}

fn format_preset_remove(data: &Value) -> String {
    let name = data.get("name").and_then(Value::as_str).unwrap_or("");
    let dir = data.get("dir").and_then(Value::as_str).unwrap_or("");
    if data.get("removed").and_then(Value::as_bool) == Some(true) {
        format!("removed preset {name} ({dir}; rolling budget ledgers preserved)")
    } else {
        format!("confirmation required to remove preset {name} ({dir})")
    }
}

fn format_preset_report(data: &Value) -> String {
    let name = data.get("name").and_then(Value::as_str).unwrap_or("");
    let id = data.get("report_id").and_then(Value::as_str).unwrap_or("-");
    let health = data
        .pointer("/health/status")
        .and_then(Value::as_str)
        .unwrap_or("recorded");
    let mut out = format!("reported preset {name} (report_id={id}, health={health})");
    if let Some(fix) = data.get("fix_pr_url").and_then(Value::as_str) {
        out.push_str(&format!("\nfix PR: {fix}"));
    }
    out
}

fn format_get(data: &Value) -> String {
    let kind = data.get("kind").and_then(Value::as_str).unwrap_or("");
    if kind == "box" {
        let x = data.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let y = data.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        let w = data.get("width").and_then(Value::as_f64).unwrap_or(0.0);
        let h = data.get("height").and_then(Value::as_f64).unwrap_or(0.0);
        return format!("x={x:.1} y={y:.1} w={w:.1} h={h:.1}");
    }
    match data.get("value") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn format_pointer_action(verb: &str, data: &Value) -> String {
    let ref_id = data.get("ref_id").and_then(Value::as_str).unwrap_or("");
    let x = data.get("x").and_then(Value::as_f64).unwrap_or(0.0);
    let y = data.get("y").and_then(Value::as_f64).unwrap_or(0.0);
    format!("{verb} {ref_id} ({x:.1}, {y:.1})")
}

fn format_text_action(verb: &str, data: &Value) -> String {
    let ref_id = data.get("ref_id").and_then(Value::as_str).unwrap_or("");
    let len = data.get("length").and_then(Value::as_u64).unwrap_or(0);
    format!("{verb} {ref_id} ({len} chars)")
}

fn format_tab_list(data: &Value) -> String {
    let Some(tabs) = data.get("tabs").and_then(Value::as_array) else {
        return "No owned tabs.".to_string();
    };
    if tabs.is_empty() {
        return "No owned tabs.".to_string();
    }
    let mut lines = Vec::with_capacity(tabs.len());
    for tab in tabs {
        let active = tab.get("active").and_then(Value::as_bool).unwrap_or(false);
        let marker = if active { "*" } else { " " };
        let idx = tab.get("index").and_then(Value::as_u64).unwrap_or(0);
        let tid = tab.get("target_id").and_then(Value::as_str).unwrap_or("");
        let url = tab.get("url").and_then(Value::as_str).unwrap_or("");
        let title = tab.get("title").and_then(Value::as_str).unwrap_or("");
        if title.is_empty() {
            lines.push(format!("{marker} [{idx}] {tid}  {url}"));
        } else {
            lines.push(format!("{marker} [{idx}] {tid}  {url}  {title}"));
        }
    }
    lines.join("\n")
}

fn format_status(data: &Value) -> String {
    let session = data.get("session").and_then(Value::as_str).unwrap_or("");
    if data.get("running").and_then(Value::as_bool) == Some(false) {
        return format!("session: {session}\nrunning: false");
    }
    let pid = data.get("pid").and_then(Value::as_u64).unwrap_or(0);
    let version = data
        .get("binary_version")
        .and_then(Value::as_str)
        .unwrap_or("");
    let pace = data.get("pace").and_then(Value::as_str).unwrap_or("");
    let attention = data
        .get("attention_state")
        .and_then(Value::as_str)
        .unwrap_or("");
    let target = data
        .get("target_id")
        .and_then(Value::as_str)
        .unwrap_or("(none)");
    let url = data
        .get("last_url")
        .and_then(Value::as_str)
        .unwrap_or("(none)");
    let seed = data.get("seed").and_then(Value::as_u64).unwrap_or(0);
    let mode = data
        .get("connection_mode")
        .map(|v| serde_json::to_string(v).unwrap_or_default())
        .unwrap_or_default();
    let cx = data
        .pointer("/cursor/x")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let cy = data
        .pointer("/cursor/y")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let mut out = format!(
        "session: {session}\npid: {pid}\nversion: {version}\nmode: {mode}\npace: {pace}\nattention: {attention}\ntarget_id: {target}\nurl: {url}\nseed: {seed}\ncursor: ({cx:.1}, {cy:.1})"
    );
    if let Some(wid) = data.get("window_id").and_then(Value::as_i64) {
        out.push_str(&format!("\nwindow_id: {wid}"));
    }
    if let Some(preset_name) = data.pointer("/preset/name").and_then(Value::as_str) {
        let binding = data
            .pointer("/preset/binding")
            .and_then(Value::as_str)
            .unwrap_or("auto");
        out.push_str(&format!("\npreset: {preset_name} ({binding})"));
    }
    if data.get("handoff_pending").is_some_and(|v| !v.is_null()) {
        out.push_str("\nhandoff_pending: true");
    }
    if data.get("exploring").and_then(Value::as_bool) == Some(true) {
        let path = data
            .get("explore_journal_path")
            .and_then(Value::as_str)
            .unwrap_or("");
        if path.is_empty() {
            out.push_str("\nexploring: true");
        } else {
            out.push_str(&format!("\nexploring: true ({path})"));
        }
    }
    out
}

fn format_doctor(data: &Value) -> String {
    let mut lines = Vec::new();
    let version = data.get("version").and_then(Value::as_str).unwrap_or("");
    let home_dir = data.get("home_dir").and_then(Value::as_str).unwrap_or("");
    lines.push(format!("manual-browser: v{version}"));
    lines.push(format!("home_dir: {home_dir}"));

    if data
        .pointer("/chrome/found")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        let path = data
            .pointer("/chrome/path")
            .and_then(Value::as_str)
            .unwrap_or("");
        lines.push(format!("chrome: found ({path})"));
    } else {
        let msg = data
            .pointer("/chrome/error/message")
            .and_then(Value::as_str)
            .unwrap_or("not found");
        lines.push(format!("chrome: missing ({msg})"));
    }

    let enabled = data
        .pointer("/default_remote_debugging/enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if enabled {
        let port = data
            .pointer("/default_remote_debugging/port")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        lines.push(format!("default_remote_debugging: enabled (port {port})"));
    } else {
        let msg = data
            .pointer("/default_remote_debugging/error/message")
            .and_then(Value::as_str)
            .unwrap_or("disabled");
        lines.push(format!("default_remote_debugging: disabled ({msg})"));
        if let Some(hint) = data
            .pointer("/default_remote_debugging/hint")
            .and_then(Value::as_str)
        {
            lines.push(format!("hint: {hint}"));
        }
    }

    let count = data
        .get("active_sessions")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    lines.push(format!("active_sessions: {count}"));
    if let Some(sessions) = data.get("active_sessions").and_then(Value::as_array) {
        for s in sessions {
            let name = s.get("session").and_then(Value::as_str).unwrap_or("");
            let pace = s.get("pace").and_then(Value::as_str).unwrap_or("unknown");
            let reachable = s.get("reachable").and_then(Value::as_bool).unwrap_or(false);
            lines.push(format!("  - {name} (pace={pace}, reachable={reachable})"));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PacePreset;
    use crate::error::ErrorCode;

    fn sample_meta() -> ResponseMeta {
        ResponseMeta {
            session: "default".to_string(),
            target_id: Some("T1".to_string()),
            pace: PacePreset::Natural,
            attention_state: "focused".to_string(),
            elapsed_ms: 12,
            preset: None,
            preset_binding: None,
            preset_guide_hint: None,
            handoff_required: None,
            exploring: None,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn test_json_envelope_and_human_error_formatting() {
        let ok_str = format_json_ok(&json!({ "url": "https://example.com" }), &sample_meta());
        let ok_val: Value = serde_json::from_str(&ok_str).unwrap();
        assert_eq!(ok_val["ok"], true);
        assert_eq!(ok_val["data"]["url"], "https://example.com");
        assert_eq!(ok_val["meta"]["session"], "default");
        assert_eq!(ok_val["meta"]["pace"], "natural");

        let err = AppError::new(ErrorCode::Occluded, "target is covered")
            .with_hint("dismiss the overlay first");
        let err_str = format_json_err(&err, None);
        let err_val: Value = serde_json::from_str(&err_str).unwrap();
        assert_eq!(err_val["ok"], false);
        assert_eq!(err_val["error"]["code"], "occluded");
        assert_eq!(err_val["error"]["hint"], "dismiss the overlay first");

        let human = format_human_err(&err);
        assert!(human.contains("error[occluded]: target is covered"));
        assert!(human.contains("hint: dismiss the overlay first"));
    }

    #[test]
    fn test_preset_human_formatting_and_warnings() {
        let warnings = vec![PresetWarning {
            code: "preset_invalid_skipped".to_string(),
            preset: "broken".to_string(),
            path: std::path::PathBuf::from("/tmp/broken/preset.toml"),
            message: "expected key".to_string(),
        }];
        let rendered_warnings = format_human_warnings(&warnings);
        assert_eq!(rendered_warnings.len(), 1);
        assert!(rendered_warnings[0].contains("preset_invalid_skipped"));
        assert!(rendered_warnings[0].contains("broken"));

        let meta = sample_meta();
        let list_out = format_human_ok(
            &Commands::Preset {
                action: PresetCommand::List,
            },
            &json!({
                "presets": [
                    {
                        "name": "ok-site",
                        "source": "project",
                        "valid": true,
                        "domains": ["example.com"],
                        "has_guide": true,
                        "description": "Demo"
                    },
                    {
                        "name": "bad-site",
                        "source": "user",
                        "valid": false,
                        "has_guide": false,
                        "error": "parse failure"
                    }
                ]
            }),
            &meta,
        );
        assert!(list_out.contains("ok-site  [project]  valid"));
        assert!(list_out.contains("bad-site  [user]  INVALID  error=parse failure"));

        let resume_out = format_human_ok(
            &Commands::Preset {
                action: PresetCommand::Resume,
            },
            &json!({
                "resumed": true,
                "preset": "ok-site",
                "cleared_handoff": { "url": "https://example.com/login" },
                "checked_tabs": 2
            }),
            &meta,
        );
        assert!(resume_out.contains("resumed preset ok-site"));
        assert!(resume_out.contains("checked 2 tab(s)"));
    }

    #[test]
    fn test_format_preset_verify_renders_live_signals_samples_hint_and_journal() {
        let meta = sample_meta();
        let out = format_human_ok(
            &Commands::Preset {
                action: PresetCommand::Verify(crate::cli::args::PresetVerifyArgs {
                    name: Some("ok-site".to_string()),
                    live: true,
                    from_session: Some("audit-sess".to_string()),
                    strict: false,
                }),
            },
            &json!({
                "results": [
                    { "name": "ok-site", "valid": true, "strict": false, "warnings": [], "errors": [] }
                ],
                "live": {
                    "host": "app.example.com",
                    "domain_match": true,
                    "allow_domains_ok": true,
                    "url_signals": [
                        { "kind": "handoff_url", "scope": "subframe", "pattern": "accounts.example.com/*" }
                    ],
                    "text_signals": [
                        { "kind": "handoff_text", "scope": "main", "pattern": "Sign in" }
                    ],
                    "action_rules": [
                        {
                            "id": "gen-btn",
                            "status": "rule_matched_ok",
                            "match_count": 1,
                            "samples": [{ "role": "button", "name": "Generate" }]
                        },
                        {
                            "id": "menu-del",
                            "status": "rule_unmatched_on_route",
                            "match_count": 0,
                            "samples": []
                        }
                    ],
                    "warnings": ["action rule \"menu-del\" matched 0 elements"]
                },
                "journal": {
                    "session": "audit-sess",
                    "event_count": 4,
                    "capture_count": 2,
                    "interaction_count": 1,
                    "unallowed_hosts": ["extra.example.org"],
                    "observed_signals": ["handoff_required"],
                    "action_rules": [
                        {
                            "id": "menu-del",
                            "status": "rule_matched_ok",
                            "matched_states": 1,
                            "max_matches_in_state": 1,
                            "samples": [{ "role": "menuitem", "name": "Delete" }]
                        }
                    ],
                    "warnings": ["visited host outside allow_domains"]
                }
            }),
            &meta,
        );
        assert!(out.contains("signal [handoff_url/subframe]: accounts.example.com/*"));
        assert!(out.contains("signal [handoff_text/main]: Sign in"));
        assert!(out.contains("rule gen-btn: rule_matched_ok (matches=1) [button \"Generate\"]"));
        assert!(out.contains("--from-session <session>"));
        assert!(out.contains("journal: session=audit-sess events=4 captures=2 interactions=1"));
        assert!(out.contains("unallowed_hosts: extra.example.org"));
        assert!(out.contains("observed_signals: handoff_required"));
        assert!(out.contains(
            "rule menu-del: rule_matched_ok (states=1, max_matches=1) [menuitem \"Delete\"]"
        ));
        assert!(out.contains("warning: visited host outside allow_domains"));
    }
}
