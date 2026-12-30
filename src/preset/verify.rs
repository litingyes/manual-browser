use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::preset::lint::{LintContext, LintFinding, LintSeverity, lint_preset_dir};
use crate::preset::matcher::host_matches_pattern;
use crate::preset::meta::{
    CivilDate, GUIDE_FILE_NAME, MAX_PACKAGE_BYTES, META_FILE_NAME, PRESET_FILE_NAME,
    PresetMetaSpec, SOURCE_METADATA_FILE, is_allowed_package_file, max_bytes_for_package_file,
    validate_meta_toml,
};
use crate::preset::policy::{
    LiveAxElement, LiveTextSignalHit, LiveUrlSignalHit, audit_text_signals, audit_url_signals,
    rule_matches_live_element,
};
use crate::preset::schema::{ActionCommand, CompiledPreset, validate_preset_toml};

pub const MAX_EXPECTED_RULE_MATCHES: usize = 5;
pub const MAX_RULE_SAMPLES: usize = 5;
pub const MIN_STRICT_SECTION_CHARS: usize = 10;

pub const STANDARD_GUIDE_HEADINGS: &[&str] = &[
    "Entrypoints & Routes",
    "Core Workflows",
    "Interactive Landmarks & Pitfalls",
    "Reliable Wait Signals",
    "Handoff & Safety Boundaries",
];

pub const REQUIRED_STRICT_HEADINGS: &[&str] = &["Core Workflows", "Handoff & Safety Boundaries"];

/// Combined static verification report for a preset directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyReport {
    pub name: String,
    pub dir: String,
    pub strict: bool,
    pub valid: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub lint_findings: Vec<LintFinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<PresetMetaSpec>,
    pub guide_headings: Vec<String>,
    pub guide_lines: usize,
    pub total_bytes: usize,
}

/// Live audit result for a single `[[action_rules]]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveRuleAudit {
    pub id: String,
    pub mode: String,
    pub commands: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub match_key: Vec<String>,
    pub url_matches: bool,
    pub match_count: usize,
    pub status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<LiveAxElement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Non-mutating live page audit report returned by `preset verify --live`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveAuditReport {
    pub preset: String,
    pub main_url: String,
    pub host: String,
    pub domain_match: bool,
    pub allow_domains_ok: bool,
    pub url_signals: Vec<LiveUrlSignalHit>,
    pub text_signals: Vec<LiveTextSignalHit>,
    pub action_rules: Vec<LiveRuleAudit>,
    pub warnings: Vec<String>,
}

/// Parses `## <heading>` sections from markdown while ignoring headings inside fenced code blocks.
pub fn parse_guide_h2_sections(content: &str) -> BTreeMap<String, String> {
    let mut sections: BTreeMap<String, String> = BTreeMap::new();
    let mut current_heading: Option<String> = None;
    let mut in_fence = false;

    for line in content.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            if let Some(ref heading) = current_heading {
                let buf = sections.entry(heading.clone()).or_default();
                buf.push_str(line);
                buf.push('\n');
            }
            continue;
        }
        if !in_fence {
            if let Some(rest) = line.strip_prefix("## ") {
                let title = rest.trim().to_ascii_lowercase();
                if !title.is_empty() {
                    current_heading = Some(title.clone());
                    sections.entry(title).or_default();
                    continue;
                }
            } else if line.starts_with("# ") {
                current_heading = None;
                continue;
            }
        }
        if let Some(ref heading) = current_heading {
            let buf = sections.entry(heading.clone()).or_default();
            buf.push_str(line);
            buf.push('\n');
        }
    }

    sections
}

