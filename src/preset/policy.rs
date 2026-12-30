use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::config::ConnectionMode;
use crate::error::{AppError, ErrorCode};
use crate::preset::ledger::{LedgerCheckOutcome, PresetLedger};
use crate::preset::loader::LoadedPresetHandle;
use crate::preset::matcher::{
    canonicalize_url_for_glob, host_matches_pattern, is_allowed_navigation_scheme, url_glob_matches,
};
use crate::preset::schema::{
    ActionCommand, ActionRuleMode, BudgetConfig, CompiledActionRule, CompiledPreset,
    MinIntervalBehavior,
};

const MAX_MIN_INTERVAL_SLEEP_MS: u64 = 5_000;
const MAX_TARGET_NAME_CHARS: usize = 120;

/// How a preset was bound to the current browser session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PresetBinding {
    Explicit,
    Auto,
}

impl PresetBinding {
    /// Returns the lowercase wire name of this binding mode.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::Auto => "auto",
        }
    }
}

/// Signal category that triggered a manual handoff state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HandoffTriggerKind {
    Url,
    Text,
    Redirect,
    Action,
}

impl HandoffTriggerKind {
    /// Returns the lowercase wire name of this trigger kind.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Url => "url",
            Self::Text => "text",
            Self::Redirect => "redirect",
            Self::Action => "action",
        }
    }
}

/// Persisted or in-memory snapshot describing why automation is paused for manual user action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffState {
    pub trigger_kind: HandoffTriggerKind,
    pub rule_id: Option<String>,
    pub matched_pattern: Option<String>,
    pub target_id: Option<String>,
    pub url: String,
    pub target_name: Option<String>,
    pub detected_at_ms: u64,
}

/// Command category decoupled from daemon transport types for handoff gating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardedCommandKind {
    Inspection,
    Cleanup,
    Resume,
    TabSwitchOrMutate,
    Wait,
    Navigation,
    Write,
}

/// Normalized target metadata evaluated against `[[action_rules]]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionTarget<'a> {
    pub command: ActionCommand,
    pub current_url: &'a str,
    pub ref_id: Option<&'a str>,
    pub role: Option<&'a str>,
    pub name: Option<&'a str>,
    pub key: Option<&'a str>,
}

/// Pre-flight policy outcome for a write command.
#[derive(Debug, Clone)]
pub enum PolicyDecision {
    Allow {
        matched_cooldown_rule_ids: Vec<String>,
    },
    SleepThenAllow {
        wait: Duration,
        matched_cooldown_rule_ids: Vec<String>,
    },
    Blocked(AppError),
    RateLimited(AppError),
    Handoff {
        state: HandoffState,
        error: AppError,
    },
}

/// Pre-flight policy outcome for a navigation command.
#[derive(Debug, Clone)]
pub enum NavPreDecision {
    Allow,
    NavigateThenHandoff { reason_pattern: String },
    Blocked(AppError),
}

/// Pure, synchronous session policy engine and handoff state machine for an active site preset.
#[derive(Debug, Clone)]
pub struct PresetSessionState {
    handle: LoadedPresetHandle,
    binding: PresetBinding,
    home: PathBuf,
    mode: ConnectionMode,
    ledger: PresetLedger,
    handoff_pending: Option<HandoffState>,
    session_writes: u64,
    session_rule_counts: HashMap<String, u64>,
}

impl PresetSessionState {
    /// Initializes session policy state scoped to `(home, mode)`.
    pub fn new(
        handle: LoadedPresetHandle,
        binding: PresetBinding,
        home: &Path,
        mode: &ConnectionMode,
        handoff_pending: Option<HandoffState>,
    ) -> Self {
        let ledger = PresetLedger::new(
            home,
            handle.name(),
            mode,
            handle.compiled().budget.persist_windows,
        );
        Self {
            handle,
            binding,
            home: home.to_path_buf(),
            mode: mode.clone(),
            ledger,
            handoff_pending,
            session_writes: 0,
            session_rule_counts: HashMap::new(),
        }
    }

    /// Returns the loaded preset handle backing this session.
    pub fn handle(&self) -> &LoadedPresetHandle {
        &self.handle
    }

    /// Returns the active preset name.
    pub fn name(&self) -> &str {
        self.handle.name()
    }

    /// Returns how the preset was bound to this session.
    pub fn binding(&self) -> PresetBinding {
        self.binding
    }

    /// Upgrades an auto-matched preset binding to explicit without losing counters or handoff state.
    pub fn upgrade_to_explicit(&mut self) {
        self.binding = PresetBinding::Explicit;
    }

    /// Returns the active handoff state, if paused.
    pub fn handoff_pending(&self) -> Option<&HandoffState> {
        self.handoff_pending.as_ref()
    }

    /// Hot-reloads `preset.toml` if changed on disk while preserving session and rolling counters.
    pub fn reload_if_changed(&mut self) -> Result<bool, AppError> {
        let changed = self.handle.reload_if_changed()?;
        let persist_windows = self.handle.compiled().budget.persist_windows;
        self.ledger.rebind_persistence(
            &self.home,
            self.handle.name(),
            &self.mode,
            persist_windows,
        )?;
        Ok(changed)
    }

    /// Returns `true` only for command kinds permitted while a manual handoff is active.
    pub fn is_allowed_during_handoff(kind: GuardedCommandKind) -> bool {
        matches!(
            kind,
            GuardedCommandKind::Inspection
                | GuardedCommandKind::Cleanup
                | GuardedCommandKind::Resume
        )
    }

    /// Builds a structured `handoff_required` error when handoff is currently pending.
    pub fn handoff_error(&self) -> Option<AppError> {
        self.handoff_pending
            .as_ref()
            .map(|state| build_handoff_error(self.name(), state, None))
    }

    /// Evaluates whether navigating to `target_url` is allowed, denied, or should trigger handoff.
    pub fn evaluate_nav_pre(&self, target_url: &str) -> NavPreDecision {
        let compiled = self.handle.compiled();
        match classify_url_signal(compiled, target_url, true) {
            None => NavPreDecision::Allow,
            Some(UrlSignal::DenyUrl { pattern, url }) => {
                NavPreDecision::Blocked(preset_blocked_error(
                    self.name(),
                    "deny_url",
                    Some(&pattern),
                    &url,
                    format!(
                        "preset '{}' blocks navigation to {:?} (matched deny_urls {:?})",
                        self.name(),
                        url,
                        pattern
                    ),
                ))
            }
            Some(UrlSignal::DisallowedScheme { url }) => {
                NavPreDecision::Blocked(preset_blocked_error(
                    self.name(),
                    "disallowed_scheme",
                    None,
                    &url,
                    format!(
                        "preset '{}' blocks navigation to {:?}: only http, https, and about:blank are allowed",
                        self.name(),
                        url
                    ),
                ))
            }
            Some(UrlSignal::DomainNotAllowed { host, url }) => {
                NavPreDecision::Blocked(preset_blocked_error(
                    self.name(),
                    "domain_not_allowed",
                    Some(&host),
                    &url,
                    format!(
                        "preset '{}' blocks navigation to host {:?} outside access.allow_domains",
                        self.name(),
                        host
                    ),
                ))
            }
            Some(UrlSignal::HandoffUrl { pattern, .. }) => NavPreDecision::NavigateThenHandoff {
                reason_pattern: pattern,
            },
        }
    }

    /// Scans frame/tab URLs and AX texts for handoff signals, latching `handoff_pending` when hit.
    ///
    /// Never clears an existing `handoff_pending` state; only [`Self::try_resume`] can clear it.
    pub fn evaluate_page_signals(
        &mut self,
        urls: &[String],
        ax_texts: &[String],
        target_id: Option<&str>,
        main_url: &str,
        now_ms: u64,
        strict_domain_check: bool,
    ) -> Option<(HandoffState, AppError)> {
        let compiled = self.handle.compiled();
        let (state, error) = scan_page_signals(
            self.name(),
            compiled,
            urls,
            ax_texts,
            target_id,
            main_url,
            now_ms,
            strict_domain_check,
        )?;
        if let Some(existing) = self.handoff_pending.clone() {
            let err = build_handoff_error(self.name(), &existing, None);
            return Some((existing, err));
        }
        self.handoff_pending = Some(state.clone());
        Some((state, error))
    }

