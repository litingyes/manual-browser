use std::collections::HashSet;
use std::fmt;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::config::PacePreset;
use crate::error::{AppError, ErrorCode};
use crate::preset::matcher::{
    extract_host_from_glob, host_matches_pattern, normalize_host_pattern, normalize_url_glob,
};

const REGEX_SIZE_LIMIT_BYTES: usize = 1 << 20;

/// Validated site preset identifier matching `^[a-z0-9][a-z0-9_-]{0,63}$`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PresetName(String);

impl PresetName {
    /// Parses and validates a preset name (`^[a-z0-9][a-z0-9_-]{0,63}$`).
    pub fn parse(raw: &str) -> Result<Self, AppError> {
        if !is_valid_slug(raw) {
            return Err(AppError::new(
                ErrorCode::PresetInvalid,
                format!("invalid preset name {raw:?}: must match ^[a-z0-9][a-z0-9_-]{{0,63}}$"),
            )
            .with_hint(
                "Use 1-64 lowercase ASCII letters, digits, '_' or '-', starting with [a-z0-9].",
            ));
        }
        Ok(Self(raw.to_string()))
    }

    /// Returns the underlying preset name slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PresetName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for PresetName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

fn is_valid_slug(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Raw `preset.toml` specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetSpec {
    pub schema_version: u32,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub domains: Vec<String>,
    #[serde(default)]
    pub default_pace: Option<PacePreset>,
    #[serde(default)]
    pub access: AccessConfig,
    #[serde(default)]
    pub budget: BudgetConfig,
    #[serde(default)]
    pub action_rules: Vec<ActionRule>,
}

/// Domain, URL, and cross-frame handoff access rules.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessConfig {
    #[serde(default)]
    pub allow_domains: Option<Vec<String>>,
    #[serde(default)]
    pub deny_urls: Vec<String>,
    #[serde(default)]
    pub handoff_urls: Vec<String>,
    #[serde(default)]
    pub handoff_text_patterns: Vec<String>,
    #[serde(default)]
    pub handoff_text_regex: Vec<String>,
}

/// Behavior when `min_write_interval_ms` has not yet elapsed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MinIntervalBehavior {
    #[default]
    Sleep,
    Reject,
}

/// Rolling write budget configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetConfig {
    #[serde(default)]
    pub min_write_interval_ms: Option<u64>,
    #[serde(default)]
    pub on_min_interval: MinIntervalBehavior,
    #[serde(default)]
    pub max_writes_per_minute: Option<u32>,
    #[serde(default)]
    pub max_writes_per_hour: Option<u32>,
    #[serde(default)]
    pub max_writes_per_session: Option<u32>,
    #[serde(default = "default_persist_windows")]
    pub persist_windows: bool,
}

impl Default for BudgetConfig {
    fn default() -> Self {
        Self {
            min_write_interval_ms: None,
            on_min_interval: MinIntervalBehavior::default(),
            max_writes_per_minute: None,
            max_writes_per_hour: None,
            max_writes_per_session: None,
            persist_windows: true,
        }
    }
}

fn default_persist_windows() -> bool {
    true
}

/// Supported write commands for `[[action_rules]]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionCommand {
    Click,
    Dblclick,
    Hover,
    Fill,
    Type,
    Press,
}

impl ActionCommand {
    /// Returns the lowercase wire name of this command.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::Dblclick => "dblclick",
            Self::Hover => "hover",
            Self::Fill => "fill",
            Self::Type => "type",
            Self::Press => "press",
        }
    }
}

/// Enforcement mode for a matched action rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionRuleMode {
    Cooldown,
    Handoff,
    Deny,
}

impl ActionRuleMode {
    /// Returns the lowercase string representation of this rule mode.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Cooldown => "cooldown",
            Self::Handoff => "handoff",
            Self::Deny => "deny",
        }
    }
}