fn non_whitespace_chars_excluding_html_comments(raw: &str) -> usize {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 4..].find("-->") {
            rest = &rest[start + 4 + end + 3..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out.chars().filter(|c| !c.is_whitespace()).count()
}

/// Verifies package structure, file limits, symlinks, schema, optional/required `meta.toml`,
/// `guide.md` headings, and privacy/security lint rules for `dir`.
pub fn verify_preset_dir(
    dir: &Path,
    expected_name: &str,
    strict: bool,
    today: CivilDate,
) -> VerifyReport {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut lint_findings = Vec::new();
    let mut meta_spec = None;
    let mut guide_headings = Vec::new();
    let mut guide_lines = 0usize;
    let mut total_bytes = 0usize;

    let dir_meta = match fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(err) => {
            errors.push(format!(
                "cannot stat preset directory {}: {err}",
                dir.display()
            ));
            return VerifyReport {
                name: expected_name.to_string(),
                dir: dir.display().to_string(),
                strict,
                valid: false,
                errors,
                warnings,
                lint_findings,
                meta: None,
                guide_headings,
                guide_lines,
                total_bytes,
            };
        }
    };

    if dir_meta.file_type().is_symlink() {
        errors.push(format!(
            "preset directory {} must not be a symlink",
            dir.display()
        ));
        return VerifyReport {
            name: expected_name.to_string(),
            dir: dir.display().to_string(),
            strict,
            valid: false,
            errors,
            warnings,
            lint_findings,
            meta: None,
            guide_headings,
            guide_lines,
            total_bytes,
        };
    }

    if !dir_meta.is_dir() {
        errors.push(format!("preset path {} is not a directory", dir.display()));
        return VerifyReport {
            name: expected_name.to_string(),
            dir: dir.display().to_string(),
            strict,
            valid: false,
            errors,
            warnings,
            lint_findings,
            meta: None,
            guide_headings,
            guide_lines,
            total_bytes,
        };
    }

    let mut present_files: HashSet<String> = HashSet::new();
    match fs::read_dir(dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let file_name = entry.file_name().to_string_lossy().into_owned();
                let entry_path = entry.path();
                let emeta = match fs::symlink_metadata(&entry_path) {
                    Ok(m) => m,
                    Err(err) => {
                        errors.push(format!("cannot stat {file_name}: {err}"));
                        continue;
                    }
                };

                if emeta.file_type().is_symlink() {
                    errors.push(format!(
                        "symlinks are forbidden in preset package: {file_name}"
                    ));
                    continue;
                }
                if emeta.is_dir() {
                    errors.push(format!(
                        "subdirectories are forbidden in preset package: {file_name}"
                    ));
                    continue;
                }
                if file_name == SOURCE_METADATA_FILE {
                    if strict {
                        errors.push(format!(
                            "{SOURCE_METADATA_FILE} is local provenance metadata and must not appear in community packages"
                        ));
                    }
                    continue;
                }
                if !is_allowed_package_file(&file_name) {
                    if strict {
                        errors.push(format!(
                            "disallowed file {file_name:?}; only {} are allowed",
                            crate::preset::meta::ALLOWED_PACKAGE_FILES.join(", ")
                        ));
                    } else {
                        warnings.push(format!(
                            "unexpected file {file_name:?} (not allowed in community packages)"
                        ));
                    }
                    continue;
                }

                let size = emeta.len() as usize;
                total_bytes = total_bytes.saturating_add(size);
                if let Some(cap) = max_bytes_for_package_file(&file_name) {
                    if size > cap {
                        errors.push(format!(
                            "{file_name} exceeds maximum size of {cap} bytes (got {size} bytes)"
                        ));
                    }
                }
                present_files.insert(file_name);
            }
        }
        Err(err) => errors.push(format!(
            "failed to read preset directory {}: {err}",
            dir.display()
        )),
    }

    if total_bytes > MAX_PACKAGE_BYTES {
        errors.push(format!(
            "total preset package size {total_bytes} bytes exceeds maximum {MAX_PACKAGE_BYTES} bytes"
        ));
    }

    let has_guide = present_files.contains(GUIDE_FILE_NAME);
    if !present_files.contains(PRESET_FILE_NAME) {
        errors.push(format!("missing required {PRESET_FILE_NAME}"));
    } else {
        match read_utf8_file(&dir.join(PRESET_FILE_NAME)) {
            Ok(raw) => {
                let rep = validate_preset_toml(&raw, expected_name, has_guide);
                errors.extend(rep.errors);
                warnings.extend(rep.warnings);
            }
            Err(msg) => errors.push(msg),
        }
    }

    // `guide.md` verification
    if !has_guide {
        if strict {
            errors.push(format!(
                "missing required {GUIDE_FILE_NAME} in --strict mode"
            ));
        }
    } else {
        match read_utf8_file(&dir.join(GUIDE_FILE_NAME)) {
            Ok(content) => {
                guide_lines = content.lines().count();
                if content.trim().is_empty() {
                    if strict {
                        errors.push(format!("{GUIDE_FILE_NAME} must not be empty"));
                    } else {
                        warnings.push(format!("{GUIDE_FILE_NAME} is empty"));
                    }
                }
                let sections = parse_guide_h2_sections(&content);
                for heading in STANDARD_GUIDE_HEADINGS {
                    let key = heading.to_ascii_lowercase();
                    if sections.contains_key(&key) {
                        guide_headings.push((*heading).to_string());
                    }
                }
                if strict {
                    for req in REQUIRED_STRICT_HEADINGS {
                        let key = req.to_ascii_lowercase();
                        match sections.get(&key) {
                            None => errors.push(format!(
                                "{GUIDE_FILE_NAME} missing required section '## {req}'"
                            )),
                            Some(body)
                                if non_whitespace_chars_excluding_html_comments(body)
                                    < MIN_STRICT_SECTION_CHARS =>
                            {
                                errors.push(format!(
                                    "{GUIDE_FILE_NAME} section '## {req}' must have at least {MIN_STRICT_SECTION_CHARS} non-whitespace characters"
                                ));
                            }
                            Some(_) => {}
                        }
                    }
                    for heading in STANDARD_GUIDE_HEADINGS {
                        if REQUIRED_STRICT_HEADINGS.contains(heading) {
                            continue;
                        }
                        if !sections.contains_key(&heading.to_ascii_lowercase()) {
                            warnings.push(format!(
                                "{GUIDE_FILE_NAME} recommended section '## {heading}' is missing"
                            ));
                        }
                    }
                }
            }
            Err(msg) => errors.push(msg),
        }
    }

    // `meta.toml` verification
    if !present_files.contains(META_FILE_NAME) {
        if strict {
            errors.push(format!(
                "missing required {META_FILE_NAME} in --strict mode"
            ));
        }
    } else {
        match read_utf8_file(&dir.join(META_FILE_NAME)) {
            Ok(raw) => {
                let (parsed, rep) = validate_meta_toml(&raw, today);
                errors.extend(rep.errors);
                warnings.extend(rep.warnings);
                meta_spec = parsed;
            }
            Err(msg) => errors.push(msg),
        }
    }

    // Privacy & prompt-injection lint
    let ctx = if strict {
        LintContext::Strict
    } else {
        LintContext::Local
    };
    lint_findings.extend(lint_preset_dir(dir, ctx));
    for finding in &lint_findings {
        if finding.severity == LintSeverity::Error {
            errors.push(format!(
                "lint[{}] {} ({}): {}",
                finding.code, finding.file, finding.excerpt, finding.message
            ));
        } else {
            warnings.push(format!(
                "lint[{}] {} ({}): {}",
                finding.code, finding.file, finding.excerpt, finding.message
            ));
        }
    }

    VerifyReport {
        name: expected_name.to_string(),
        dir: dir.display().to_string(),
        strict,
        valid: errors.is_empty(),
        errors,
        warnings,
        lint_findings,
        meta: meta_spec,
        guide_headings,
        guide_lines,
        total_bytes,
    }
}