    /// Evaluates action rules, session caps, and rolling ledger limits without consuming quota.
    pub fn evaluate_write_pre(
        &self,
        now_ms: u64,
        req_timeout_ms: u64,
        target: Option<&ActionTarget<'_>>,
    ) -> Result<PolicyDecision, AppError> {
        if let Some(state) = &self.handoff_pending {
            return Ok(PolicyDecision::Handoff {
                state: state.clone(),
                error: build_handoff_error(self.name(), state, None),
            });
        }

        let compiled = self.handle.compiled();
        let mut matched_cooldown_rules: Vec<&CompiledActionRule> = Vec::new();
        let mut matched_handoff: Option<&CompiledActionRule> = None;
        let mut matched_deny: Option<&CompiledActionRule> = None;

        if let Some(action_target) = target {
            let canonical_url = canonicalize_url_for_glob(action_target.current_url).ok();
            for rule in &compiled.action_rules {
                if rule_matches_target(rule, action_target, canonical_url.as_deref()) {
                    match rule.mode {
                        ActionRuleMode::Deny => {
                            if matched_deny.is_none() {
                                matched_deny = Some(rule);
                            }
                        }
                        ActionRuleMode::Handoff => {
                            if matched_handoff.is_none() {
                                matched_handoff = Some(rule);
                            }
                        }
                        ActionRuleMode::Cooldown => {
                            matched_cooldown_rules.push(rule);
                        }
                    }
                }
            }

            if let Some(rule) = matched_deny {
                let message = non_empty_message(rule.message.as_deref()).unwrap_or_else(|| {
                    format!(
                        "preset '{}' denies {:?} by action rule '{}'",
                        self.name(),
                        action_target.command.as_str(),
                        rule.id
                    )
                });
                return Ok(PolicyDecision::Blocked(
                    AppError::new(ErrorCode::PresetBlocked, message)
                        .with_hint(
                            "This action is explicitly denied by the active site preset's [[action_rules]].",
                        )
                        .with_details(serde_json::json!({
                            "preset": self.name(),
                            "rule_id": rule.id,
                            "mode": rule.mode.as_str(),
                            "command": action_target.command.as_str(),
                            "url": action_target.current_url,
                            "ref_id": action_target.ref_id,
                        })),
                ));
            }

            if let Some(rule) = matched_handoff {
                let matched_pattern = rule
                    .match_name_regex
                    .as_ref()
                    .map(|re| re.as_str().to_string())
                    .or_else(|| rule.match_url_glob.clone());
                let state = HandoffState {
                    trigger_kind: HandoffTriggerKind::Action,
                    rule_id: Some(rule.id.clone()),
                    matched_pattern,
                    target_id: None,
                    url: action_target.current_url.to_string(),
                    target_name: action_target.name.map(truncate_target_name),
                    detected_at_ms: now_ms,
                };
                let error = build_handoff_error(
                    self.name(),
                    &state,
                    non_empty_message(rule.message.as_deref()).as_deref(),
                );
                return Ok(PolicyDecision::Handoff { state, error });
            }
        }

        // Permanent session caps (rule or budget) cannot expire by waiting, so check them before rolling limits.
        for rule in &matched_cooldown_rules {
            if let Some(limit) = rule.max_per_session {
                let used = self.session_rule_counts.get(&rule.id).copied().unwrap_or(0);
                if used >= u64::from(limit) {
                    let message = non_empty_message(rule.message.as_deref()).unwrap_or_else(|| {
                        format!("action rule '{}' exceeded session limit ({limit})", rule.id)
                    });
                    return Ok(PolicyDecision::RateLimited(rate_limited_error(
                        self.name(),
                        "rule_session",
                        Some(&rule.id),
                        None,
                        message,
                    )));
                }
            }
        }

        if let Some(limit) = compiled.budget.max_writes_per_session {
            if self.session_writes >= u64::from(limit) {
                return Ok(PolicyDecision::RateLimited(rate_limited_error(
                    self.name(),
                    "budget_per_session",
                    None,
                    None,
                    format!("write budget exceeded session limit ({limit})"),
                )));
            }
        }

        // Evaluate EVERY rolling limit independently (rule min_interval, rule hourly,
        // budget rpm, budget rph, and non-sleepable budget min_interval) and report
        // the longest retry_after_ms.
        let open_budget = BudgetConfig::default();
        let mut worst_rate_limit: Option<(String, Option<String>, u64, String)> = None;
        let mut record_rate_limit =
            |scope: String, rule_id: Option<String>, retry_after_ms: u64, message: String| {
                let replace = worst_rate_limit
                    .as_ref()
                    .is_none_or(|(_, _, prev_retry, _)| retry_after_ms > *prev_retry);
                if replace {
                    worst_rate_limit = Some((scope, rule_id, retry_after_ms, message));
                }
            };

        for rule in &matched_cooldown_rules {
            if rule.min_interval_secs.is_some_and(|secs| secs > 0) {
                let min_only = CompiledActionRule {
                    id: rule.id.clone(),
                    description: String::new(),
                    commands: Vec::new(),
                    match_role: Vec::new(),
                    match_name_regex: None,
                    match_key: Vec::new(),
                    match_url_glob: None,
                    mode: rule.mode,
                    min_interval_secs: rule.min_interval_secs,
                    max_per_hour: None,
                    max_per_session: None,
                    message: rule.message.clone(),
                };
                if let LedgerCheckOutcome::RateLimited {
                    scope,
                    rule_id,
                    retry_after_ms,
                    message,
                } = self
                    .ledger
                    .check_budget_and_rules(now_ms, &open_budget, &[&min_only])?
                {
                    record_rate_limit(
                        scope,
                        rule_id.or_else(|| Some(rule.id.clone())),
                        retry_after_ms,
                        message,
                    );
                }
            }

            if rule.max_per_hour.is_some() {
                let hourly_only = CompiledActionRule {
                    id: rule.id.clone(),
                    description: String::new(),
                    commands: Vec::new(),
                    match_role: Vec::new(),
                    match_name_regex: None,
                    match_key: Vec::new(),
                    match_url_glob: None,
                    mode: rule.mode,
                    min_interval_secs: None,
                    max_per_hour: rule.max_per_hour,
                    max_per_session: None,
                    message: rule.message.clone(),
                };
                if let LedgerCheckOutcome::RateLimited {
                    scope,
                    rule_id,
                    retry_after_ms,
                    message,
                } = self
                    .ledger
                    .check_budget_and_rules(now_ms, &open_budget, &[&hourly_only])?
                {
                    record_rate_limit(
                        scope,
                        rule_id.or_else(|| Some(rule.id.clone())),
                        retry_after_ms,
                        message,
                    );
                }
            }
        }

        if compiled.budget.max_writes_per_minute.is_some() {
            let rpm_only = BudgetConfig {
                max_writes_per_minute: compiled.budget.max_writes_per_minute,
                ..BudgetConfig::default()
            };
            if let LedgerCheckOutcome::RateLimited {
                scope,
                rule_id,
                retry_after_ms,
                message,
            } = self.ledger.check_budget_and_rules(now_ms, &rpm_only, &[])?
            {
                record_rate_limit(scope, rule_id, retry_after_ms, message);
            }
        }

        if compiled.budget.max_writes_per_hour.is_some() {
            let rph_only = BudgetConfig {
                max_writes_per_hour: compiled.budget.max_writes_per_hour,
                ..BudgetConfig::default()
            };
            if let LedgerCheckOutcome::RateLimited {
                scope,
                rule_id,
                retry_after_ms,
                message,
            } = self.ledger.check_budget_and_rules(now_ms, &rph_only, &[])?
            {
                record_rate_limit(scope, rule_id, retry_after_ms, message);
            }
        }

        let mut sleep_wait: Option<Duration> = None;
        if compiled
            .budget
            .min_write_interval_ms
            .is_some_and(|ms| ms > 0)
        {
            let min_interval_only = BudgetConfig {
                min_write_interval_ms: compiled.budget.min_write_interval_ms,
                on_min_interval: compiled.budget.on_min_interval,
                ..BudgetConfig::default()
            };
            match self
                .ledger
                .check_budget_and_rules(now_ms, &min_interval_only, &[])?
            {
                LedgerCheckOutcome::Allowed => {}
                LedgerCheckOutcome::RateLimited {
                    scope,
                    rule_id,
                    retry_after_ms,
                    message,
                } => {
                    record_rate_limit(scope, rule_id, retry_after_ms, message);
                }
                LedgerCheckOutcome::MinIntervalWait { remaining_ms } => {
                    let cap_ms = MAX_MIN_INTERVAL_SLEEP_MS.min(req_timeout_ms / 2);
                    if compiled.budget.on_min_interval == MinIntervalBehavior::Sleep
                        && remaining_ms <= cap_ms
                    {
                        sleep_wait = Some(Duration::from_millis(remaining_ms));
                    } else {
                        record_rate_limit(
                            "budget_min_interval".to_string(),
                            None,
                            remaining_ms,
                            format!(
                                "minimum write interval not elapsed; retry in {remaining_ms}ms"
                            ),
                        );
                    }
                }
            }
        }

        if let Some((scope, rule_id, retry_after_ms, message)) = worst_rate_limit {
            return Ok(PolicyDecision::RateLimited(rate_limited_error(
                self.name(),
                &scope,
                rule_id.as_deref(),
                Some(retry_after_ms),
                message,
            )));
        }

        let matched_cooldown_rule_ids: Vec<String> = matched_cooldown_rules
            .iter()
            .map(|rule| rule.id.clone())
            .collect();

        if let Some(wait) = sleep_wait {
            Ok(PolicyDecision::SleepThenAllow {
                wait,
                matched_cooldown_rule_ids,
            })
        } else {
            Ok(PolicyDecision::Allow {
                matched_cooldown_rule_ids,
            })
        }
    }

    /// Commits a permitted write to the rolling ledger and in-memory session counters.
    pub fn commit_write(
        &mut self,
        now_ms: u64,
        matched_cooldown_rule_ids: &[String],
    ) -> Result<(), AppError> {
        self.ledger
            .record_write(now_ms, matched_cooldown_rule_ids)?;
        self.session_writes = self.session_writes.saturating_add(1);
        let mut seen = HashSet::with_capacity(matched_cooldown_rule_ids.len());
        for rule_id in matched_cooldown_rule_ids {
            if seen.insert(rule_id.as_str()) {
                let count = self.session_rule_counts.entry(rule_id.clone()).or_insert(0);
                *count = count.saturating_add(1);
            }
        }
        Ok(())
    }