/// Declarative rule matching AX-tree key actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionRule {
    pub id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_action_commands")]
    pub commands: Vec<ActionCommand>,
    #[serde(default)]
    pub match_role: Vec<String>,
    #[serde(default)]
    pub match_name_regex: Option<String>,
    #[serde(default)]
    pub match_key: Vec<String>,
    #[serde(default)]
    pub match_url_glob: Option<String>,
    pub mode: ActionRuleMode,
    #[serde(default)]
    pub min_interval_secs: Option<u64>,
    #[serde(default)]
    pub max_per_hour: Option<u32>,
    #[serde(default)]
    pub max_per_session: Option<u32>,
    #[serde(default)]
    pub message: Option<String>,
}

fn default_action_commands() -> Vec<ActionCommand> {
    vec![ActionCommand::Click, ActionCommand::Dblclick]
}

/// Validated and regex-compiled preset ready for runtime enforcement.
#[derive(Debug, Clone)]
pub struct CompiledPreset {
    pub name: PresetName,
    pub description: String,
    pub domains: Vec<String>,
    pub default_pace: Option<PacePreset>,
    pub allow_domains: Vec<String>,
    pub deny_urls: Vec<String>,
    pub handoff_urls: Vec<String>,
    pub handoff_text_patterns: Vec<String>,
    pub handoff_text_regex: Vec<Regex>,
    pub budget: BudgetConfig,
    pub action_rules: Vec<CompiledActionRule>,
    pub spec: PresetSpec,
}

/// Validated and compiled `[[action_rules]]` entry.
#[derive(Debug, Clone)]
pub struct CompiledActionRule {
    pub id: String,
    pub description: String,
    pub commands: Vec<ActionCommand>,
    pub match_role: Vec<String>,
    pub match_name_regex: Option<Regex>,
    pub match_key: Vec<String>,
    pub match_url_glob: Option<String>,
    pub mode: ActionRuleMode,
    pub min_interval_secs: Option<u64>,
    pub max_per_hour: Option<u32>,
    pub max_per_session: Option<u32>,
    pub message: Option<String>,
}

/// Static validation result returned by `preset validate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationReport {
    pub valid: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// Parses, validates, and compiles a `preset.toml` string against `expected_dir_name`.
pub fn parse_and_compile_preset(
    toml_str: &str,
    expected_dir_name: &str,
    has_guide: bool,
) -> Result<(CompiledPreset, ValidationReport), AppError> {
    let (compiled, report) = compile_preset_inner(toml_str, expected_dir_name, has_guide);
    match compiled {
        Some(preset) if report.valid => Ok((preset, report)),
        _ => Err(
            AppError::new(ErrorCode::PresetInvalid, report.errors.join("; ")).with_details(
                serde_json::json!({
                    "errors": report.errors,
                    "warnings": report.warnings,
                }),
            ),
        ),
    }
}

/// Validates a `preset.toml` string and returns a structured report without failing on errors.
pub fn validate_preset_toml(
    toml_str: &str,
    expected_dir_name: &str,
    has_guide: bool,
) -> ValidationReport {
    compile_preset_inner(toml_str, expected_dir_name, has_guide).1
}