fn read_utf8_file(path: &Path) -> Result<String, String> {
    let bytes =
        fs::read(path).map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    String::from_utf8(bytes).map_err(|_| format!("{} is not valid UTF-8 text", path.display()))
}

/// Evaluates compiled preset domains, URL/text signals, and `[[action_rules]]` against a live page snapshot.
pub fn evaluate_live_audit(
    compiled: &CompiledPreset,
    main_url: &str,
    subframe_urls: &[String],
    main_ax_texts: &[String],
    subframe_ax_texts: &[String],
    elements: &[LiveAxElement],
) -> LiveAuditReport {
    let host = url::Url::parse(main_url.trim())
        .ok()
        .and_then(|u| u.host_str().map(|s| s.to_ascii_lowercase()))
        .unwrap_or_default();

    let domain_match = !host.is_empty()
        && compiled
            .domains
            .iter()
            .any(|pattern| host_matches_pattern(&host, pattern));
    let allow_domains_ok = main_url.trim().eq_ignore_ascii_case("about:blank")
        || (!host.is_empty()
            && compiled
                .allow_domains
                .iter()
                .any(|allowed| host_matches_pattern(&host, allowed)));

    let url_signals = audit_url_signals(compiled, main_url, subframe_urls);
    let text_signals = audit_text_signals(compiled, main_ax_texts, subframe_ax_texts);

    let mut warnings = Vec::new();
    let mut action_rules = Vec::with_capacity(compiled.action_rules.len());

    for rule in &compiled.action_rules {
        let mut url_matches = rule.match_url_glob.is_none();
        let mut match_count = 0usize;
        let mut samples = Vec::new();

        if let Some(glob) = &rule.match_url_glob {
            url_matches = crate::preset::matcher::canonicalize_url_for_glob(main_url)
                .ok()
                .is_some_and(|canon| crate::preset::matcher::url_glob_matches(&canon, glob));
        }

        if url_matches {
            for elem in elements {
                let (_, matched) =
                    rule_matches_live_element(rule, main_url, &elem.role, &elem.name);
                if matched {
                    match_count += 1;
                    if samples.len() < MAX_RULE_SAMPLES {
                        samples.push(elem.clone());
                    }
                }
            }
        }

        let status = if !url_matches {
            "rule_skipped_other_route"
        } else if match_count == 0 {
            "rule_unmatched_on_route"
        } else if match_count > MAX_EXPECTED_RULE_MATCHES {
            "rule_overbroad"
        } else {
            "rule_matched_ok"
        };

        let mut rule_warning = None;
        if status == "rule_overbroad" {
            let msg = format!(
                "action rule {:?} matched {match_count} elements (> {MAX_EXPECTED_RULE_MATCHES}); tighten match_role or match_name_regex",
                rule.id
            );
            warnings.push(msg.clone());
            rule_warning = Some(msg);
        } else if status == "rule_unmatched_on_route" {
            let msg = format!(
                "action rule {:?} matched 0 elements on current route; selector may be outdated or hidden in another view",
                rule.id
            );
            warnings.push(msg.clone());
            rule_warning = Some(msg);
        }

        if rule.commands.contains(&ActionCommand::Press)
            && rule.match_role.is_empty()
            && rule.match_url_glob.is_none()
        {
            let name_note = if rule.match_name_regex.is_some() {
                " (match_name_regex is set)"
            } else {
                " (no match_name_regex either)"
            };
            let msg = format!(
                "press rule {:?} omits both match_role and match_url_glob{name_note}; scope may be broad",
                rule.id
            );
            warnings.push(msg.clone());
            rule_warning = Some(match rule_warning {
                Some(prev) => format!("{prev}; {msg}"),
                None => msg,
            });
        }

        action_rules.push(LiveRuleAudit {
            id: rule.id.clone(),
            mode: rule.mode.as_str().to_string(),
            commands: rule
                .commands
                .iter()
                .map(|c| c.as_str().to_string())
                .collect(),
            match_key: rule.match_key.clone(),
            url_matches,
            match_count,
            status: status.to_string(),
            samples,
            warning: rule_warning,
        });
    }

    LiveAuditReport {
        preset: compiled.name.as_str().to_string(),
        main_url: main_url.to_string(),
        host,
        domain_match,
        allow_domains_ok,
        url_signals,
        text_signals,
        action_rules,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset::schema::parse_and_compile_preset;
    use uuid::Uuid;

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "mb-preset-verify-{label}-{}",
                Uuid::new_v4().simple()
            ));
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

    fn base_preset_toml(name: &str) -> String {
        format!(
            r#"
schema_version = 1
name = "{name}"
domains = ["app.example.com"]
"#
        )
    }

    fn valid_meta_toml(maintainer: &str) -> String {
        format!(
            r#"
meta_version = 1
version = "0.1.0"
maintainers = ["{maintainer}"]
license = "MIT"
last_verified_at = "2026-12-30"
"#
        )
    }

    #[test]
    fn test_verify_strict_rejects_extra_files_symlinks_source_json_and_oversize() {
        let today = CivilDate::parse_yyyy_mm_dd("2026-12-30").unwrap();
        let tmp = TempDir::new("strict");
        let dir = tmp.path().join("demo");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(PRESET_FILE_NAME), base_preset_toml("demo")).unwrap();
        fs::write(
            dir.join(GUIDE_FILE_NAME),
            "# demo\n\n## Core Workflows\nOpen the workspace and click Export.\n\n## Handoff & Safety Boundaries\nPause on login and call preset resume.\n",
        )
        .unwrap();
        fs::write(dir.join(META_FILE_NAME), valid_meta_toml("octocat")).unwrap();

        let ok = verify_preset_dir(&dir, "demo", true, today);
        assert!(ok.valid, "errors: {:?}", ok.errors);

        // .source.json forbidden in strict
        fs::write(dir.join(SOURCE_METADATA_FILE), "{}").unwrap();
        let rep = verify_preset_dir(&dir, "demo", true, today);
        assert!(!rep.valid);
        assert!(rep.errors.iter().any(|e| e.contains(".source.json")));
        fs::remove_file(dir.join(SOURCE_METADATA_FILE)).unwrap();

        // Extra file + subdir forbidden in strict
        fs::write(dir.join("notes.txt"), "extra").unwrap();
        fs::create_dir_all(dir.join("sub")).unwrap();
        let rep = verify_preset_dir(&dir, "demo", true, today);
        assert!(!rep.valid);
        assert!(rep.errors.iter().any(|e| e.contains("notes.txt")));
        assert!(rep.errors.iter().any(|e| e.contains("subdirectories")));
        fs::remove_file(dir.join("notes.txt")).unwrap();
        fs::remove_dir(dir.join("sub")).unwrap();

        // Invalid UTF-8 rejected
        fs::write(dir.join(GUIDE_FILE_NAME), [0xff, 0xfe, 0xfd]).unwrap();
        assert!(!verify_preset_dir(&dir, "demo", true, today).valid);

        // Oversize guide rejected
        fs::write(dir.join(GUIDE_FILE_NAME), "x".repeat(129 * 1024)).unwrap();
        assert!(!verify_preset_dir(&dir, "demo", true, today).valid);

        #[cfg(unix)]
        {
            let link_dir = tmp.path().join("linked");
            std::os::unix::fs::symlink(&dir, &link_dir).unwrap();
            let rep = verify_preset_dir(&link_dir, "linked", false, today);
            assert!(!rep.valid);
            assert!(rep.errors.iter().any(|e| e.contains("symlink")));
        }
    }

    #[test]
    fn test_verify_guide_headings_ignores_fenced_code_blocks() {
        let today = CivilDate::parse_yyyy_mm_dd("2026-12-30").unwrap();
        let tmp = TempDir::new("headings");
        let dir = tmp.path().join("demo");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(PRESET_FILE_NAME), base_preset_toml("demo")).unwrap();
        fs::write(dir.join(META_FILE_NAME), valid_meta_toml("octocat")).unwrap();
        fs::write(
            dir.join(GUIDE_FILE_NAME),
            "# demo\n\n```markdown\n## Core Workflows\nfake heading inside fence\n```\n\n## Handoff & Safety Boundaries\nPause on login and run preset resume.\n",
        )
        .unwrap();

        let rep = verify_preset_dir(&dir, "demo", true, today);
        assert!(!rep.valid);
        assert!(rep.errors.iter().any(|e| e.contains("Core Workflows")));
    }

    #[test]
    fn test_verify_strict_requires_meta_and_warns_placeholder_maintainer() {
        let today = CivilDate::parse_yyyy_mm_dd("2026-12-30").unwrap();
        let tmp = TempDir::new("meta");
        let dir = tmp.path().join("demo");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(PRESET_FILE_NAME), base_preset_toml("demo")).unwrap();
        fs::write(
            dir.join(GUIDE_FILE_NAME),
            "# demo\n\n## Core Workflows\nOpen app and inspect list items.\n\n## Handoff & Safety Boundaries\nPause on login and call preset resume.\n",
        )
        .unwrap();

        let no_meta = verify_preset_dir(&dir, "demo", true, today);
        assert!(!no_meta.valid);
        assert!(no_meta.errors.iter().any(|e| e.contains("meta.toml")));

        fs::write(
            dir.join(META_FILE_NAME),
            valid_meta_toml(crate::preset::meta::PLACEHOLDER_MAINTAINER),
        )
        .unwrap();
        let with_placeholder = verify_preset_dir(&dir, "demo", true, today);
        assert!(with_placeholder.valid);
        assert!(
            with_placeholder
                .warnings
                .iter()
                .any(|w| w.contains("your-github-handle"))
        );
    }

    #[test]
    fn test_evaluate_live_audit_diagnostics() {
        let toml = r#"
schema_version = 1
name = "live-demo"
domains = ["app.example.com"]

[[action_rules]]
id = "ok-export"
match_role = ["button"]
match_name_regex = "(?i)^export$"
mode = "cooldown"
min_interval_secs = 10

[[action_rules]]
id = "broad-btn"
match_role = ["button"]
mode = "handoff"

[[action_rules]]
id = "missing-btn"
match_role = ["button"]
match_name_regex = "(?i)^never-here$"
match_url_glob = "app.example.com/dashboard*"
mode = "deny"

[[action_rules]]
id = "other-route"
match_role = ["button"]
match_url_glob = "app.example.com/settings*"
mode = "deny"

[[action_rules]]
id = "broad-press"
commands = ["press"]
match_key = ["Enter"]
mode = "handoff"
"#;
        let (compiled, _) = parse_and_compile_preset(toml, "live-demo", true).unwrap();
        let elements: Vec<LiveAxElement> = vec![
            LiveAxElement {
                role: "button".to_string(),
                name: "Export".to_string(),
            },
            LiveAxElement {
                role: "button".to_string(),
                name: "Save 1".to_string(),
            },
            LiveAxElement {
                role: "button".to_string(),
                name: "Save 2".to_string(),
            },
            LiveAxElement {
                role: "button".to_string(),
                name: "Save 3".to_string(),
            },
            LiveAxElement {
                role: "button".to_string(),
                name: "Save 4".to_string(),
            },
            LiveAxElement {
                role: "button".to_string(),
                name: "Save 5".to_string(),
            },
        ];

        let report = evaluate_live_audit(
            &compiled,
            "https://app.example.com/dashboard",
            &[],
            &[],
            &[],
            &elements,
        );
        assert!(report.domain_match);
        assert!(report.allow_domains_ok);

        let by_id = |id: &str| report.action_rules.iter().find(|r| r.id == id).unwrap();
        assert_eq!(by_id("ok-export").status, "rule_matched_ok");
        assert_eq!(by_id("ok-export").match_count, 1);
        assert_eq!(by_id("broad-btn").status, "rule_overbroad");
        assert_eq!(by_id("broad-btn").match_count, 6);
        assert_eq!(by_id("missing-btn").status, "rule_unmatched_on_route");
        assert_eq!(by_id("other-route").status, "rule_skipped_other_route");
        assert!(
            by_id("broad-press")
                .warning
                .as_deref()
                .unwrap_or("")
                .contains("omits both match_role and match_url_glob")
        );
        assert_eq!(by_id("broad-press").match_key, vec!["Enter"]);
    }
}