    /// Latches a manual handoff pause state.
    pub fn set_handoff(&mut self, state: HandoffState) {
        self.handoff_pending = Some(state);
    }

    /// Verifies one tab's real main URL strictly, subframe URLs non-strictly, and AX texts
    /// without mutating `handoff_pending`.
    pub fn check_resume_blocker(
        &self,
        target_id: Option<&str>,
        main_url: &str,
        subframe_urls: &[String],
        ax_texts: &[String],
    ) -> Option<AppError> {
        let compiled = self.handle.compiled();
        let trimmed_main = main_url.trim();
        let main_hit = (!trimmed_main.is_empty())
            .then(|| {
                scan_page_signals(
                    self.name(),
                    compiled,
                    &[trimmed_main.to_string()],
                    &[],
                    target_id,
                    trimmed_main,
                    0,
                    true,
                )
            })
            .flatten();
        let hit = main_hit.or_else(|| {
            scan_page_signals(
                self.name(),
                compiled,
                subframe_urls,
                ax_texts,
                target_id,
                trimmed_main,
                0,
                false,
            )
        })?;
        Some(build_resume_refused_error(
            self.name(),
            &hit.0,
            self.handoff_pending.as_ref(),
        ))
    }

    /// Clears `handoff_pending` without re-scanning after all live tabs have been verified clean.
    pub fn clear_handoff(&mut self) -> Option<HandoffState> {
        self.handoff_pending.take()
    }

    /// Verifies live URLs and AX texts across all tabs and clears `handoff_pending` only when clean.
    pub fn try_resume(
        &mut self,
        all_tab_urls: &[String],
        all_tab_ax_texts: &[String],
    ) -> Result<Option<HandoffState>, AppError> {
        let main_url = all_tab_urls.first().map(String::as_str).unwrap_or("");
        if let Some((blocking, _)) = scan_page_signals(
            self.name(),
            self.handle.compiled(),
            all_tab_urls,
            all_tab_ax_texts,
            None,
            main_url,
            0,
            true,
        ) {
            return Err(build_resume_refused_error(
                self.name(),
                &blocking,
                self.handoff_pending.as_ref(),
            ));
        }
        Ok(self.handoff_pending.take())
    }

    /// Serializes current preset binding, budget, handoff state, and rolling usage as JSON.
    pub fn status_json(&self, now_ms: u64) -> serde_json::Value {
        let compiled = self.handle.compiled();
        let usage = match self.ledger.read_usage(now_ms) {
            Ok(usage) => serde_json::json!({
                "writes_last_min": usage.writes_last_min,
                "writes_last_hour": usage.writes_last_hour,
                "writes_this_session": self.session_writes,
                "last_write_ms": usage.last_write_ms,
                "rule_last_ms": usage.rule_last_ms,
                "rule_last_hour": usage.rule_last_hour,
                "rule_this_session": self.session_rule_counts,
            }),
            Err(err) => serde_json::json!({
                "error": err.to_string(),
                "writes_this_session": self.session_writes,
                "rule_this_session": self.session_rule_counts,
            }),
        };

        serde_json::json!({
            "name": self.name(),
            "source": self.handle.source().as_str(),
            "binding": self.binding.as_str(),
            "dir": self.handle.dir().display().to_string(),
            "has_guide": self.handle.has_guide(),
            "domains": compiled.domains,
            "allow_domains": compiled.allow_domains,
            "default_pace": compiled.default_pace,
            "budget": {
                "min_write_interval_ms": compiled.budget.min_write_interval_ms,
                "on_min_interval": compiled.budget.on_min_interval,
                "max_writes_per_minute": compiled.budget.max_writes_per_minute,
                "max_writes_per_hour": compiled.budget.max_writes_per_hour,
                "max_writes_per_session": compiled.budget.max_writes_per_session,
                "persist_windows": compiled.budget.persist_windows,
            },
            "handoff_pending": self.handoff_pending,
            "usage": usage,
            "ledger_path": self.ledger.ledger_path().map(|p| p.display().to_string()),
        })
    }
}

enum UrlSignal {
    DenyUrl { pattern: String, url: String },
    DisallowedScheme { url: String },
    DomainNotAllowed { host: String, url: String },
    HandoffUrl { pattern: String, url: String },
}

impl UrlSignal {
    fn severity(&self) -> u8 {
        match self {
            Self::DenyUrl { .. } => 3,
            Self::DisallowedScheme { .. } | Self::DomainNotAllowed { .. } => 2,
            Self::HandoffUrl { .. } => 1,
        }
    }
}

fn classify_url_signal(
    compiled: &CompiledPreset,
    raw_url: &str,
    strict_domain_check: bool,
) -> Option<UrlSignal> {
    let trimmed = raw_url.trim();
    if trimmed.eq_ignore_ascii_case("about:blank") {
        return None;
    }
    if trimmed.is_empty() || !is_allowed_navigation_scheme(trimmed) {
        return strict_domain_check.then(|| UrlSignal::DisallowedScheme {
            url: trimmed.to_string(),
        });
    }

    let canonical = match canonicalize_url_for_glob(trimmed) {
        Ok(canonical) => canonical,
        Err(_) => {
            return strict_domain_check.then(|| UrlSignal::DisallowedScheme {
                url: trimmed.to_string(),
            });
        }
    };

    if let Some(pattern) = compiled
        .deny_urls
        .iter()
        .find(|glob| url_glob_matches(&canonical, glob))
    {
        return Some(UrlSignal::DenyUrl {
            pattern: pattern.clone(),
            url: trimmed.to_string(),
        });
    }

    if strict_domain_check {
        let host = Url::parse(trimmed)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string));
        match host {
            Some(host) => {
                if !compiled
                    .allow_domains
                    .iter()
                    .any(|allowed| host_matches_pattern(&host, allowed))
                {
                    return Some(UrlSignal::DomainNotAllowed {
                        host,
                        url: trimmed.to_string(),
                    });
                }
            }
            None => {
                return Some(UrlSignal::DisallowedScheme {
                    url: trimmed.to_string(),
                });
            }
        }
    }

    compiled
        .handoff_urls
        .iter()
        .find(|glob| url_glob_matches(&canonical, glob))
        .map(|pattern| UrlSignal::HandoffUrl {
            pattern: pattern.clone(),
            url: trimmed.to_string(),
        })
}

#[allow(clippy::too_many_arguments)]
fn scan_page_signals(
    preset_name: &str,
    compiled: &CompiledPreset,
    urls: &[String],
    ax_texts: &[String],
    target_id: Option<&str>,
    main_url: &str,
    now_ms: u64,
    strict_domain_check: bool,
) -> Option<(HandoffState, AppError)> {
    let mut strongest_url_signal: Option<UrlSignal> = None;
    for raw_url in urls {
        if let Some(signal) = classify_url_signal(compiled, raw_url, strict_domain_check) {
            let is_stronger = strongest_url_signal
                .as_ref()
                .is_none_or(|prev| signal.severity() > prev.severity());
            if is_stronger {
                let done = signal.severity() == 3;
                strongest_url_signal = Some(signal);
                if done {
                    break;
                }
            }
        }
    }

    if let Some(signal) = strongest_url_signal {
        let (trigger_kind, matched_pattern, url) = match signal {
            UrlSignal::DenyUrl { pattern, url } => (HandoffTriggerKind::Url, Some(pattern), url),
            UrlSignal::HandoffUrl { pattern, url } => (HandoffTriggerKind::Url, Some(pattern), url),
            UrlSignal::DisallowedScheme { url } => (HandoffTriggerKind::Redirect, None, url),
            UrlSignal::DomainNotAllowed { host, url } => {
                (HandoffTriggerKind::Redirect, Some(host), url)
            }
        };
        let state = HandoffState {
            trigger_kind,
            rule_id: None,
            matched_pattern,
            target_id: target_id.map(str::to_string),
            url,
            target_name: None,
            detected_at_ms: now_ms,
        };
        let error = build_handoff_error(preset_name, &state, None);
        return Some((state, error));
    }

    for raw_text in ax_texts {
        if raw_text.trim().is_empty() {
            continue;
        }
        let lowered = raw_text.to_lowercase();
        if let Some(pattern) = compiled
            .handoff_text_patterns
            .iter()
            .find(|pat| lowered.contains(pat.to_lowercase().as_str()))
        {
            let state = HandoffState {
                trigger_kind: HandoffTriggerKind::Text,
                rule_id: None,
                matched_pattern: Some(pattern.clone()),
                target_id: target_id.map(str::to_string),
                url: main_url.to_string(),
                target_name: Some(truncate_target_name(raw_text)),
                detected_at_ms: now_ms,
            };
            let error = build_handoff_error(preset_name, &state, None);
            return Some((state, error));
        }
        if let Some(re) = compiled
            .handoff_text_regex
            .iter()
            .find(|re| re.is_match(raw_text))
        {
            let state = HandoffState {
                trigger_kind: HandoffTriggerKind::Text,
                rule_id: None,
                matched_pattern: Some(re.as_str().to_string()),
                target_id: target_id.map(str::to_string),
                url: main_url.to_string(),
                target_name: Some(truncate_target_name(raw_text)),
                detected_at_ms: now_ms,
            };
            let error = build_handoff_error(preset_name, &state, None);
            return Some((state, error));
        }
    }

    None
}