fn compile_preset_inner(
    toml_str: &str,
    expected_dir_name: &str,
    has_guide: bool,
) -> (Option<CompiledPreset>, ValidationReport) {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if !has_guide {
        warnings.push("missing guide.md; consider adding an agent playbook".to_string());
    }

    let spec: PresetSpec = match toml::from_str(toml_str) {
        Ok(spec) => spec,
        Err(err) => {
            errors.push(format!("TOML parse error: {err}"));
            return (
                None,
                ValidationReport {
                    valid: false,
                    errors,
                    warnings,
                },
            );
        }
    };

    if spec.schema_version != 1 {
        errors.push(format!(
            "unsupported schema_version {}; expected 1",
            spec.schema_version
        ));
    }

    let parsed_name = match PresetName::parse(&spec.name) {
        Ok(name) => Some(name),
        Err(err) => {
            errors.push(err.message);
            None
        }
    };

    if spec.name != expected_dir_name {
        errors.push(format!(
            "preset name {:?} must match parent directory name {:?}",
            spec.name, expected_dir_name
        ));
    }

    if spec.domains.is_empty() {
        errors.push("domains must be non-empty".to_string());
    }

    let mut normalized_domains = Vec::with_capacity(spec.domains.len());
    for raw_domain in &spec.domains {
        match normalize_host_pattern(raw_domain) {
            Ok(norm) => push_unique(&mut normalized_domains, norm),
            Err(err) => errors.push(err.message),
        }
    }

    let mut normalized_deny_urls = Vec::with_capacity(spec.access.deny_urls.len());
    for raw_glob in &spec.access.deny_urls {
        match normalize_url_glob(raw_glob) {
            Ok(norm) => normalized_deny_urls.push(norm),
            Err(err) => errors.push(format!("access.deny_urls: {}", err.message)),
        }
    }

    let mut normalized_handoff_urls = Vec::with_capacity(spec.access.handoff_urls.len());
    for raw_glob in &spec.access.handoff_urls {
        match normalize_url_glob(raw_glob) {
            Ok(norm) => normalized_handoff_urls.push(norm),
            Err(err) => errors.push(format!("access.handoff_urls: {}", err.message)),
        }
    }

    let allow_domains = match &spec.access.allow_domains {
        Some(explicit_allow) => {
            let mut normalized = Vec::with_capacity(explicit_allow.len());
            for raw_host in explicit_allow {
                match normalize_host_pattern(raw_host) {
                    Ok(norm) => push_unique(&mut normalized, norm),
                    Err(err) => errors.push(format!("access.allow_domains: {}", err.message)),
                }
            }
            for domain in &normalized_domains {
                if !domain_covered_by_allow_list(domain, &normalized) {
                    errors.push(format!(
                        "domain {domain:?} must be covered by access.allow_domains"
                    ));
                }
            }
            normalized
        }
        None => {
            let mut derived = normalized_domains.clone();
            for glob in &normalized_handoff_urls {
                if let Some(host) = extract_host_from_glob(glob) {
                    push_unique(&mut derived, host);
                }
            }
            derived
        }
    };

    let mut handoff_text_patterns = Vec::with_capacity(spec.access.handoff_text_patterns.len());
    for raw_pat in &spec.access.handoff_text_patterns {
        let trimmed = raw_pat.trim();
        if trimmed.is_empty() {
            errors.push("access.handoff_text_patterns entries cannot be empty".to_string());
        } else {
            handoff_text_patterns.push(trimmed.to_ascii_lowercase());
        }
    }

    let mut handoff_text_regex = Vec::with_capacity(spec.access.handoff_text_regex.len());
    for raw_re in &spec.access.handoff_text_regex {
        if raw_re.is_empty() {
            errors.push("access.handoff_text_regex entries cannot be empty".to_string());
            continue;
        }
        match compile_limited_regex(raw_re, true) {
            Ok(re) => handoff_text_regex.push(re),
            Err(err) => errors.push(format!("access.handoff_text_regex {raw_re:?}: {err}")),
        }
    }

    let mut seen_rule_ids = HashSet::new();
    let mut compiled_rules = Vec::with_capacity(spec.action_rules.len());
    for (idx, rule) in spec.action_rules.iter().enumerate() {
        if !is_valid_slug(&rule.id) {
            errors.push(format!(
                "action_rules[{idx}].id {:?} must match ^[a-z0-9][a-z0-9_-]{{0,63}}$",
                rule.id
            ));
        } else if !seen_rule_ids.insert(rule.id.clone()) {
            errors.push(format!("duplicate action_rules id {:?}", rule.id));
        }

        if rule.commands.is_empty() {
            errors.push(format!(
                "action_rules[{:?}].commands must be non-empty",
                rule.id
            ));
        }

        let match_role: Vec<String> = rule
            .match_role
            .iter()
            .filter_map(|role| {
                let trimmed = role.trim();
                if trimmed.is_empty() {
                    errors.push(format!(
                        "action_rules[{:?}].match_role entries cannot be empty",
                        rule.id
                    ));
                    None
                } else {
                    Some(trimmed.to_ascii_lowercase())
                }
            })
            .collect();

        let match_key: Vec<String> = rule
            .match_key
            .iter()
            .filter_map(|key| {
                let trimmed = key.trim();
                if trimmed.is_empty() {
                    errors.push(format!(
                        "action_rules[{:?}].match_key entries cannot be empty",
                        rule.id
                    ));
                    None
                } else {
                    Some(trimmed.to_string())
                }
            })
            .collect();

        if rule.commands.contains(&ActionCommand::Press) && match_key.is_empty() {
            errors.push(format!(
                "action_rules[{:?}] includes \"press\" command so match_key must be non-empty",
                rule.id
            ));
        }

        let compiled_name_regex = match &rule.match_name_regex {
            Some(pat) if pat.is_empty() => {
                errors.push(format!(
                    "action_rules[{:?}].match_name_regex cannot be empty",
                    rule.id
                ));
                None
            }
            Some(pat) => match compile_limited_regex(pat, false) {
                Ok(re) => Some(re),
                Err(err) => {
                    errors.push(format!(
                        "action_rules[{:?}].match_name_regex: {err}",
                        rule.id
                    ));
                    None
                }
            },
            None => None,
        };

        let compiled_url_glob = match &rule.match_url_glob {
            Some(glob) => match normalize_url_glob(glob) {
                Ok(norm) => Some(norm),
                Err(err) => {
                    errors.push(format!(
                        "action_rules[{:?}].match_url_glob: {}",
                        rule.id, err.message
                    ));
                    None
                }
            },
            None => None,
        };

        let has_any_matcher = !match_role.is_empty()
            || rule
                .match_name_regex
                .as_ref()
                .is_some_and(|s| !s.is_empty())
            || !match_key.is_empty()
            || rule.match_url_glob.as_ref().is_some_and(|s| !s.is_empty());
        if !has_any_matcher {
            errors.push(format!(
                "action_rules[{:?}] must specify at least one matcher (match_role, match_name_regex, match_key, or match_url_glob)",
                rule.id
            ));
        }

        match rule.mode {
            ActionRuleMode::Cooldown => {
                let has_positive_limit = rule.min_interval_secs.is_some_and(|v| v > 0)
                    || rule.max_per_hour.is_some_and(|v| v > 0)
                    || rule.max_per_session.is_some_and(|v| v > 0);
                if !has_positive_limit {
                    errors.push(format!(
                        "action_rules[{:?}] with mode = \"cooldown\" requires at least one of min_interval_secs, max_per_hour, or max_per_session > 0",
                        rule.id
                    ));
                }
            }
            ActionRuleMode::Handoff | ActionRuleMode::Deny => {
                if rule.min_interval_secs.is_some()
                    || rule.max_per_hour.is_some()
                    || rule.max_per_session.is_some()
                {
                    errors.push(format!(
                        "action_rules[{:?}] with mode = {:?} forbids min_interval_secs, max_per_hour, and max_per_session",
                        rule.id,
                        rule.mode.as_str()
                    ));
                }
            }
        }

        compiled_rules.push(CompiledActionRule {
            id: rule.id.clone(),
            description: rule.description.clone(),
            commands: rule.commands.clone(),
            match_role,
            match_name_regex: compiled_name_regex,
            match_key,
            match_url_glob: compiled_url_glob,
            mode: rule.mode,
            min_interval_secs: rule.min_interval_secs,
            max_per_hour: rule.max_per_hour,
            max_per_session: rule.max_per_session,
            message: rule.message.clone(),
        });
    }

    let valid = errors.is_empty();
    let compiled = if valid {
        parsed_name.map(|name| CompiledPreset {
            name,
            description: spec.description.clone(),
            domains: normalized_domains,
            default_pace: spec.default_pace,
            allow_domains,
            deny_urls: normalized_deny_urls,
            handoff_urls: normalized_handoff_urls,
            handoff_text_patterns,
            handoff_text_regex,
            budget: spec.budget.clone(),
            action_rules: compiled_rules,
            spec,
        })
    } else {
        None
    };

    (
        compiled,
        ValidationReport {
            valid,
            errors,
            warnings,
        },
    )
}

