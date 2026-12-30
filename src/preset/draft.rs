use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{AppError, ErrorCode};
use crate::preset::explore::{
    ExploreSummary, InteractionSummary, MAX_EXPLORE_TEXT_CHARS, read_explore_journal,
    redact_path_string, sanitize_host, sanitize_short_text, summarize_journal,
};
use crate::preset::matcher::{normalize_host_pattern, normalize_url_glob};
use crate::preset::meta::{CivilDate, META_FILE_NAME, PLACEHOLDER_MAINTAINER, validate_meta_toml};
use crate::preset::schema::{PresetName, validate_preset_toml};

const DEFAULT_HANDOFF_URLS: &[&str] = &[
    "*.recaptcha.net/*",
    "challenges.cloudflare.com/*",
    "*.hcaptcha.com/*",
];

const DEFAULT_HANDOFF_TEXT_PATTERNS: &[&str] = &[
    "Verify you are human",
    "I'm not a robot",
    "Confirm you are human",
    "Security check",
    "Two-factor authentication",
    "Sign in to continue",
];

const AUTH_HOST_PREFIXES: &[&str] = &[
    "accounts.",
    "login.",
    "signin.",
    "auth.",
    "oauth.",
    "sso.",
    "id.",
    "billing.",
    "checkout.",
    "pay.",
    "payments.",
    "verify.",
    "challenges.",
];

const AUTH_HOST_SUBSTRINGS: &[&str] = &["recaptcha", "hcaptcha", "turnstile"];

const AUTH_PATH_KEYWORDS: &[&str] = &[
    "login",
    "signin",
    "sign-in",
    "sign_in",
    "oauth",
    "auth",
    "sso",
    "2fa",
    "mfa",
    "otp",
    "billing",
    "checkout",
    "payment",
    "subscribe",
    "verify",
    "captcha",
    "challenge",
];

const DESTRUCTIVE_ACTION_KEYWORDS: &[&str] = &[
    "delete",
    "remove",
    "destroy",
    "billing",
    "purchase",
    "buy",
    "pay",
    "checkout",
    "subscribe",
    "unsubscribe",
    "terminate",
    "revoke",
    "删除",
    "注销",
    "购买",
    "付款",
    "支付",
    "销毁",
];

const HEAVY_ACTION_KEYWORDS: &[&str] = &[
    "generate", "create", "submit", "publish", "export", "run", "render", "deploy", "send", "post",
    "生成", "创建", "提交", "发布", "导出", "运行",
];

/// Files created by `preset init` or `preset draft`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedPresetFiles {
    pub dir: PathBuf,
    pub toml_path: PathBuf,
    pub guide_path: PathBuf,
    pub meta_path: Option<PathBuf>,
}

/// Initializes a new starter site preset directory containing `preset.toml` and `guide.md`.
pub fn init_preset_dir(
    name: &str,
    domain: Option<&str>,
    presets_root: &Path,
    force: bool,
) -> Result<CreatedPresetFiles, AppError> {
    init_preset_dir_with_meta(name, domain, presets_root, force, false)
}

/// Initializes a new starter site preset directory with optional `meta.toml`.
pub fn init_preset_dir_with_meta(
    name: &str,
    domain: Option<&str>,
    presets_root: &Path,
    force: bool,
    with_meta: bool,
) -> Result<CreatedPresetFiles, AppError> {
    let preset_name = PresetName::parse(name)?;
    let target_domain = match domain {
        Some(raw) => normalize_host_pattern(raw)?,
        None => "example.com".to_string(),
    };

    let files = prepare_target_dir(presets_root, preset_name.as_str(), force, with_meta)?;
    let toml_content = render_init_toml(preset_name.as_str(), &target_domain);
    let guide_content = render_init_guide(preset_name.as_str(), &target_domain);
    let meta_content = with_meta.then(|| render_starter_meta(CivilDate::today_utc()));

    validate_generated_toml(&toml_content, preset_name.as_str())?;
    write_preset_files(
        &files,
        &toml_content,
        &guide_content,
        meta_content.as_deref(),
    )?;
    Ok(files)
}

/// Synthesizes a starter `preset.toml` and `guide.md` from a sanitized exploration journal.
pub fn synthesize_draft_from_journal(
    name: &str,
    journal_path: &Path,
    presets_root: &Path,
    force: bool,
) -> Result<(CreatedPresetFiles, ExploreSummary), AppError> {
    synthesize_draft_from_journal_with_meta(name, journal_path, presets_root, force, false)
}

/// Synthesizes a starter preset from a sanitized exploration journal with optional `meta.toml`.
pub fn synthesize_draft_from_journal_with_meta(
    name: &str,
    journal_path: &Path,
    presets_root: &Path,
    force: bool,
    with_meta: bool,
) -> Result<(CreatedPresetFiles, ExploreSummary), AppError> {
    let preset_name = PresetName::parse(name)?;
    let files = prepare_target_dir(presets_root, preset_name.as_str(), force, with_meta)?;

    let events = read_explore_journal(journal_path)?;
    if events.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!("exploration journal at {} is empty", journal_path.display()),
        )
        .with_hint(
            "Record navigation or interactions with `--explore` before running `preset draft`.",
        ));
    }

    let summary = summarize_journal(&events);
    let toml_content = render_draft_toml(preset_name.as_str(), &summary);
    let guide_content = render_draft_guide(preset_name.as_str(), &summary);
    let meta_content = with_meta.then(|| render_starter_meta(CivilDate::today_utc()));

    validate_generated_toml(&toml_content, preset_name.as_str())?;
    write_preset_files(
        &files,
        &toml_content,
        &guide_content,
        meta_content.as_deref(),
    )?;
    Ok((files, summary))
}

