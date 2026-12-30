use serde_json::{Value, json};

use crate::cli::args::{Commands, SkillsCommand, TabCommand};
use crate::daemon::ResponseMeta;
use crate::error::AppError;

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
        Commands::Snapshot { .. } => data
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Commands::Get { .. } => format_get(data),
        Commands::Screenshot { .. } => data
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Commands::Click { .. } => format_pointer_action("clicked", data),
        Commands::Dblclick { .. } => format_pointer_action("double-clicked", data),
        Commands::Hover { .. } => format_pointer_action("hovered", data),
        Commands::Fill { .. } => format_text_action("filled", data),
        Commands::Type { .. } => format_text_action("typed", data),
        Commands::Press { .. } => {
            let key = data.get("key").and_then(Value::as_str).unwrap_or("");
            format!("pressed {key}")
        }
        Commands::Scroll { .. } => {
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
        Commands::Close { all, .. } => {
            if *all {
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
        Commands::Daemon { .. } => String::new(),
    }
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
    format!(
        "session: {session}\npid: {pid}\nversion: {version}\nmode: {mode}\npace: {pace}\nattention: {attention}\ntarget_id: {target}\nurl: {url}\nseed: {seed}\ncursor: ({cx:.1}, {cy:.1})"
    )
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
}