fn compile_limited_regex(pattern: &str, case_insensitive: bool) -> Result<Regex, regex::Error> {
    let mut builder = RegexBuilder::new(pattern);
    builder.size_limit(REGEX_SIZE_LIMIT_BYTES);
    if case_insensitive {
        builder.case_insensitive(true);
    }
    builder.build()
}

fn domain_covered_by_allow_list(domain: &str, allow_domains: &[String]) -> bool {
    allow_domains.iter().any(|allowed| {
        if allowed == domain {
            return true;
        }
        if let Some(sub) = domain.strip_prefix("*.") {
            allowed.starts_with("*.") && host_matches_pattern(sub, allowed)
        } else {
            host_matches_pattern(domain, allowed)
        }
    })
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn test_preset_name_validation() {
        assert_eq!(
            PresetName::parse("google-flow").unwrap().as_str(),
            "google-flow"
        );
        assert_eq!(PresetName::parse("a0_b-1").unwrap().as_str(), "a0_b-1");
        let max_len = "a".repeat(64);
        assert_eq!(PresetName::parse(&max_len).unwrap().as_str(), max_len);

        for invalid in ["", "Google", "../escape", "-bad", "_bad", &"x".repeat(65)] {
            let err = PresetName::parse(invalid).unwrap_err();
            assert_eq!(
                err.code,
                ErrorCode::PresetInvalid,
                "expected PresetInvalid for {invalid:?}"
            );
        }
    }

    #[test]
    fn test_valid_preset_compiles_and_defaults_allow_domains() {
        let toml = r#"
schema_version = 1
name = "google-flow"
description = "Google Flow workflow"
domains = ["FLOW.google.com"]
default_pace = "careful"

[access]
deny_urls = ["*/account/delete*"]
handoff_urls = ["accounts.google.com/*", "*/signin*", "*.recaptcha.net/*"]
handoff_text_patterns = ["Verify you are human"]

[budget]
min_write_interval_ms = 1200
max_writes_per_minute = 20

[[action_rules]]
id = "generate-video"
commands = ["click", "dblclick"]
match_role = ["Button"]
match_name_regex = "(?i)(generate|生成)"
match_url_glob = "flow.google.com/*"
mode = "cooldown"
min_interval_secs = 120
max_per_hour = 10
max_per_session = 5
message = "Wait between generations"
"#;

        let (compiled, report) = parse_and_compile_preset(toml, "google-flow", false).unwrap();
        assert!(report.valid);
        assert!(report.errors.is_empty());
        assert_eq!(report.warnings.len(), 1);
        assert!(report.warnings[0].contains("guide.md"));

        assert_eq!(compiled.domains, vec!["flow.google.com"]);
        assert_eq!(
            compiled.allow_domains,
            vec!["flow.google.com", "accounts.google.com"]
        );
        assert_eq!(compiled.default_pace, Some(PacePreset::Careful));
        assert!(compiled.budget.persist_windows);
        assert_eq!(compiled.action_rules.len(), 1);
        assert_eq!(compiled.action_rules[0].match_role, vec!["button"]);
    }

    #[test]
    fn test_validation_rejects_invalid_rules_and_oversized_regex() {
        // 1. schema_version != 1
        let bad_ver = r#"
schema_version = 2
name = "test"
domains = ["example.com"]
"#;
        let rep = validate_preset_toml(bad_ver, "test", true);
        assert!(!rep.valid);

        // 2. unknown TOML keys
        let unknown_key = r#"
schema_version = 1
name = "test"
domains = ["example.com"]
extra_field = 42
"#;
        assert!(!validate_preset_toml(unknown_key, "test", true).valid);

        // 3. name != expected_dir_name
        let mismatch_name = r#"
schema_version = 1
name = "other"
domains = ["example.com"]
"#;
        assert!(!validate_preset_toml(mismatch_name, "test", true).valid);

        // 4. explicit allow_domains missing an entry from domains
        let missing_allow = r#"
schema_version = 1
name = "test"
domains = ["flow.example.com", "labs.example.com"]
[access]
allow_domains = ["flow.example.com"]
"#;
        assert!(!validate_preset_toml(missing_allow, "test", true).valid);

        // 5. http:// prefix in deny_urls / handoff_urls / match_url_glob
        for bad_url in [
            r#"
schema_version = 1
name = "test"
domains = ["example.com"]
[access]
deny_urls = ["https://example.com/delete"]
"#,
            r#"
schema_version = 1
name = "test"
domains = ["example.com"]
[access]
handoff_urls = ["http://accounts.example.com/*"]
"#,
            r#"
schema_version = 1
name = "test"
domains = ["example.com"]
[[action_rules]]
id = "r1"
match_role = ["button"]
match_url_glob = "https://example.com/*"
mode = "deny"
"#,
        ] {
            assert!(
                !validate_preset_toml(bad_url, "test", true).valid,
                "should reject scheme prefix in {bad_url}"
            );
        }

        // 6. duplicate action_rules[*].id
        let dup_ids = r#"
schema_version = 1
name = "test"
domains = ["example.com"]
[[action_rules]]
id = "dup"
match_role = ["button"]
mode = "deny"
[[action_rules]]
id = "dup"
match_role = ["link"]
mode = "deny"
"#;
        assert!(!validate_preset_toml(dup_ids, "test", true).valid);

        // 7. press with empty match_key
        let press_no_key = r#"
schema_version = 1
name = "test"
domains = ["example.com"]
[[action_rules]]
id = "enter-submit"
commands = ["press"]
match_role = ["textbox"]
mode = "handoff"
"#;
        assert!(!validate_preset_toml(press_no_key, "test", true).valid);

        // 8. mode = "cooldown" with zero limits
        let cooldown_zero = r#"
schema_version = 1
name = "test"
domains = ["example.com"]
[[action_rules]]
id = "cool"
match_role = ["button"]
mode = "cooldown"
min_interval_secs = 0
"#;
        assert!(!validate_preset_toml(cooldown_zero, "test", true).valid);

        // 9. mode = "deny" / "handoff" with min_interval_secs
        for bad_mode in ["deny", "handoff"] {
            let toml = format!(
                r#"
schema_version = 1
name = "test"
domains = ["example.com"]
[[action_rules]]
id = "r1"
match_role = ["button"]
mode = "{bad_mode}"
min_interval_secs = 10
"#
            );
            assert!(!validate_preset_toml(&toml, "test", true).valid);
        }

        // 10. rule with zero matchers
        let no_matchers = r#"
schema_version = 1
name = "test"
domains = ["example.com"]
[[action_rules]]
id = "r1"
mode = "deny"
"#;
        assert!(!validate_preset_toml(no_matchers, "test", true).valid);

        // 11. regex exceeding 1 << 20 compiled size limit
        let big_regex = r#"
schema_version = 1
name = "test"
domains = ["example.com"]
[[action_rules]]
id = "r1"
match_role = ["button"]
match_name_regex = "(a|b){1000}{1000}"
mode = "deny"
"#;
        let rep = validate_preset_toml(big_regex, "test", true);
        assert!(!rep.valid);
        assert!(
            rep.errors.iter().any(|e| e.contains("size limit")),
            "expected regex size limit error, got {:?}",
            rep.errors
        );

        // 12. explicit allow_domains wildcard covering domain succeeds
        let wildcard_allow = r#"
schema_version = 1
name = "test"
domains = ["flow.example.com"]
[access]
allow_domains = ["*.example.com"]
"#;
        assert!(validate_preset_toml(wildcard_allow, "test", true).valid);
    }
}