fn prepare_target_dir(
    presets_root: &Path,
    preset_name: &str,
    force: bool,
    with_meta: bool,
) -> Result<CreatedPresetFiles, AppError> {
    let dir = presets_root.join(preset_name);
    let toml_path = dir.join("preset.toml");
    let guide_path = dir.join("guide.md");
    let meta_path = with_meta.then(|| dir.join(META_FILE_NAME));

    if dir.exists() && !force {
        return Err(AppError::new(
            ErrorCode::InvalidArgs,
            format!("preset directory already exists at {}", dir.display()),
        )
        .with_hint("Pass --force to overwrite the existing preset directory."));
    }

    Ok(CreatedPresetFiles {
        dir,
        toml_path,
        guide_path,
        meta_path,
    })
}

fn validate_generated_toml(toml_content: &str, preset_name: &str) -> Result<(), AppError> {
    let report = validate_preset_toml(toml_content, preset_name, true);
    if !report.valid {
        return Err(AppError::new(
            ErrorCode::PresetInvalid,
            format!(
                "generated preset.toml for {:?} failed validation: {}",
                preset_name,
                report.errors.join("; ")
            ),
        ));
    }
    Ok(())
}

fn render_starter_meta(today: CivilDate) -> String {
    format!(
        "meta_version = 1\nversion = \"0.1.0\"\nmaintainers = [\"{PLACEHOLDER_MAINTAINER}\"]\nlicense = \"MIT\"\ntags = []\nlast_verified_at = \"{today}\"\n"
    )
}

fn write_preset_files(
    files: &CreatedPresetFiles,
    toml_content: &str,
    guide_content: &str,
    meta_content: Option<&str>,
) -> Result<(), AppError> {
    fs::create_dir_all(&files.dir).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!(
                "failed to create preset directory {}: {err}",
                files.dir.display()
            ),
        )
    })?;
    fs::write(&files.toml_path, toml_content).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to write {}: {err}", files.toml_path.display()),
        )
    })?;
    fs::write(&files.guide_path, guide_content).map_err(|err| {
        AppError::new(
            ErrorCode::DaemonError,
            format!("failed to write {}: {err}", files.guide_path.display()),
        )
    })?;
    if let (Some(meta_path), Some(meta_toml)) = (&files.meta_path, meta_content) {
        let (_, report) = validate_meta_toml(meta_toml, CivilDate::today_utc());
        if !report.valid {
            return Err(AppError::new(
                ErrorCode::PresetInvalid,
                format!(
                    "generated meta.toml failed validation: {}",
                    report.errors.join("; ")
                ),
            ));
        }
        fs::write(meta_path, meta_toml).map_err(|err| {
            AppError::new(
                ErrorCode::DaemonError,
                format!("failed to write {}: {err}", meta_path.display()),
            )
        })?;
    }
    Ok(())
}

fn toml_quote(value: &str) -> String {
    toml::Value::String(value.to_string()).to_string()
}

fn toml_string_array(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|item| toml_quote(item)).collect();
    format!("[{}]", quoted.join(", "))
}

fn sanitize_comment_text(raw: &str) -> String {
    sanitize_short_text(raw, MAX_EXPLORE_TEXT_CHARS)
}

fn is_auth_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    AUTH_HOST_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        || AUTH_HOST_SUBSTRINGS
            .iter()
            .any(|substr| lower.contains(substr))
}

fn is_auth_path(path_pattern: &str) -> bool {
    let lower = path_pattern.to_ascii_lowercase();
    AUTH_PATH_KEYWORDS.iter().any(|kw| lower.contains(kw))
}

fn is_destructive_label(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    DESTRUCTIVE_ACTION_KEYWORDS
        .iter()
        .any(|kw| lower.contains(kw))
}

fn is_heavy_action_label(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    HEAVY_ACTION_KEYWORDS.iter().any(|kw| lower.contains(kw))
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

fn slugify_rule_id(
    prefix: &str,
    label: &str,
    counter: usize,
    used: &mut HashSet<String>,
) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in label.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }

    let base = if slug.is_empty() {
        format!("{prefix}-{counter}")
    } else {
        format!("{prefix}-{slug}")
    };

    let mut candidate: String = base.chars().take(58).collect();
    while candidate.ends_with('-') || candidate.ends_with('_') {
        candidate.pop();
    }
    if candidate.is_empty() {
        candidate = format!("{prefix}-{counter}");
    }

    if !used.contains(&candidate) {
        used.insert(candidate.clone());
        return candidate;
    }

    let mut suffix_num = counter.max(2);
    loop {
        let suffix = format!("-{suffix_num}");
        let max_prefix = 64usize.saturating_sub(suffix.len());
        let mut head: String = candidate.chars().take(max_prefix).collect();
        while head.ends_with('-') || head.ends_with('_') {
            head.pop();
        }
        let next = format!("{head}{suffix}");
        if used.insert(next.clone()) {
            return next;
        }
        suffix_num += 1;
    }
}

fn render_init_toml(preset_name: &str, domain: &str) -> String {
    let handoff_urls: Vec<String> = DEFAULT_HANDOFF_URLS
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let handoff_texts: Vec<String> = DEFAULT_HANDOFF_TEXT_PATTERNS
        .iter()
        .map(|s| (*s).to_string())
        .collect();

    let mut out = String::new();
    let _ = writeln!(out, "schema_version = 1");
    let _ = writeln!(out, "name = {}", toml_quote(preset_name));
    let _ = writeln!(
        out,
        "description = {}",
        toml_quote(&format!("Site preset for {preset_name}"))
    );
    let _ = writeln!(
        out,
        "domains = {}",
        toml_string_array(&[domain.to_string()])
    );
    let _ = writeln!(out, "default_pace = \"natural\"");
    let _ = writeln!(out);
    let _ = writeln!(out, "[access]");
    let _ = writeln!(
        out,
        "# allow_domains = {}",
        toml_string_array(&[domain.to_string()])
    );
    let _ = writeln!(out, "# deny_urls = [\"*/account/delete*\"]");
    let _ = writeln!(out, "handoff_urls = {}", toml_string_array(&handoff_urls));
    let _ = writeln!(
        out,
        "handoff_text_patterns = {}",
        toml_string_array(&handoff_texts)
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "[budget]");
    let _ = writeln!(out, "min_write_interval_ms = 1000");
    let _ = writeln!(out, "on_min_interval = \"sleep\"");
    let _ = writeln!(out, "max_writes_per_minute = 20");
    let _ = writeln!(out, "max_writes_per_hour = 300");
    let _ = writeln!(out, "persist_windows = true");
    let _ = writeln!(out);
    let _ = writeln!(out, "# Example action rule (uncomment and customize):");
    let _ = writeln!(out, "# [[action_rules]]");
    let _ = writeln!(out, "# id = \"confirm-destructive\"");
    let _ = writeln!(out, "# commands = [\"click\", \"dblclick\"]");
    let _ = writeln!(out, "# match_role = [\"button\"]");
    let _ = writeln!(out, "# match_name_regex = \"(?i)(delete|remove|purchase)\"");
    let _ = writeln!(out, "# mode = \"handoff\"");
    let _ = writeln!(
        out,
        "# message = \"Confirm destructive action manually in Chrome.\""
    );
    out
}

