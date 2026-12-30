pub mod draft;
pub mod explore;
pub mod ledger;
pub mod loader;
pub mod matcher;
pub mod policy;
pub mod schema;

pub use draft::{init_preset_dir, synthesize_draft_from_journal, CreatedPresetFiles};
pub use explore::{
    explore_journal_path, read_explore_journal, redact_url_for_explore, summarize_journal,
    ExploreEvent, ExploreRecorder, ExploreSummary, HostCount, InteractionSummary, RouteEntry,
};
pub use ledger::{LedgerCheckOutcome, LedgerScope, LedgerUsage, PresetLedger};
pub use loader::{
    discover_presets, find_project_presets_dir, load_preset_by_name, load_preset_from_dir,
    match_presets_for_host, AutoMatchResult, DiscoveredPresetEntry, LoadedPresetHandle,
    PresetSource, PresetWarning,
};
pub use matcher::{
    canonicalize_url_for_glob, extract_host_from_glob, host_matches_pattern,
    is_allowed_navigation_scheme, normalize_host_pattern, normalize_url_glob, url_glob_matches,
};
pub use policy::{
    ActionTarget, GuardedCommandKind, HandoffState, HandoffTriggerKind, NavPreDecision,
    PolicyDecision, PresetBinding, PresetSessionState,
};
pub use schema::{
    parse_and_compile_preset, validate_preset_toml, AccessConfig, ActionCommand, ActionRule,
    ActionRuleMode, BudgetConfig, CompiledActionRule, CompiledPreset, MinIntervalBehavior,
    PresetName, PresetSpec, ValidationReport,
};
