pub mod draft;
pub mod explore;
pub mod ledger;
pub mod lint;
pub mod loader;
pub mod matcher;
pub mod meta;
pub mod policy;
pub mod registry;
pub mod schema;
pub mod verify;

pub use draft::{
    CreatedPresetFiles, init_preset_dir, init_preset_dir_with_meta, synthesize_draft_from_journal,
    synthesize_draft_from_journal_with_meta,
};
pub use explore::{
    ExploreEvent, ExploreLandmark, ExploreRecorder, ExploreSummary, HostCount, InteractionSummary,
    MAX_CAPTURE_LANDMARKS, MAX_DELTA_ITEMS, RouteEntry, RouteLandmarks, TimelineStep,
    WaitSignalSummary, compute_landmark_delta, explore_journal_path, read_explore_journal,
    redact_url_for_explore, summarize_journal,
};
pub use ledger::{LedgerCheckOutcome, LedgerScope, LedgerUsage, PresetLedger};
pub use lint::{
    LintContext, LintFinding, LintSeverity, MAX_REPORT_NOTE_CHARS, contains_secret_or_token,
    is_invisible_or_bidi_char, lint_preset_dir, lint_text_file, scrub_report_note,
    strip_invisible_and_bidi,
};
pub use loader::{
    AutoMatchResult, DiscoveredPresetEntry, LoadedPresetHandle, PresetSource, PresetWarning,
    discover_presets, find_project_presets_dir, is_symlink_or_exists, load_preset_by_name,
    load_preset_from_dir, match_presets_for_host,
};
pub use matcher::{
    canonicalize_url_for_glob, extract_host_from_glob, host_matches_pattern,
    is_allowed_navigation_scheme, normalize_host_pattern, normalize_url_glob, url_glob_matches,
};
pub use meta::{
    ALLOWED_LICENSES, ALLOWED_PACKAGE_FILES, CivilDate, GUIDE_FILE_NAME, MAX_GUIDE_MD_BYTES,
    MAX_META_TAGS, MAX_META_TOML_BYTES, MAX_PACKAGE_BYTES, MAX_PRESET_TOML_BYTES, META_FILE_NAME,
    PLACEHOLDER_MAINTAINER, PRESET_FILE_NAME, PresetMetaSpec, SOURCE_METADATA_FILE,
    STALE_AFTER_DAYS, SemVer, SourceKind, SourceProvenance, bytes_to_hex_lower,
    detect_local_modifications, evaluate_staleness, is_allowed_package_file,
    max_bytes_for_package_file, read_optional_meta, read_source_provenance, sha256_hex,
    validate_meta_toml, write_source_provenance,
};
pub use policy::{
    ActionTarget, GuardedCommandKind, HandoffState, HandoffTriggerKind, LiveAxElement,
    LiveTextSignalHit, LiveUrlSignalHit, NavPreDecision, PolicyDecision, PresetBinding,
    PresetSessionState, audit_text_signals, audit_url_signals, rule_matches_live_element,
};
pub use registry::{
    ActionRuleSummary, CONNECT_TIMEOUT_SECS, DEFAULT_REGISTRY_TIMEOUT_MS, DEFAULT_REGISTRY_URL,
    GITHUB_API_BASE, GITHUB_API_VERSION, GITHUB_RAW_BASE, HealthSummary, InstallSpec,
    MAX_REDIRECT_HOPS, MAX_REGISTRY_TIMEOUT_MS, RegistryClient, RegistryFileEntry,
    RegistryListItem, RegistryPresetDetail, RemoteUpdateInfo, ReportResponse, SearchQuery,
    SearchResponse, SecurityAuditSummary, StagedInstall, check_remote_update,
    commit_staged_install, parse_install_spec, search_presets, stage_remote_preset, submit_report,
    validate_github_ref, validate_registry_url, validate_rev,
};
pub use schema::{
    AccessConfig, ActionCommand, ActionRule, ActionRuleMode, BudgetConfig, CompiledActionRule,
    CompiledPreset, MinIntervalBehavior, PresetName, PresetSpec, ValidationReport,
    parse_and_compile_preset, validate_preset_toml,
};
pub use verify::{
    JournalAuditReport, JournalRuleAudit, LiveAuditReport, LiveRuleAudit,
    MAX_EXPECTED_RULE_MATCHES, MAX_RULE_SAMPLES, REQUIRED_STRICT_HEADINGS, STANDARD_GUIDE_HEADINGS,
    VerifyReport, evaluate_journal_audit, evaluate_live_audit, parse_guide_h2_sections,
    verify_preset_dir,
};