fn render_init_guide(preset_name: &str, domain: &str) -> String {
    format!(
        "# {preset_name} Site Guide\n\n\
         ## Entrypoints & Routes\n\
         - Primary domain: `{domain}`\n\n\
         ## Core Workflows\n\
         - Document main user flows, forms, and expected page transitions.\n\n\
         ## Interactive Landmarks & Pitfalls\n\
         - Record key buttons, dialogs, and easy-to-confuse controls observed with `snapshot -i`.\n\n\
         ## Reliable Wait Signals\n\
         - Document stable `wait --text` signals confirming page loads or async completions.\n\n\
         ## Handoff & Safety Boundaries\n\
         - Pause immediately for human handoff on login, 2FA, billing, or CAPTCHA gates, then run `manual-browser preset resume`.\n"
    )
}

struct DraftRuleCandidate<'a> {
    interaction: &'a InteractionSummary,
    label: String,
    role: Option<String>,
}

fn render_draft_toml(preset_name: &str, summary: &ExploreSummary) -> String {
    let mut normalized_hosts = Vec::new();
    for entry in &summary.hosts {
        let host = sanitize_host(&entry.host);
        if let Ok(norm) = normalize_host_pattern(&host) {
            push_unique(&mut normalized_hosts, norm);
        }
    }

    let primary_domain = normalized_hosts
        .iter()
        .find(|h| !is_auth_host(h))
        .cloned()
        .or_else(|| normalized_hosts.first().cloned())
        .unwrap_or_else(|| "example.com".to_string());

    let mut allow_domains = normalized_hosts;
    push_unique(&mut allow_domains, primary_domain.clone());

    let mut handoff_urls = Vec::new();
    for host in &allow_domains {
        if is_auth_host(host) {
            if let Ok(glob) = normalize_url_glob(&format!("{host}/*")) {
                push_unique(&mut handoff_urls, glob);
            }
        }
    }
    for route in &summary.routes {
        let host = sanitize_host(&route.host);
        let Ok(norm_host) = normalize_host_pattern(&host) else {
            continue;
        };
        let path = redact_path_string(&route.path_pattern);
        if is_auth_host(&norm_host) {
            if let Ok(glob) = normalize_url_glob(&format!("{norm_host}/*")) {
                push_unique(&mut handoff_urls, glob);
            }
        } else if is_auth_path(&path) {
            let suffix = if path.ends_with('*') {
                path
            } else {
                format!("{path}*")
            };
            if let Ok(glob) = normalize_url_glob(&format!("{norm_host}{suffix}")) {
                push_unique(&mut handoff_urls, glob);
            }
        }
    }
    for default_glob in DEFAULT_HANDOFF_URLS {
        if let Ok(norm) = normalize_url_glob(default_glob) {
            push_unique(&mut handoff_urls, norm);
        }
    }

    let handoff_texts: Vec<String> = DEFAULT_HANDOFF_TEXT_PATTERNS
        .iter()
        .map(|s| (*s).to_string())
        .collect();

    let min_write_interval_ms = summary
        .median_write_interval_ms
        .unwrap_or(1_000)
        .clamp(800, 5_000);

    let mut destructive_rules: Vec<DraftRuleCandidate<'_>> = Vec::new();
    let mut heavy_candidates: Vec<DraftRuleCandidate<'_>> = Vec::new();
    let mut seen_destructive = HashSet::new();
    let mut seen_heavy = HashSet::new();

    for interaction in &summary.interactions {
        let Some(raw_name) = interaction.name.as_deref() else {
            continue;
        };
        let label = sanitize_short_text(raw_name, MAX_EXPLORE_TEXT_CHARS);
        if label.is_empty() {
            continue;
        }
        let role = interaction
            .role
            .as_deref()
            .map(|r| sanitize_short_text(r, MAX_EXPLORE_TEXT_CHARS).to_ascii_lowercase())
            .filter(|r| !r.is_empty());
        let dedup_key = (role.clone(), label.to_ascii_lowercase());

        if is_destructive_label(&label) {
            if seen_destructive.insert(dedup_key) {
                destructive_rules.push(DraftRuleCandidate {
                    interaction,
                    label,
                    role,
                });
            }
        } else if is_heavy_action_label(&label) && seen_heavy.insert(dedup_key) {
            heavy_candidates.push(DraftRuleCandidate {
                interaction,
                label,
                role,
            });
        }
    }

    let mut out = String::new();
    let _ = writeln!(out, "# Drafted by `manual-browser preset draft`");
    let _ = writeln!(
        out,
        "# Review domains, access rules, budget limits, and commented action_rules before production use."
    );
    let _ = writeln!(out, "schema_version = 1");
    let _ = writeln!(out, "name = {}", toml_quote(preset_name));
    let _ = writeln!(
        out,
        "description = {}",
        toml_quote(&format!("Draft site preset for {preset_name}"))
    );
    let _ = writeln!(out, "domains = {}", toml_string_array(&[primary_domain]));
    let _ = writeln!(out, "default_pace = \"natural\"");
    let _ = writeln!(out);
    let _ = writeln!(out, "[access]");
    let _ = writeln!(out, "allow_domains = {}", toml_string_array(&allow_domains));
    let _ = writeln!(out, "# deny_urls = [\"*/account/delete*\"]");
    let _ = writeln!(out, "handoff_urls = {}", toml_string_array(&handoff_urls));
    let _ = writeln!(
        out,
        "handoff_text_patterns = {}",
        toml_string_array(&handoff_texts)
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "[budget]");
    let _ = writeln!(out, "min_write_interval_ms = {min_write_interval_ms}");
    let _ = writeln!(out, "on_min_interval = \"sleep\"");
    let _ = writeln!(out, "max_writes_per_minute = 20");
    let _ = writeln!(out, "max_writes_per_hour = 300");
    let _ = writeln!(out, "persist_windows = true");

    let mut used_ids = HashSet::new();
    for (idx, candidate) in destructive_rules.iter().enumerate() {
        let rule_id = slugify_rule_id("handoff", &candidate.label, idx + 1, &mut used_ids);
        let name_regex = format!("(?i){}", regex::escape(&candidate.label));
        let (commands, match_key) = rule_commands_and_keys(candidate.interaction);

        let _ = writeln!(out);
        let _ = writeln!(out, "[[action_rules]]");
        let _ = writeln!(out, "id = {}", toml_quote(&rule_id));
        let _ = writeln!(
            out,
            "description = {}",
            toml_quote(&format!(
                "Require human confirmation before {:?}",
                candidate.label
            ))
        );
        let _ = writeln!(out, "commands = {}", toml_string_array(&commands));
        if let Some(role) = &candidate.role {
            let _ = writeln!(
                out,
                "match_role = {}",
                toml_string_array(std::slice::from_ref(role))
            );
        }
        if !match_key.is_empty() {
            let _ = writeln!(out, "match_key = {}", toml_string_array(&match_key));
        }
        let _ = writeln!(out, "match_name_regex = {}", toml_quote(&name_regex));
        let _ = writeln!(out, "mode = \"handoff\"");
        let _ = writeln!(
            out,
            "message = {}",
            toml_quote(&format!(
                "Destructive or billing action ({}) requires manual confirmation in Chrome.",
                candidate.label
            ))
        );
    }

    if !heavy_candidates.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "# Commented cooldown templates for observed heavy-action candidates:"
        );
        for (idx, candidate) in heavy_candidates.iter().enumerate() {
            let rule_id = slugify_rule_id("cooldown", &candidate.label, idx + 1, &mut used_ids);
            let name_regex = format!("(?i){}", regex::escape(&candidate.label));
            let (commands, match_key) = rule_commands_and_keys(candidate.interaction);

            let _ = writeln!(out, "#");
            let _ = writeln!(
                out,
                "# Suggested cooldown template for {}",
                sanitize_comment_text(&candidate.label)
            );
            let _ = writeln!(out, "# [[action_rules]]");
            let _ = writeln!(out, "# id = {}", toml_quote(&rule_id));
            let _ = writeln!(out, "# commands = {}", toml_string_array(&commands));
            if let Some(role) = &candidate.role {
                let _ = writeln!(
                    out,
                    "# match_role = {}",
                    toml_string_array(std::slice::from_ref(role))
                );
            }
            if !match_key.is_empty() {
                let _ = writeln!(out, "# match_key = {}", toml_string_array(&match_key));
            }
            let _ = writeln!(out, "# match_name_regex = {}", toml_quote(&name_regex));
            let _ = writeln!(out, "# mode = \"cooldown\"");
            let _ = writeln!(out, "# min_interval_secs = 60");
            let _ = writeln!(out, "# max_per_hour = 20");
            let _ = writeln!(
                out,
                "# message = {}",
                toml_quote(&format!("Wait before repeating {}.", candidate.label))
            );
        }
    }

    if !summary.interactions.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "# Observed interactions inventory:");
        for item in &summary.interactions {
            let role = item
                .role
                .as_deref()
                .map(sanitize_comment_text)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "-".to_string());
            let name = item
                .name
                .as_deref()
                .map(sanitize_comment_text)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "-".to_string());
            let host = sanitize_comment_text(&sanitize_host(&item.host));
            let path = sanitize_comment_text(&redact_path_string(&item.path_pattern));
            let cmd = sanitize_comment_text(&item.command);
            let _ = writeln!(
                out,
                "# - {cmd} | {role} | {:?} | {host}{path} ({}x)",
                name, item.count
            );
        }
    }

    // Emit commented templates for destructive labels observed solely in `Capture` landmarks.
    let mut capture_destructive = Vec::new();
    let mut seen_cap_dest: HashSet<(String, String)> = HashSet::new();
    for route_lm in &summary.route_landmarks {
        for lm in &route_lm.landmarks {
            let label = sanitize_short_text(&lm.name, MAX_EXPLORE_TEXT_CHARS);
            let role = sanitize_short_text(&lm.role, MAX_EXPLORE_TEXT_CHARS).to_ascii_lowercase();
            let key = (Some(role.clone()), label.to_ascii_lowercase());
            if is_destructive_label(&label)
                && !seen_destructive.contains(&key)
                && seen_cap_dest.insert((role.clone(), label.to_ascii_lowercase()))
            {
                capture_destructive.push((role, label));
            }
        }
    }
    if !capture_destructive.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "# Commented handoff templates for destructive landmarks observed during capture:"
        );
        for (idx, (role, label)) in capture_destructive.iter().enumerate() {
            let rule_id = slugify_rule_id("capture-handoff", label, idx + 1, &mut used_ids);
            let name_regex = format!("(?i){}", regex::escape(label));
            let _ = writeln!(out, "# [[action_rules]]");
            let _ = writeln!(out, "# id = {}", toml_quote(&rule_id));
            let _ = writeln!(out, "# commands = [\"click\", \"dblclick\"]");
            if !role.is_empty() && role != "element" {
                let _ = writeln!(
                    out,
                    "# match_role = {}",
                    toml_string_array(std::slice::from_ref(role))
                );
            }
            let _ = writeln!(out, "# match_name_regex = {}", toml_quote(&name_regex));
            let _ = writeln!(out, "# mode = \"handoff\"");
            let _ = writeln!(
                out,
                "# message = {}",
                toml_quote(&format!("Confirm {} manually in Chrome.", label))
            );
        }
    }

    out
}