fn rule_matches_target(
    rule: &CompiledActionRule,
    target: &ActionTarget<'_>,
    canonical_url: Option<&str>,
) -> bool {
    if !rule.commands.contains(&target.command) {
        return false;
    }

    if !rule.match_role.is_empty() {
        let Some(role) = target.role else {
            return false;
        };
        let norm_role = role.trim().to_ascii_lowercase();
        if !rule
            .match_role
            .iter()
            .any(|expected| expected == &norm_role)
        {
            return false;
        }
    }

    if let Some(re) = &rule.match_name_regex {
        let Some(name) = target.name else {
            return false;
        };
        if !re.is_match(name) {
            return false;
        }
    }

    if target.command == ActionCommand::Press && !rule.match_key.is_empty() {
        let Some(key) = target.key else {
            return false;
        };
        let trimmed_key = key.trim();
        if !rule
            .match_key
            .iter()
            .any(|expected| expected.eq_ignore_ascii_case(trimmed_key))
        {
            return false;
        }
    }

    if let Some(glob) = &rule.match_url_glob {
        let Some(url) = canonical_url else {
            return false;
        };
        if !url_glob_matches(url, glob) {
            return false;
        }
    }

    true
}

/// Non-short-circuiting URL policy hit reported by live preset verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveUrlSignalHit {
    pub scope: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    pub url: String,
}

/// Non-short-circuiting AX text handoff hit reported by live preset verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveTextSignalHit {
    pub scope: String,
    pub kind: String,
    pub pattern: String,
    pub sample: String,
}

/// Lightweight read-only AX element descriptor (`role`, `name` only — never `value`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveAxElement {
    pub role: String,
    pub name: String,
}

/// Collects every matching URL rule across the main frame (strict) and subframes/OOPIFs (non-strict).
pub fn audit_url_signals(
    compiled: &CompiledPreset,
    main_url: &str,
    subframe_urls: &[String],
) -> Vec<LiveUrlSignalHit> {
    let mut hits = Vec::new();
    if !main_url.trim().is_empty() {
        if let Some(sig) = classify_url_signal(compiled, main_url, true) {
            hits.push(url_signal_to_hit("main", sig));
        }
    }
    for sub in subframe_urls {
        if let Some(sig) = classify_url_signal(compiled, sub, false) {
            hits.push(url_signal_to_hit("subframe", sig));
        }
    }
    hits
}

fn url_signal_to_hit(scope: &str, signal: UrlSignal) -> LiveUrlSignalHit {
    match signal {
        UrlSignal::DenyUrl { pattern, url } => LiveUrlSignalHit {
            scope: scope.to_string(),
            kind: "deny_url".to_string(),
            pattern: Some(pattern),
            url,
        },
        UrlSignal::DisallowedScheme { url } => LiveUrlSignalHit {
            scope: scope.to_string(),
            kind: "disallowed_scheme".to_string(),
            pattern: None,
            url,
        },
        UrlSignal::DomainNotAllowed { host, url } => LiveUrlSignalHit {
            scope: scope.to_string(),
            kind: "domain_not_allowed".to_string(),
            pattern: Some(host),
            url,
        },
        UrlSignal::HandoffUrl { pattern, url } => LiveUrlSignalHit {
            scope: scope.to_string(),
            kind: "handoff_url".to_string(),
            pattern: Some(pattern),
            url,
        },
    }
}

/// Collects every matching `handoff_text_patterns` and `handoff_text_regex` hit across main and subframes.
pub fn audit_text_signals(
    compiled: &CompiledPreset,
    main_ax_texts: &[String],
    subframe_ax_texts: &[String],
) -> Vec<LiveTextSignalHit> {
    let mut hits = Vec::new();
    let mut seen = HashSet::new();
    for (scope, texts) in [("main", main_ax_texts), ("subframe", subframe_ax_texts)] {
        for raw_text in texts {
            if raw_text.trim().is_empty() {
                continue;
            }
            let lowered = raw_text.to_lowercase();
            for pat in &compiled.handoff_text_patterns {
                if lowered.contains(pat.to_lowercase().as_str()) {
                    let sample = truncate_target_name(raw_text);
                    let key = (scope, "literal", pat.clone(), sample.clone());
                    if seen.insert(key) {
                        hits.push(LiveTextSignalHit {
                            scope: scope.to_string(),
                            kind: "literal".to_string(),
                            pattern: pat.clone(),
                            sample,
                        });
                    }
                }
            }
            for re in &compiled.handoff_text_regex {
                if re.is_match(raw_text) {
                    let sample = truncate_target_name(raw_text);
                    let pat = re.as_str().to_string();
                    let key = (scope, "regex", pat.clone(), sample.clone());
                    if seen.insert(key) {
                        hits.push(LiveTextSignalHit {
                            scope: scope.to_string(),
                            kind: "regex".to_string(),
                            pattern: pat,
                            sample,
                        });
                    }
                }
            }
        }
    }
    hits
}

/// Evaluates an action rule against a live element without mutating state.
///
/// Returns `(url_matches, element_matches)`. `match_url_glob: None` yields `url_matches = true`.
/// For `press` rules, `match_key` is intentionally bypassed during live element discovery so
/// authors see which elements share the rule's role/name/URL scope.
pub fn rule_matches_live_element(
    rule: &CompiledActionRule,
    current_url: &str,
    role: &str,
    name: &str,
) -> (bool, bool) {
    let url_matches = match &rule.match_url_glob {
        None => true,
        Some(glob) => canonicalize_url_for_glob(current_url)
            .ok()
            .is_some_and(|canon| url_glob_matches(&canon, glob)),
    };
    if !url_matches {
        return (false, false);
    }

    if !rule.match_role.is_empty() {
        let norm_role = role.trim().to_ascii_lowercase();
        if !rule
            .match_role
            .iter()
            .any(|expected| expected == &norm_role)
        {
            return (true, false);
        }
    }

    if let Some(re) = &rule.match_name_regex {
        if !re.is_match(name) {
            return (true, false);
        }
    }

    (true, true)
}

fn non_empty_message(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn truncate_target_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= MAX_TARGET_NAME_CHARS {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(MAX_TARGET_NAME_CHARS).collect();
        out.push_str("...");
        out
    }
}

fn preset_blocked_error(
    preset_name: &str,
    reason: &str,
    matched: Option<&str>,
    url: &str,
    message: String,
) -> AppError {
    AppError::new(ErrorCode::PresetBlocked, message)
        .with_hint("Navigate only within the active site preset's allowed domains and URL rules.")
        .with_details(serde_json::json!({
            "preset": preset_name,
            "reason": reason,
            "matched": matched,
            "url": url,
        }))
}

fn rate_limited_error(
    preset_name: &str,
    scope: &str,
    rule_id: Option<&str>,
    retry_after_ms: Option<u64>,
    message: String,
) -> AppError {
    let hint = match retry_after_ms {
        Some(ms) => format!("Wait at least {ms}ms before retrying this write."),
        None => "Session limit reached for the active site preset.".to_string(),
    };
    AppError::new(ErrorCode::PresetRateLimited, message)
        .with_hint(hint)
        .with_details(serde_json::json!({
            "preset": preset_name,
            "scope": scope,
            "rule_id": rule_id,
            "retry_after_ms": retry_after_ms,
        }))
}

fn build_handoff_error(
    preset_name: &str,
    state: &HandoffState,
    custom_message: Option<&str>,
) -> AppError {
    let message = match non_empty_message(custom_message) {
        Some(msg) => msg,
        None => match (&state.rule_id, &state.matched_pattern) {
            (Some(rule_id), _) => {
                format!("preset '{preset_name}' requires manual handoff (action rule '{rule_id}')")
            }
            (None, Some(pattern)) => format!(
                "preset '{preset_name}' requires manual handoff ({} matched {:?})",
                state.trigger_kind.as_str(),
                pattern
            ),
            (None, None) => format!(
                "preset '{preset_name}' requires manual handoff ({} trigger at {:?})",
                state.trigger_kind.as_str(),
                state.url
            ),
        },
    };
    AppError::new(ErrorCode::HandoffRequired, message)
        .with_hint("Complete the step manually in Chrome, then run `manual-browser preset resume`.")
        .with_details(serde_json::json!({
            "preset": preset_name,
            "trigger_kind": state.trigger_kind,
            "rule_id": state.rule_id,
            "matched_pattern": state.matched_pattern,
            "target_id": state.target_id,
            "url": state.url,
            "target_name": state.target_name,
            "detected_at_ms": state.detected_at_ms,
        }))
}

