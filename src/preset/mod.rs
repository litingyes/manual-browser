pub mod ledger;
pub mod loader;
pub mod matcher;
pub mod policy;
pub mod schema;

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