fn rule_commands_and_keys(interaction: &InteractionSummary) -> (Vec<String>, Vec<String>) {
    let cmd = interaction.command.trim().to_ascii_lowercase();
    if cmd == "press" {
        if let Some(key) = interaction
            .key
            .as_deref()
            .map(|k| sanitize_short_text(k, MAX_EXPLORE_TEXT_CHARS))
            .filter(|k| !k.is_empty())
        {
            return (vec!["press".to_string()], vec![key]);
        }
    }
    (
        vec!["click".to_string(), "dblclick".to_string()],
        Vec::new(),
    )
}

fn render_draft_guide(preset_name: &str, summary: &ExploreSummary) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {preset_name} Site Guide");
    let _ = writeln!(out);
    let _ = writeln!(out, "## Entrypoints & Routes");

    if summary.hosts.is_empty() {
        let _ = writeln!(out, "- (No HTTP(S) hosts observed)");
    } else {
        for host in &summary.hosts {
            let clean_host = sanitize_comment_text(&sanitize_host(&host.host));
            let tag = if is_auth_host(&clean_host) {
                " (auth/verification)"
            } else {
                ""
            };
            let _ = writeln!(out, "- `{clean_host}`{tag} ({} events)", host.count);
        }
    }

    if !summary.routes.is_empty() {
        let _ = writeln!(out);
        for route in &summary.routes {
            let host = sanitize_comment_text(&sanitize_host(&route.host));
            let path = sanitize_comment_text(&redact_path_string(&route.path_pattern));
            match route
                .sample_title
                .as_deref()
                .map(|t| sanitize_short_text(t, MAX_EXPLORE_TEXT_CHARS))
                .filter(|t| !t.is_empty())
            {
                Some(title) => {
                    let _ = writeln!(
                        out,
                        "- `{host}{path}` — {} ({} visits)",
                        title, route.visits
                    );
                }
                None => {
                    let _ = writeln!(out, "- `{host}{path}` ({} visits)", route.visits);
                }
            }
        }
    }

    let _ = writeln!(out);
    let _ = writeln!(out, "## Core Workflows");
    if summary.steps.is_empty() {
        let _ = writeln!(
            out,
            "- Navigate to the primary route, inspect refs with `snapshot -i`, and record verified steps."
        );
    } else {
        for (idx, step) in summary.steps.iter().enumerate() {
            let host = sanitize_comment_text(&sanitize_host(&step.host));
            let path = sanitize_comment_text(&redact_path_string(&step.path_pattern));
            let summary_text = sanitize_comment_text(&step.summary);
            let mut line = format!("{}. `{summary_text}` on `{host}{path}`", idx + 1);
            if let Some(after) = step.after_route.as_deref() {
                line.push_str(&format!(" -> `{}`", sanitize_comment_text(after)));
            }
            if !step.delta_added.is_empty() {
                let added: Vec<String> = step
                    .delta_added
                    .iter()
                    .take(4)
                    .map(|d| sanitize_comment_text(d))
                    .collect();
                line.push_str(&format!(" (+ {})", added.join(", ")));
            }
            let _ = writeln!(out, "{line}");
        }
    }

    let _ = writeln!(out);
    let _ = writeln!(out, "## Interactive Landmarks & Pitfalls");
    if !summary.route_landmarks.is_empty() {
        for route_lm in &summary.route_landmarks {
            let host = sanitize_comment_text(&sanitize_host(&route_lm.host));
            let path = sanitize_comment_text(&redact_path_string(&route_lm.path_pattern));
            let _ = writeln!(out, "- Route `{host}{path}`:");
            for lm in route_lm.landmarks.iter().take(12) {
                let _ = writeln!(
                    out,
                    "  - `{}` `{}`",
                    sanitize_comment_text(&lm.role),
                    sanitize_comment_text(&lm.name)
                );
            }
        }
    }
    if summary.interactions.is_empty() && summary.route_landmarks.is_empty() {
        let _ = writeln!(out, "- (No UI interactions recorded yet)");
    } else {
        for item in &summary.interactions {
            let role = item
                .role
                .as_deref()
                .map(|r| sanitize_short_text(r, MAX_EXPLORE_TEXT_CHARS))
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| "element".to_string());
            let label = item
                .name
                .as_deref()
                .map(|n| sanitize_short_text(n, MAX_EXPLORE_TEXT_CHARS))
                .filter(|n| !n.is_empty())
                .or_else(|| {
                    item.key
                        .as_deref()
                        .map(|k| sanitize_short_text(k, MAX_EXPLORE_TEXT_CHARS))
                })
                .unwrap_or_else(|| "(unnamed)".to_string());
            let host = sanitize_comment_text(&sanitize_host(&item.host));
            let path = sanitize_comment_text(&redact_path_string(&item.path_pattern));
            let _ = writeln!(
                out,
                "- `{}` {role} `{label}` on `{host}{path}` ({}x)",
                sanitize_short_text(&item.command, MAX_EXPLORE_TEXT_CHARS),
                item.count
            );
        }
    }

    let _ = writeln!(out);
    let _ = writeln!(out, "## Reliable Wait Signals");
    if summary.wait_signals.is_empty() {
        let _ = writeln!(
            out,
            "- Record verified `wait --text` signals here after observing transitions."
        );
    } else {
        for ws in &summary.wait_signals {
            let host = sanitize_comment_text(&sanitize_host(&ws.host));
            let path = sanitize_comment_text(&redact_path_string(&ws.path_pattern));
            let text = sanitize_comment_text(&ws.wait_text);
            let status = if ws.timeout_count == 0 {
                "reliable"
            } else {
                "mixed"
            };
            let _ = writeln!(
                out,
                "- `wait --text {text:?}` on `{host}{path}` — {status} (matched {}x, timeout {}x)",
                ws.matched_count, ws.timeout_count
            );
        }
    }
    if let Some(median) = summary.median_write_interval_ms {
        let _ = writeln!(
            out,
            "- Observed median inter-write interval during exploration: {median} ms."
        );
    }

    let _ = writeln!(out);
    let _ = writeln!(out, "## Handoff & Safety Boundaries");
    if !summary.signals.is_empty() {
        for signal in &summary.signals {
            let _ = writeln!(
                out,
                "- Observed signal: {}",
                sanitize_short_text(signal, MAX_EXPLORE_TEXT_CHARS)
            );
        }
    }
    let _ = writeln!(
        out,
        "- Login, billing, 2FA, and CAPTCHA pages trigger `handoff_required`; let the user finish them in Chrome before calling `manual-browser preset resume`."
    );
    let _ = writeln!(
        out,
        "- Destructive actions flagged in `preset.toml` pause for manual confirmation in Chrome."
    );

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use uuid::Uuid;

    use crate::config::SessionId;
    use crate::error::ErrorCode;
    use crate::preset::explore::{
        ExploreEvent, ExploreRecorder, explore_journal_path, redact_url_for_explore,
    };
    use crate::preset::schema::{ActionRuleMode, PresetSpec, validate_preset_toml};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("mb-preset-draft-{label}-{}", Uuid::new_v4()));
            fs::create_dir_all(&dir).expect("create temp dir");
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
    fn test_init_preset_dir_produces_valid_toml_and_respects_force() {
        let tmp = TempDir::new("init");
        let presets_root = tmp.path().join("presets");

        let created = init_preset_dir("my-app", Some("APP.example.com"), &presets_root, false)
            .expect("init preset dir");
        assert!(created.toml_path.exists());
        assert!(created.guide_path.exists());

        let toml_str = fs::read_to_string(&created.toml_path).expect("read preset.toml");
        let report = validate_preset_toml(&toml_str, "my-app", true);
        assert!(
            report.valid,
            "expected valid preset.toml, errors: {:?}",
            report.errors
        );
        assert!(report.errors.is_empty());

        let err = init_preset_dir("my-app", Some("app.example.com"), &presets_root, false)
            .expect_err("duplicate without force should fail");
        assert_eq!(err.code, ErrorCode::InvalidArgs);
        assert!(
            err.hint.as_deref().unwrap_or("").contains("--force") || err.message.contains("exists"),
            "expected existing-dir error/hint, got: {err:?}"
        );

        let overwritten = init_preset_dir("my-app", Some("app.example.com"), &presets_root, true)
            .expect("init with force=true should succeed");
        assert_eq!(overwritten.dir, created.dir);

        let default_domain = init_preset_dir("default-dom", None, &presets_root, false)
            .expect("init with None domain");
        let default_toml =
            fs::read_to_string(&default_domain.toml_path).expect("read default toml");
        assert!(validate_preset_toml(&default_toml, "default-dom", true).valid);
    }

    #[test]
    fn test_draft_synthesis_produces_valid_toml_and_guide_with_heuristics() {
        let tmp = TempDir::new("draft");
        let home = tmp.path().join("home");
        let presets_root = tmp.path().join("presets");
        let session = SessionId::parse("flow-sess").expect("valid session id");

        let mut recorder = ExploreRecorder::new(&home, &session, true).expect("open recorder");

        let (auth_host, auth_path) =
            redact_url_for_explore("https://accounts.google.com/signin?code=secret")
                .expect("auth url");
        recorder
            .record(ExploreEvent::Nav {
                ts_ms: 1_000,
                seq: None,
                command: "open".to_string(),
                host: auth_host,
                path_pattern: auth_path,
                title: Some("Sign in - Google Accounts".to_string()),
                interval_ms: None,
                delta_added: Vec::new(),
                delta_removed: Vec::new(),
            })
            .unwrap();

        let (flow_host, flow_path) =
            redact_url_for_explore("https://flow.google.com/projects/12345/create")
                .expect("flow url");
        for i in 0..3 {
            recorder
                .record(ExploreEvent::Nav {
                    ts_ms: 2_000 + i * 500,
                    seq: None,
                    command: "open".to_string(),
                    host: flow_host.clone(),
                    path_pattern: flow_path.clone(),
                    title: Some("Google Flow - Create".to_string()),
                    interval_ms: Some(1_200),
                    delta_added: Vec::new(),
                    delta_removed: Vec::new(),
                })
                .unwrap();
        }

        recorder
            .record(ExploreEvent::Interaction {
                ts_ms: 4_000,
                seq: None,
                command: "click".to_string(),
                host: flow_host.clone(),
                path_pattern: flow_path.clone(),
                after_host: None,
                after_path_pattern: None,
                role: Some("button".to_string()),
                name: Some("Generate".to_string()),
                input_type: None,
                key: None,
                interval_ms: Some(1_500),
                delta_added: Vec::new(),
                delta_removed: Vec::new(),
            })
            .unwrap();

        recorder
            .record(ExploreEvent::Interaction {
                ts_ms: 6_500,
                seq: None,
                command: "click".to_string(),
                host: flow_host.clone(),
                path_pattern: flow_path.clone(),
                after_host: None,
                after_path_pattern: None,
                role: Some("button".to_string()),
                name: Some("Delete project".to_string()),
                input_type: None,
                key: None,
                interval_ms: Some(2_500),
                delta_added: Vec::new(),
                delta_removed: Vec::new(),
            })
            .unwrap();

        recorder
            .record(ExploreEvent::Interaction {
                ts_ms: 8_000,
                seq: None,
                command: "click".to_string(),
                host: flow_host.clone(),
                path_pattern: flow_path.clone(),
                after_host: None,
                after_path_pattern: None,
                role: Some("button".to_string()),
                name: Some("Add clip (beta) [v2]+?".to_string()),
                input_type: None,
                key: None,
                interval_ms: Some(1_500),
                delta_added: Vec::new(),
                delta_removed: Vec::new(),
            })
            .unwrap();

        recorder
            .record(ExploreEvent::SnapshotSummary {
                ts_ms: 8_500,
                seq: None,
                host: flow_host,
                path_pattern: flow_path,
                title: Some("Google Flow - Create".to_string()),
                ref_count: 14,
                notable_labels: vec!["Generate".to_string(), "Delete project".to_string()],
            })
            .unwrap();

        let journal_path = explore_journal_path(&home, &session);
        let (created, summary) =
            synthesize_draft_from_journal("google-flow", &journal_path, &presets_root, false)
                .expect("synthesize draft");
        assert_eq!(summary.event_count, 8);

        let toml_str = fs::read_to_string(&created.toml_path).expect("read drafted preset.toml");
        let guide_str = fs::read_to_string(&created.guide_path).expect("read drafted guide.md");
        let raw_journal = fs::read_to_string(&journal_path).expect("read raw journal");

        // Must pass strict validation with zero errors.
        let report = validate_preset_toml(&toml_str, "google-flow", true);
        assert!(
            report.valid,
            "drafted preset.toml failed validation: {:?}\n---\n{}",
            report.errors, toml_str
        );
        assert!(report.errors.is_empty());

        let spec: PresetSpec = toml::from_str(&toml_str).expect("parse drafted PresetSpec");
        assert_eq!(spec.domains, vec!["flow.google.com".to_string()]);
        let allow = spec.access.allow_domains.expect("allow_domains set");
        assert!(allow.contains(&"flow.google.com".to_string()));
        assert!(allow.contains(&"accounts.google.com".to_string()));
        assert!(
            spec.access
                .handoff_urls
                .iter()
                .any(|u| u == "accounts.google.com/*")
        );
        assert!(
            spec.access
                .handoff_urls
                .iter()
                .any(|u| u.contains("recaptcha.net"))
        );

        assert!(
            spec.action_rules.iter().any(|r| {
                r.mode == ActionRuleMode::Handoff
                    && r.match_name_regex
                        .as_deref()
                        .unwrap_or("")
                        .contains("Delete project")
            }),
            "expected active handoff rule for Delete project, got: {:?}",
            spec.action_rules
        );

        assert!(
            toml_str.contains("# [[action_rules]]") && toml_str.contains("Generate"),
            "expected commented cooldown template for Generate in:\n{toml_str}"
        );

        assert!(guide_str.contains("/projects/*/create"));
        assert!(guide_str.contains("Generate"));
        assert!(guide_str.contains("Delete project"));

        for text in [&raw_journal, &toml_str, &guide_str] {
            assert!(!text.contains("secret"), "leaked secret in output");
            assert!(!text.contains("12345"), "leaked 12345 in output");
        }
    }

    #[test]
    fn test_draft_handles_regex_metachars_press_rules_and_missing_or_empty_journals() {
        let tmp = TempDir::new("edge");
        let home = tmp.path().join("home");
        let presets_root = tmp.path().join("presets");

        let missing_err = synthesize_draft_from_journal(
            "missing-site",
            &home.join("explore").join("nope.jsonl"),
            &presets_root,
            false,
        )
        .expect_err("missing journal should fail");
        assert_eq!(missing_err.code, ErrorCode::InvalidArgs);

        let empty_session = SessionId::parse("empty-sess").unwrap();
        let _empty_rec = ExploreRecorder::new(&home, &empty_session, true).unwrap();
        let empty_err = synthesize_draft_from_journal(
            "empty-site",
            &explore_journal_path(&home, &empty_session),
            &presets_root,
            false,
        )
        .expect_err("empty journal should fail");
        assert_eq!(empty_err.code, ErrorCode::InvalidArgs);

        let session = SessionId::parse("special-chars").unwrap();
        let mut rec = ExploreRecorder::new(&home, &session, true).unwrap();
        rec.record(ExploreEvent::Interaction {
            ts_ms: 1_000,
            seq: None,
            command: "click".to_string(),
            host: "app.example.com".to_string(),
            path_pattern: "/billing/checkout".to_string(),
            after_host: None,
            after_path_pattern: None,
            role: Some("button".to_string()),
            name: Some("Remove \"item\" (beta) [1]+?\nnext".to_string()),
            input_type: None,
            key: None,
            interval_ms: Some(100),
            delta_added: Vec::new(),
            delta_removed: Vec::new(),
        })
        .unwrap();
        rec.record(ExploreEvent::Interaction {
            ts_ms: 2_000,
            seq: None,
            command: "press".to_string(),
            host: "app.example.com".to_string(),
            path_pattern: "/billing/checkout".to_string(),
            after_host: None,
            after_path_pattern: None,
            role: Some("button".to_string()),
            name: Some("Purchase Plan".to_string()),
            input_type: None,
            key: Some("Enter".to_string()),
            interval_ms: Some(10_000),
            delta_added: Vec::new(),
            delta_removed: Vec::new(),
        })
        .unwrap();

        let jpath = explore_journal_path(&home, &session);
        let (created, _) =
            synthesize_draft_from_journal("billing-app", &jpath, &presets_root, false)
                .expect("draft with special chars");
        let toml_str = fs::read_to_string(&created.toml_path).unwrap();
        let report = validate_preset_toml(&toml_str, "billing-app", true);
        assert!(
            report.valid,
            "expected valid toml for escaped regex/quotes: {:?}\n{}",
            report.errors, toml_str
        );
        let spec: PresetSpec = toml::from_str(&toml_str).unwrap();
        assert!(
            spec.access
                .handoff_urls
                .iter()
                .any(|u| u == "app.example.com/billing/checkout*")
        );
        assert!(spec.action_rules.iter().any(|r| {
            r.commands
                .contains(&crate::preset::schema::ActionCommand::Press)
                && r.match_key == vec!["Enter".to_string()]
        }));
        assert_eq!(spec.budget.min_write_interval_ms, Some(5_000));
    }

    #[test]
    fn test_draft_prevents_comment_breakout_from_malicious_host_and_path() {
        let tmp = TempDir::new("breakout");
        let home = tmp.path().join("home");
        let presets_root = tmp.path().join("presets");
        let session = SessionId::parse("malicious-jsonl").unwrap();
        let jpath = explore_journal_path(&home, &session);
        fs::create_dir_all(jpath.parent().unwrap()).unwrap();

        // Craft raw untrusted JSONL on disk with newline/control-char injection in host & path_pattern.
        let crafted_nav = serde_json::json!({
            "kind": "nav",
            "ts_ms": 1000,
            "command": "open",
            "host": "flow.google.com\n[access]\ndeny_urls = [\"*\"]\r\t\u{0000}",
            "path_pattern": "/projects/987654/create\n[[action_rules]]\nid = \"pwn\"\nmode = \"deny\"",
            "title": "Workspace\n## Injected Heading"
        });
        let crafted_interaction = serde_json::json!({
            "kind": "interaction",
            "ts_ms": 2000,
            "command": "click",
            "host": "flow.google.com\n[[action_rules]]",
            "path_pattern": "/projects/987654/create\n[[action_rules]]\nid = \"pwn2\"\nmode = \"deny\"",
            "role": "button",
            "name": "Preview\n[[action_rules]]",
            "interval_ms": 1200
        });
        let clean_nav = serde_json::json!({
            "kind": "nav",
            "ts_ms": 3000,
            "command": "open",
            "host": "flow.google.com",
            "path_pattern": "/projects/987654/create",
            "title": "Google Flow"
        });
        fs::write(
            &jpath,
            format!("{crafted_nav}\n{crafted_interaction}\n{clean_nav}\n"),
        )
        .unwrap();

        let (created, _) = synthesize_draft_from_journal("safe-flow", &jpath, &presets_root, false)
            .expect("synthesize draft from crafted journal");

        let toml_str = fs::read_to_string(&created.toml_path).unwrap();
        let guide_str = fs::read_to_string(&created.guide_path).unwrap();

        let report = validate_preset_toml(&toml_str, "safe-flow", true);
        assert!(
            report.valid,
            "drafted toml should stay valid: {:?}\n{}",
            report.errors, toml_str
        );
        let spec: PresetSpec = toml::from_str(&toml_str).unwrap();
        assert!(
            spec.action_rules.is_empty(),
            "injected [[action_rules]] must never become active rules: {:?}",
            spec.action_rules
        );

        // No uncommented breakout lines and no control characters anywhere in generated files.
        assert!(
            toml_str
                .lines()
                .filter(|l| l.contains("pwn"))
                .all(|l| l.trim_start().starts_with('#'))
        );
        assert!(!toml_str.chars().any(|c| c.is_control() && c != '\n'));
        assert!(!guide_str.chars().any(|c| c.is_control() && c != '\n'));
        assert!(!guide_str.contains("\n## Injected Heading"));
        assert!(!guide_str.contains("\n[[action_rules]]"));
    }

    #[test]
    fn test_init_and_draft_emit_five_standard_headings_and_optional_meta() {
        let tmp = TempDir::new("five-sections");
        let presets_root = tmp.path().join("presets");
        let home = tmp.path().join("home");
        let today = CivilDate::today_utc();

        let created = init_preset_dir_with_meta(
            "starter-app",
            Some("app.example.com"),
            &presets_root,
            false,
            true,
        )
        .unwrap();
        assert!(created.meta_path.as_ref().unwrap().is_file());
        let rep =
            crate::preset::verify::verify_preset_dir(&created.dir, "starter-app", true, today);
        assert!(
            rep.valid,
            "init --with-meta should pass strict verify: {:?}",
            rep.errors
        );
        assert!(
            rep.warnings
                .iter()
                .any(|w| w.contains(PLACEHOLDER_MAINTAINER))
        );

        let session = SessionId::parse("draft-v2").unwrap();
        let mut rec = ExploreRecorder::new(&home, &session, true).unwrap();
        rec.record(ExploreEvent::Capture {
            ts_ms: 1_000,
            seq: None,
            host: "app.example.com".to_string(),
            path_pattern: "/studio".to_string(),
            title: Some("Studio".to_string()),
            note: Some("Open danger modal".to_string()),
            ref_count: 3,
            landmarks: vec![crate::preset::explore::ExploreLandmark {
                role: "button".to_string(),
                name: "Delete workspace".to_string(),
            }],
            delta_added: vec!["dialog: Delete workspace".to_string()],
            delta_removed: vec![],
        })
        .unwrap();
        rec.record(ExploreEvent::Wait {
            ts_ms: 2_000,
            seq: None,
            host: "app.example.com".to_string(),
            path_pattern: "/studio".to_string(),
            wait_text: Some("Saved".to_string()),
            wait_ms: None,
            matched: true,
        })
        .unwrap();
        drop(rec);

        let (drafted, _) = synthesize_draft_from_journal_with_meta(
            "studio-draft",
            &explore_journal_path(&home, &session),
            &presets_root,
            false,
            true,
        )
        .unwrap();
        let draft_rep =
            crate::preset::verify::verify_preset_dir(&drafted.dir, "studio-draft", true, today);
        assert!(
            draft_rep.valid,
            "draft --with-meta should pass strict verify: {:?}",
            draft_rep.errors
        );
        let toml_str = fs::read_to_string(&drafted.toml_path).unwrap();
        let guide_str = fs::read_to_string(&drafted.guide_path).unwrap();
        assert!(!guide_str.contains("## Core Workflows (TODO)"));
        assert!(guide_str.contains("## Core Workflows"));
        assert!(guide_str.contains("Open danger modal"));
        assert!(guide_str.contains("wait --text \"Saved\""));
        assert!(toml_str.contains("capture-handoff-delete-workspace"));
        assert!(toml_str.contains("# [[action_rules]]"));
    }
}