fn build_resume_refused_error(
    preset_name: &str,
    blocking: &HandoffState,
    pending: Option<&HandoffState>,
) -> AppError {
    let detail = match &blocking.matched_pattern {
        Some(pattern) => format!(
            "{} signal {:?} still active at {:?}",
            blocking.trigger_kind.as_str(),
            pattern,
            blocking.url
        ),
        None => format!(
            "{} signal still active at {:?}",
            blocking.trigger_kind.as_str(),
            blocking.url
        ),
    };
    AppError::new(
        ErrorCode::HandoffRequired,
        format!("cannot resume preset '{preset_name}': {detail}"),
    )
    .with_hint("Resolve or close the blocking page/prompt in Chrome before retrying `manual-browser preset resume`.")
    .with_details(serde_json::json!({
        "preset": preset_name,
        "blocking": blocking,
        "pending_handoff": pending,
    }))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    use uuid::Uuid;

    use super::*;
    use crate::config::ConnectionMode;
    use crate::error::ErrorCode;
    use crate::preset::loader::{PresetSource, load_preset_from_dir};
    use crate::preset::schema::ActionCommand;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("mb-preset-policy-{label}-{}", Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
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

    fn make_session(
        tmp: &TempDir,
        name: &str,
        toml: &str,
        mode: ConnectionMode,
        handoff_pending: Option<HandoffState>,
    ) -> (PresetSessionState, PathBuf) {
        let home = tmp.path().join("home");
        let preset_dir = home.join("presets").join(name);
        fs::create_dir_all(&preset_dir).unwrap();
        let toml_path = preset_dir.join("preset.toml");
        fs::write(&toml_path, toml).unwrap();
        let handle = load_preset_from_dir(&preset_dir, PresetSource::User).unwrap();
        let state = PresetSessionState::new(
            handle,
            PresetBinding::Explicit,
            &home,
            &mode,
            handoff_pending,
        );
        (state, toml_path)
    }

    #[test]
    fn test_nav_pre_deny_vs_allow_vs_handoff_url() {
        let tmp = TempDir::new("nav-pre");
        let toml = r#"
schema_version = 1
name = "google-flow"
domains = ["flow.google.com"]

[access]
allow_domains = ["flow.google.com", "accounts.google.com"]
deny_urls = ["*/account/delete*", "accounts.google.com/signin/blocked*"]
handoff_urls = ["accounts.google.com/signin*", "*.recaptcha.net/*"]
"#;
        let (session, _) = make_session(&tmp, "google-flow", toml, ConnectionMode::Isolated, None);

        // deny_urls beats handoff_urls and allow_domains
        match session.evaluate_nav_pre("https://accounts.google.com/signin/blocked?x=1") {
            NavPreDecision::Blocked(err) => {
                assert_eq!(err.code, ErrorCode::PresetBlocked);
            }
            other => panic!("expected Blocked for deny_url beating handoff_url, got {other:?}"),
        }

        match session.evaluate_nav_pre("https://flow.google.com/account/delete") {
            NavPreDecision::Blocked(err) => assert_eq!(err.code, ErrorCode::PresetBlocked),
            other => panic!("expected Blocked for deny_url, got {other:?}"),
        }

        // non-http schemes blocked
        for bad in [
            "javascript:alert(1)",
            "data:text/html,hi",
            "file:///etc/passwd",
        ] {
            match session.evaluate_nav_pre(bad) {
                NavPreDecision::Blocked(err) => assert_eq!(err.code, ErrorCode::PresetBlocked),
                other => panic!("expected Blocked for scheme {bad}, got {other:?}"),
            }
        }

        // outside allow_domains blocked (even if matching handoff_urls)
        match session.evaluate_nav_pre("https://www.recaptcha.net/recaptcha/api2") {
            NavPreDecision::Blocked(err) => assert_eq!(err.code, ErrorCode::PresetBlocked),
            other => panic!("expected Blocked outside explicit allow_domains, got {other:?}"),
        }
        match session.evaluate_nav_pre("https://evil.example.com/landing") {
            NavPreDecision::Blocked(err) => assert_eq!(err.code, ErrorCode::PresetBlocked),
            other => panic!("expected Blocked outside allow_domains, got {other:?}"),
        }

        // handoff_urls inside allow_domains -> NavigateThenHandoff
        match session.evaluate_nav_pre("https://accounts.google.com/signin/v2/identifier") {
            NavPreDecision::NavigateThenHandoff { reason_pattern } => {
                assert_eq!(reason_pattern, "accounts.google.com/signin*");
            }
            other => panic!("expected NavigateThenHandoff, got {other:?}"),
        }

        // about:blank and allowed URL -> Allow
        assert!(matches!(
            session.evaluate_nav_pre("about:blank"),
            NavPreDecision::Allow
        ));
        assert!(matches!(
            session.evaluate_nav_pre("https://flow.google.com/project/123"),
            NavPreDecision::Allow
        ));
    }

    #[test]
    fn test_strictest_wins_action_rules_and_no_quota_burn_before_commit() {
        let tmp = TempDir::new("action-rules");
        let toml = r#"
schema_version = 1
name = "google-flow"
domains = ["flow.google.com"]

[[action_rules]]
id = "short-cooldown"
commands = ["click"]
match_role = ["button"]
match_name_regex = "(?i)generate"
match_url_glob = "flow.google.com/*"
mode = "cooldown"
min_interval_secs = 60
message = "short wait"

[[action_rules]]
id = "long-cooldown"
commands = ["click"]
match_role = ["button"]
match_name_regex = "(?i)generate"
match_url_glob = "flow.google.com/*"
mode = "cooldown"
min_interval_secs = 180
message = "long wait"

[[action_rules]]
id = "handoff-confirm"
commands = ["click"]
match_role = ["button"]
match_name_regex = "(?i)(generate confirm|publish)"
mode = "handoff"
message = "Confirm manually"

[[action_rules]]
id = "deny-publish"
commands = ["click"]
match_role = ["button"]
match_name_regex = "(?i)publish"
mode = "deny"
message = "Publishing is forbidden"

[[action_rules]]
id = "press-submit"
commands = ["press"]
match_key = ["Enter", "Meta+Enter"]
mode = "handoff"
message = "Confirm Enter press"
"#;
        let (mut session, _) =
            make_session(&tmp, "google-flow", toml, ConnectionMode::Isolated, None);
        let base_ms = 1_700_000_000_000u64;

        // Overlapping cooldown + handoff -> Handoff
        let confirm_target = ActionTarget {
            command: ActionCommand::Click,
            current_url: "https://flow.google.com/studio",
            ref_id: Some("@e1"),
            role: Some("Button"),
            name: Some("Generate Confirm"),
            key: None,
        };
        match session
            .evaluate_write_pre(base_ms, 30_000, Some(&confirm_target))
            .unwrap()
        {
            PolicyDecision::Handoff { state, error } => {
                assert_eq!(state.trigger_kind, HandoffTriggerKind::Action);
                assert_eq!(state.rule_id.as_deref(), Some("handoff-confirm"));
                assert_eq!(state.target_name.as_deref(), Some("Generate Confirm"));
                assert_eq!(error.code, ErrorCode::HandoffRequired);
                assert_eq!(error.message, "Confirm manually");
            }
            other => panic!("expected Handoff, got {other:?}"),
        }

        // Overlapping handoff + deny -> Blocked
        let publish_target = ActionTarget {
            command: ActionCommand::Click,
            current_url: "https://flow.google.com/studio",
            ref_id: Some("@e2"),
            role: Some("button"),
            name: Some("Publish now"),
            key: None,
        };
        match session
            .evaluate_write_pre(base_ms, 30_000, Some(&publish_target))
            .unwrap()
        {
            PolicyDecision::Blocked(err) => {
                assert_eq!(err.code, ErrorCode::PresetBlocked);
                assert_eq!(err.message, "Publishing is forbidden");
            }
            other => panic!("expected Blocked, got {other:?}"),
        }

        // Press matcher respects match_key AND commands
        let press_enter = ActionTarget {
            command: ActionCommand::Press,
            current_url: "https://flow.google.com/studio",
            ref_id: Some("@e3"),
            role: Some("textbox"),
            name: Some("Prompt"),
            key: Some("Enter"),
        };
        match session
            .evaluate_write_pre(base_ms, 30_000, Some(&press_enter))
            .unwrap()
        {
            PolicyDecision::Handoff { state, .. } => {
                assert_eq!(state.rule_id.as_deref(), Some("press-submit"));
            }
            other => panic!("expected Handoff for Enter press, got {other:?}"),
        }
        let press_tab = ActionTarget {
            key: Some("Tab"),
            ..press_enter
        };
        assert!(matches!(
            session
                .evaluate_write_pre(base_ms, 30_000, Some(&press_tab))
                .unwrap(),
            PolicyDecision::Allow { .. }
        ));

        // Pre-flight calls without commit_write must NOT burn session or ledger quota
        let gen_target = ActionTarget {
            command: ActionCommand::Click,
            current_url: "https://flow.google.com/studio",
            ref_id: Some("@e4"),
            role: Some("button"),
            name: Some("Generate"),
            key: None,
        };
        let ids = match session
            .evaluate_write_pre(base_ms, 30_000, Some(&gen_target))
            .unwrap()
        {
            PolicyDecision::Allow {
                matched_cooldown_rule_ids,
            } => matched_cooldown_rule_ids,
            other => panic!("expected Allow, got {other:?}"),
        };
        assert_eq!(ids, vec!["short-cooldown", "long-cooldown"]);

        let _ = session
            .evaluate_write_pre(base_ms + 100, 30_000, Some(&gen_target))
            .unwrap();
        let status_before = session.status_json(base_ms + 200);
        assert_eq!(status_before["usage"]["writes_last_min"], 0);
        assert_eq!(status_before["usage"]["writes_this_session"], 0);

        // Commit write with both rule IDs (plus duplicate to ensure dedup)
        let mut with_dup = ids.clone();
        with_dup.push("long-cooldown".to_string());
        session.commit_write(base_ms, &with_dup).unwrap();

        let status_after = session.status_json(base_ms + 1_000);
        assert_eq!(status_after["usage"]["writes_last_min"], 1);
        assert_eq!(status_after["usage"]["writes_this_session"], 1);
        assert_eq!(
            status_after["usage"]["rule_this_session"]["long-cooldown"],
            1
        );

        // Both cooldown rules evaluated: longest retry_after_ms and its rule_id reported
        match session
            .evaluate_write_pre(base_ms + 10_000, 30_000, Some(&gen_target))
            .unwrap()
        {
            PolicyDecision::RateLimited(err) => {
                assert_eq!(err.code, ErrorCode::PresetRateLimited);
                assert_eq!(err.message, "long wait");
                let details = err.details.unwrap();
                assert_eq!(details["rule_id"], "long-cooldown");
                assert_eq!(details["retry_after_ms"], 170_000);
            }
            other => panic!("expected RateLimited with longest cooldown, got {other:?}"),
        }
    }

    #[test]
    fn test_budget_min_interval_sleep_cap_vs_reject() {
        let tmp = TempDir::new("sleep-cap");
        let toml_sleep = r#"
schema_version = 1
name = "google-flow"
domains = ["flow.google.com"]

[budget]
min_write_interval_ms = 6000
on_min_interval = "sleep"

[[action_rules]]
id = "fast-click-cooldown"
commands = ["click"]
match_role = ["button"]
mode = "cooldown"
min_interval_secs = 2
message = "Rule cooldown always rejects"
"#;
        let (mut session, _) = make_session(
            &tmp,
            "google-flow",
            toml_sleep,
            ConnectionMode::Isolated,
            None,
        );
        let base_ms = 1_700_000_000_000u64;
        session
            .commit_write(base_ms, &["fast-click-cooldown".to_string()])
            .unwrap();

        // Action-rule cooldown ALWAYS fast-rejects even when remaining <= 5000ms
        let btn = ActionTarget {
            command: ActionCommand::Click,
            current_url: "https://flow.google.com/",
            ref_id: Some("@e1"),
            role: Some("button"),
            name: Some("Run"),
            key: None,
        };
        match session
            .evaluate_write_pre(base_ms + 1_500, 30_000, Some(&btn))
            .unwrap()
        {
            PolicyDecision::RateLimited(err) => {
                assert_eq!(err.code, ErrorCode::PresetRateLimited);
                assert_eq!(err.details.unwrap()["retry_after_ms"], 500);
            }
            other => panic!("expected action rule RateLimited, got {other:?}"),
        }

        // Remaining 6000ms > min(5000, 15000) -> RateLimited
        match session.evaluate_write_pre(base_ms, 30_000, None).unwrap() {
            PolicyDecision::RateLimited(err) => {
                assert_eq!(err.details.unwrap()["retry_after_ms"], 6_000);
            }
            other => panic!("expected RateLimited over 5s cap, got {other:?}"),
        }

        // Remaining 3000ms <= min(5000, 15000) -> SleepThenAllow(3000ms)
        match session
            .evaluate_write_pre(base_ms + 3_000, 30_000, None)
            .unwrap()
        {
            PolicyDecision::SleepThenAllow { wait, .. } => {
                assert_eq!(wait, Duration::from_millis(3_000));
            }
            other => panic!("expected SleepThenAllow, got {other:?}"),
        }

        // Remaining 3000ms > min(5000, 4000 / 2 = 2000) -> RateLimited
        match session
            .evaluate_write_pre(base_ms + 3_000, 4_000, None)
            .unwrap()
        {
            PolicyDecision::RateLimited(err) => {
                assert_eq!(err.details.unwrap()["retry_after_ms"], 3_000);
            }
            other => panic!("expected RateLimited over timeout/2 cap, got {other:?}"),
        }

        // on_min_interval = "reject" always rejects even for 1000ms remaining
        let toml_reject = r#"
schema_version = 1
name = "reject-demo"
domains = ["flow.google.com"]

[budget]
min_write_interval_ms = 2000
on_min_interval = "reject"
"#;
        let (mut reject_session, _) = make_session(
            &tmp,
            "reject-demo",
            toml_reject,
            ConnectionMode::Isolated,
            None,
        );
        reject_session.commit_write(base_ms, &[]).unwrap();
        match reject_session
            .evaluate_write_pre(base_ms + 1_000, 30_000, None)
            .unwrap()
        {
            PolicyDecision::RateLimited(err) => {
                assert_eq!(err.details.unwrap()["retry_after_ms"], 1_000);
            }
            other => panic!("expected RateLimited for reject mode, got {other:?}"),
        }
    }

    #[test]
    fn test_handoff_gates_tab_switch_and_wait_and_resume_verifies_live_state() {
        assert!(!PresetSessionState::is_allowed_during_handoff(
            GuardedCommandKind::TabSwitchOrMutate
        ));
        assert!(!PresetSessionState::is_allowed_during_handoff(
            GuardedCommandKind::Wait
        ));
        assert!(!PresetSessionState::is_allowed_during_handoff(
            GuardedCommandKind::Navigation
        ));
        assert!(!PresetSessionState::is_allowed_during_handoff(
            GuardedCommandKind::Write
        ));
        assert!(PresetSessionState::is_allowed_during_handoff(
            GuardedCommandKind::Inspection
        ));
        assert!(PresetSessionState::is_allowed_during_handoff(
            GuardedCommandKind::Cleanup
        ));
        assert!(PresetSessionState::is_allowed_during_handoff(
            GuardedCommandKind::Resume
        ));

        let tmp = TempDir::new("handoff");
        let toml = r#"
schema_version = 1
name = "google-flow"
domains = ["flow.google.com"]

[access]
deny_urls = ["*/account/delete*"]
handoff_urls = ["accounts.google.com/*", "*.recaptcha.net/*"]
handoff_text_patterns = ["Verify you are human"]
handoff_text_regex = ["security\\s+check\\s+#\\d+"]
"#;
        let (mut session, _) =
            make_session(&tmp, "google-flow", toml, ConnectionMode::Isolated, None);
        let now_ms = 1_700_000_000_000u64;

        // Benign third-party iframe ignored when strict_domain_check = false
        assert!(
            session
                .evaluate_page_signals(
                    &[
                        "https://flow.google.com/".to_string(),
                        "https://cdn.example.net/widget".to_string(),
                    ],
                    &["Dashboard".to_string()],
                    Some("tab-1"),
                    "https://flow.google.com/",
                    now_ms,
                    false,
                )
                .is_none()
        );

        // Iframe handoff_urls caught even when strict_domain_check = false
        let (iframe_state, iframe_err) = session
            .evaluate_page_signals(
                &[
                    "https://flow.google.com/".to_string(),
                    "https://www.recaptcha.net/recaptcha/api2/anchor".to_string(),
                ],
                &[],
                Some("tab-1"),
                "https://flow.google.com/",
                now_ms,
                false,
            )
            .expect("expected iframe handoff");
        assert_eq!(iframe_state.trigger_kind, HandoffTriggerKind::Url);
        assert_eq!(
            iframe_state.matched_pattern.as_deref(),
            Some("*.recaptcha.net/*")
        );
        assert_eq!(iframe_err.code, ErrorCode::HandoffRequired);

        // Clear the iframe handoff before testing an independent off-domain redirect trigger.
        session.clear_handoff();

        // Off-domain redirect caught when strict_domain_check = true
        let (redir_state, redir_err) = session
            .evaluate_page_signals(
                &["https://evil.example.com/login".to_string()],
                &[],
                Some("tab-1"),
                "https://evil.example.com/login",
                now_ms,
                true,
            )
            .expect("expected redirect handoff");
        assert_eq!(redir_state.trigger_kind, HandoffTriggerKind::Redirect);
        assert_eq!(redir_err.code, ErrorCode::HandoffRequired);
        assert!(session.handoff_error().is_some());

        // Clean page does NOT auto-clear pending handoff
        assert!(
            session
                .evaluate_page_signals(
                    &["https://flow.google.com/".to_string()],
                    &["All good".to_string()],
                    Some("tab-1"),
                    "https://flow.google.com/",
                    now_ms + 1_000,
                    true,
                )
                .is_none()
        );
        assert!(session.handoff_error().is_some());

        // evaluate_write_pre returns Handoff while pending
        assert!(matches!(
            session
                .evaluate_write_pre(now_ms + 2_000, 30_000, None)
                .unwrap(),
            PolicyDecision::Handoff { .. }
        ));

        // try_resume refuses for handoff_urls, deny_urls, bad scheme, off-domain, text pattern, regex
        let blocked_cases: Vec<(Vec<&str>, Vec<&str>)> = vec![
            (
                vec![
                    "https://flow.google.com/",
                    "https://accounts.google.com/signin",
                ],
                vec![],
            ),
            (
                vec![
                    "https://flow.google.com/",
                    "https://flow.google.com/account/delete",
                ],
                vec![],
            ),
            (vec!["javascript:void(0)"], vec![]),
            (
                vec!["https://flow.google.com/", "https://unlisted.example.org/"],
                vec![],
            ),
            (
                vec!["https://flow.google.com/"],
                vec!["Please VERIFY YOU ARE HUMAN"],
            ),
            (
                vec!["https://flow.google.com/"],
                vec!["Complete Security Check #42"],
            ),
        ];
        for (urls, texts) in blocked_cases {
            let url_vec: Vec<String> = urls.iter().map(|s| s.to_string()).collect();
            let text_vec: Vec<String> = texts.iter().map(|s| s.to_string()).collect();
            let err = session.try_resume(&url_vec, &text_vec).unwrap_err();
            assert_eq!(
                err.code,
                ErrorCode::HandoffRequired,
                "expected resume refusal for urls={urls:?} texts={texts:?}"
            );
            assert!(session.handoff_error().is_some());
        }

        // Only clean URLs (including about:blank) and clean AX texts clear handoff
        let cleared = session
            .try_resume(
                &[
                    "https://flow.google.com/".to_string(),
                    "about:blank".to_string(),
                ],
                &["Ready".to_string()],
            )
            .unwrap()
            .expect("expected cleared handoff state");
        assert_eq!(cleared.trigger_kind, HandoffTriggerKind::Redirect);
        assert!(session.handoff_error().is_none());
        assert!(
            session
                .try_resume(&["https://flow.google.com/".to_string()], &[])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn test_hot_reload_preserves_session_counters_and_updates_rules() {
        let tmp = TempDir::new("hot-reload");
        let toml_v1 = r#"
schema_version = 1
name = "google-flow"
domains = ["flow.google.com"]

[[action_rules]]
id = "generate-video"
commands = ["click"]
match_role = ["button"]
match_name_regex = "(?i)generate"
mode = "cooldown"
max_per_session = 5
"#;
        let (mut session, toml_path) =
            make_session(&tmp, "google-flow", toml_v1, ConnectionMode::Isolated, None);
        let base_ms = 1_700_000_000_000u64;
        let target = ActionTarget {
            command: ActionCommand::Click,
            current_url: "https://flow.google.com/",
            ref_id: Some("@e1"),
            role: Some("button"),
            name: Some("Generate"),
            key: None,
        };

        session
            .commit_write(base_ms, &["generate-video".to_string()])
            .unwrap();
        session
            .commit_write(base_ms + 1_000, &["generate-video".to_string()])
            .unwrap();
        assert!(matches!(
            session
                .evaluate_write_pre(base_ms + 2_000, 30_000, Some(&target))
                .unwrap(),
            PolicyDecision::Allow { .. }
        ));

        // Hot-reload lowering max_per_session to 2; preserved count (2) must immediately block
        let toml_v2 = r#"
schema_version = 1
name = "google-flow"
domains = ["flow.google.com"]

[[action_rules]]
id = "generate-video"
commands = ["click"]
match_role = ["button"]
match_name_regex = "(?i)generate"
mode = "cooldown"
max_per_session = 2
message = "Session cap reached"
"#;
        fs::write(&toml_path, toml_v2).unwrap();
        let future = SystemTime::now() + Duration::from_secs(5);
        fs::OpenOptions::new()
            .write(true)
            .open(&toml_path)
            .unwrap()
            .set_modified(future)
            .unwrap();

        assert!(session.reload_if_changed().unwrap());
        assert_eq!(
            session.status_json(base_ms + 3_000)["usage"]["rule_this_session"]["generate-video"],
            2
        );
        match session
            .evaluate_write_pre(base_ms + 3_000, 30_000, Some(&target))
            .unwrap()
        {
            PolicyDecision::RateLimited(err) => {
                assert_eq!(err.code, ErrorCode::PresetRateLimited);
                assert_eq!(err.message, "Session cap reached");
                let details = err.details.unwrap();
                assert_eq!(details["scope"], "rule_session");
                assert_eq!(details["rule_id"], "generate-video");
            }
            other => panic!("expected RateLimited after hot reload, got {other:?}"),
        }

        // Corrupt preset.toml fails closed while preserving counters and last good rules
        fs::write(&toml_path, "invalid = [toml").unwrap();
        let future2 = future + Duration::from_secs(5);
        fs::OpenOptions::new()
            .write(true)
            .open(&toml_path)
            .unwrap()
            .set_modified(future2)
            .unwrap();
        let err = session.reload_if_changed().unwrap_err();
        assert_eq!(err.code, ErrorCode::PresetInvalid);
        assert_eq!(
            session.status_json(base_ms + 4_000)["usage"]["rule_this_session"]["generate-video"],
            2
        );
    }

    #[test]
    fn test_hot_reload_persist_windows_toggle_preserves_rolling_history() {
        let base_ms = 1_700_000_000_000u64;
        let toml_with_persist = |persist: bool| {
            format!(
                r#"
schema_version = 1
name = "google-flow"
domains = ["flow.google.com"]

[budget]
min_write_interval_ms = 1000
persist_windows = {persist}

[[action_rules]]
id = "gen"
commands = ["click"]
match_role = ["button"]
mode = "cooldown"
min_interval_secs = 30
"#
            )
        };
        let bump_and_reload =
            |session: &mut PresetSessionState, path: &Path, toml: &str, secs: u64| {
                fs::write(path, toml).unwrap();
                let ts = SystemTime::now() + Duration::from_secs(secs);
                fs::OpenOptions::new()
                    .write(true)
                    .open(path)
                    .unwrap()
                    .set_modified(ts)
                    .unwrap();
                assert!(session.reload_if_changed().unwrap());
            };

        // Isolated mode: toggling persist_windows must keep all in-memory timestamps and write no files.
        let iso_tmp = TempDir::new("persist-toggle-iso");
        let (mut iso_session, iso_toml) = make_session(
            &iso_tmp,
            "google-flow",
            &toml_with_persist(true),
            ConnectionMode::Isolated,
            None,
        );
        iso_session
            .commit_write(base_ms, &["gen".to_string()])
            .unwrap();
        bump_and_reload(&mut iso_session, &iso_toml, &toml_with_persist(false), 5);
        assert_eq!(
            iso_session.status_json(base_ms + 1_000)["usage"]["writes_last_min"],
            1
        );
        assert_eq!(
            iso_session.status_json(base_ms + 1_000)["usage"]["rule_last_hour"]["gen"],
            1
        );
        bump_and_reload(&mut iso_session, &iso_toml, &toml_with_persist(true), 10);
        assert_eq!(
            iso_session.status_json(base_ms + 1_000)["usage"]["writes_last_min"],
            1
        );
        assert!(!iso_tmp.path().join("home").join("state").exists());

        // Persisted mode: true -> false -> true preserves every timestamp without double-counting.
        let disk_tmp = TempDir::new("persist-toggle-disk");
        let (mut disk_session, disk_toml) = make_session(
            &disk_tmp,
            "google-flow",
            &toml_with_persist(true),
            ConnectionMode::DefaultReuse,
            None,
        );
        disk_session
            .commit_write(base_ms, &["gen".to_string()])
            .unwrap();
        let ledger_path = disk_session.status_json(base_ms)["ledger_path"]
            .as_str()
            .expect("persisted ledger path")
            .to_string();

        // true -> false carries disk state into memory.
        bump_and_reload(&mut disk_session, &disk_toml, &toml_with_persist(false), 5);
        assert_eq!(
            disk_session.status_json(base_ms + 500)["usage"]["writes_last_min"],
            1
        );
        disk_session
            .commit_write(base_ms + 1_000, &["gen".to_string()])
            .unwrap();
        assert_eq!(
            disk_session.status_json(base_ms + 2_000)["usage"]["writes_last_min"],
            2
        );
        let mid_raw: serde_json::Value =
            serde_json::from_slice(&fs::read(&ledger_path).unwrap()).unwrap();
        assert_eq!(mid_raw["writes"].as_array().unwrap().len(), 1);

        // false -> true merges in-memory writes back onto disk without duplicating base_ms.
        bump_and_reload(&mut disk_session, &disk_toml, &toml_with_persist(true), 10);
        let after_status = disk_session.status_json(base_ms + 2_000);
        assert_eq!(after_status["usage"]["writes_last_min"], 2);
        assert_eq!(after_status["usage"]["rule_last_hour"]["gen"], 2);
        let final_raw: serde_json::Value =
            serde_json::from_slice(&fs::read(&ledger_path).unwrap()).unwrap();
        let writes: Vec<u64> = final_raw["writes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        let rule_writes: Vec<u64> = final_raw["rules"]["gen"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        assert_eq!(writes, vec![base_ms, base_ms + 1_000]);
        assert_eq!(rule_writes, vec![base_ms, base_ms + 1_000]);
    }

    #[test]
    fn test_longest_retry_after_and_session_budget_precedence() {
        let tmp = TempDir::new("longest-retry");
        let base_ms = 1_700_000_000_000u64;
        let btn = ActionTarget {
            command: ActionCommand::Click,
            current_url: "https://flow.google.com/",
            ref_id: Some("@e1"),
            role: Some("button"),
            name: Some("Generate"),
            key: None,
        };

        // (a) Single rule violating min_interval_secs AND max_per_hour reports longer retry_after_ms.
        let same_rule_toml = r#"
schema_version = 1
name = "same-rule"
domains = ["flow.google.com"]

[[action_rules]]
id = "gen"
commands = ["click"]
match_role = ["button"]
mode = "cooldown"
min_interval_secs = 60
max_per_hour = 1
"#;
        let (mut same_rule_session, _) = make_session(
            &tmp,
            "same-rule",
            same_rule_toml,
            ConnectionMode::Isolated,
            None,
        );
        same_rule_session
            .commit_write(base_ms, &["gen".to_string()])
            .unwrap();
        match same_rule_session
            .evaluate_write_pre(base_ms + 50_000, 30_000, Some(&btn))
            .unwrap()
        {
            PolicyDecision::RateLimited(err) => {
                let details = err.details.unwrap();
                assert_eq!(details["scope"], "rule_hourly");
                assert_eq!(details["rule_id"], "gen");
                assert_eq!(details["retry_after_ms"], 3_550_000);
            }
            other => panic!("expected rule_hourly longest retry_after_ms, got {other:?}"),
        }

        // (b) budget.max_writes_per_session exhaustion beats transient rule cooldown.
        let session_cap_toml = r#"
schema_version = 1
name = "session-cap"
domains = ["flow.google.com"]

[budget]
max_writes_per_session = 1

[[action_rules]]
id = "gen"
commands = ["click"]
match_role = ["button"]
mode = "cooldown"
min_interval_secs = 120
"#;
        let (mut cap_session, _) = make_session(
            &tmp,
            "session-cap",
            session_cap_toml,
            ConnectionMode::Isolated,
            None,
        );
        cap_session
            .commit_write(base_ms, &["gen".to_string()])
            .unwrap();
        match cap_session
            .evaluate_write_pre(base_ms + 1_000, 30_000, Some(&btn))
            .unwrap()
        {
            PolicyDecision::RateLimited(err) => {
                let details = err.details.unwrap();
                assert_eq!(details["scope"], "budget_per_session");
                assert!(details["rule_id"].is_null());
                assert!(details["retry_after_ms"].is_null());
            }
            other => panic!("expected budget_per_session to beat cooldown, got {other:?}"),
        }

        // (c) Longer budget rolling window beats shorter rule cooldown.
        let budget_longer_toml = r#"
schema_version = 1
name = "budget-longer"
domains = ["flow.google.com"]

[budget]
max_writes_per_hour = 2

[[action_rules]]
id = "gen"
commands = ["click"]
match_role = ["button"]
mode = "cooldown"
min_interval_secs = 60
"#;
        let (mut longer_session, _) = make_session(
            &tmp,
            "budget-longer",
            budget_longer_toml,
            ConnectionMode::Isolated,
            None,
        );
        longer_session
            .commit_write(base_ms, &["gen".to_string()])
            .unwrap();
        longer_session
            .commit_write(base_ms + 100_000, &["gen".to_string()])
            .unwrap();
        // At base_ms + 150_000: rule cooldown has 10_000ms left, budget hourly has 3_450_000ms left.
        match longer_session
            .evaluate_write_pre(base_ms + 150_000, 30_000, Some(&btn))
            .unwrap()
        {
            PolicyDecision::RateLimited(err) => {
                let details = err.details.unwrap();
                assert_eq!(details["scope"], "budget_per_hour");
                assert!(details["rule_id"].is_null());
                assert_eq!(details["retry_after_ms"], 3_450_000);
            }
            other => {
                panic!("expected budget_per_hour to beat shorter rule cooldown, got {other:?}")
            }
        }
    }

    #[test]
    fn test_multicommand_rule_applies_match_key_only_to_press() {
        let tmp = TempDir::new("multicommand-key");
        let toml = r#"
schema_version = 1
name = "multi-key"
domains = ["flow.google.com"]

[[action_rules]]
id = "guard-generate"
commands = ["click", "dblclick", "press"]
match_role = ["button"]
match_name_regex = "(?i)generate"
match_key = ["Enter", "Space"]
mode = "deny"
message = "Generate blocked"
"#;
        let (session, _) = make_session(&tmp, "multi-key", toml, ConnectionMode::Isolated, None);
        let base_ms = 1_700_000_000_000u64;

        let click_target = ActionTarget {
            command: ActionCommand::Click,
            current_url: "https://flow.google.com/studio",
            ref_id: Some("@e1"),
            role: Some("button"),
            name: Some("Generate"),
            key: None,
        };
        assert!(matches!(
            session
                .evaluate_write_pre(base_ms, 30_000, Some(&click_target))
                .unwrap(),
            PolicyDecision::Blocked(_)
        ));

        let press_enter = ActionTarget {
            command: ActionCommand::Press,
            key: Some("Enter"),
            ..click_target
        };
        assert!(matches!(
            session
                .evaluate_write_pre(base_ms, 30_000, Some(&press_enter))
                .unwrap(),
            PolicyDecision::Blocked(_)
        ));

        let press_arrow = ActionTarget {
            command: ActionCommand::Press,
            key: Some("ArrowDown"),
            ..click_target
        };
        assert!(matches!(
            session
                .evaluate_write_pre(base_ms, 30_000, Some(&press_arrow))
                .unwrap(),
            PolicyDecision::Allow { .. }
        ));
    }

    #[test]
    fn test_evaluate_page_signals_preserves_latched_action_handoff() {
        let tmp = TempDir::new("preserve-handoff");
        let toml = r#"
schema_version = 1
name = "preserve-demo"
domains = ["flow.google.com"]

[access]
handoff_urls = ["accounts.google.com/*"]
handoff_text_patterns = ["Verify you are human"]
"#;
        let original = HandoffState {
            trigger_kind: HandoffTriggerKind::Action,
            rule_id: Some("confirm-gen".to_string()),
            matched_pattern: Some("(?i)generate".to_string()),
            target_id: Some("tab-1".to_string()),
            url: "https://flow.google.com/studio".to_string(),
            target_name: Some("Generate".to_string()),
            detected_at_ms: 1_700_000_000_123,
        };
        let (mut session, _) = make_session(
            &tmp,
            "preserve-demo",
            toml,
            ConnectionMode::Isolated,
            Some(original.clone()),
        );

        let (text_state, text_err) = session
            .evaluate_page_signals(
                &["https://flow.google.com/studio".to_string()],
                &["Please verify you are human".to_string()],
                Some("tab-1"),
                "https://flow.google.com/studio",
                1_700_000_009_999,
                false,
            )
            .expect("expected handoff error when text signal also matches");
        assert_eq!(text_state, original);
        assert_eq!(text_err.code, ErrorCode::HandoffRequired);
        assert_eq!(text_err.details.unwrap()["rule_id"], "confirm-gen");
        assert_eq!(session.handoff_pending(), Some(&original));

        let (url_state, url_err) = session
            .evaluate_page_signals(
                &["https://accounts.google.com/signin".to_string()],
                &[],
                Some("tab-1"),
                "https://accounts.google.com/signin",
                1_700_000_010_000,
                false,
            )
            .expect("expected handoff error when url signal also matches");
        assert_eq!(url_state, original);
        assert_eq!(url_err.code, ErrorCode::HandoffRequired);
        assert_eq!(url_err.details.unwrap()["trigger_kind"], "action");
        assert_eq!(session.handoff_pending(), Some(&original));
    }

    #[test]
    fn test_audit_helpers_collect_all_hits_without_short_circuit() {
        let tmp = TempDir::new("audit-helpers");
        let toml = r#"
schema_version = 1
name = "audit-demo"
domains = ["app.example.com"]

[access]
deny_urls = ["app.example.com/admin/*"]
handoff_urls = ["*.verify.test/*"]
handoff_text_patterns = ["verify you are human"]

[[action_rules]]
id = "press-submit"
commands = ["press"]
match_role = ["textbox"]
match_key = ["Enter"]
match_name_regex = "(?i)prompt"
mode = "cooldown"
min_interval_secs = 5
"#;
        let (session, _) = make_session(&tmp, "audit-demo", toml, ConnectionMode::Isolated, None);
        let compiled = session.handle().compiled();

        let url_hits = audit_url_signals(
            compiled,
            "https://app.example.com/admin/danger",
            &["https://check.verify.test/step".to_string()],
        );
        assert_eq!(url_hits.len(), 2);
        assert_eq!(url_hits[0].scope, "main");
        assert_eq!(url_hits[0].kind, "deny_url");
        assert_eq!(url_hits[1].scope, "subframe");
        assert_eq!(url_hits[1].kind, "handoff_url");

        let text_hits = audit_text_signals(
            compiled,
            &[],
            &["Please verify you are human to continue".to_string()],
        );
        assert_eq!(text_hits.len(), 1);
        assert_eq!(text_hits[0].scope, "subframe");

        assert_eq!(
            rule_matches_live_element(
                &compiled.action_rules[0],
                "https://app.example.com/studio",
                "textbox",
                "Prompt input",
            ),
            (true, true)
        );
        assert_eq!(session.handoff_pending(), None);
    }
}
