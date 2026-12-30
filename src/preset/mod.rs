pub mod matcher;
pub mod schema;

pub use matcher::{
    canonicalize_url_for_glob, extract_host_from_glob, host_matches_pattern,
    is_allowed_navigation_scheme, normalize_host_pattern, normalize_url_glob, url_glob_matches,
};
pub use schema::{
    parse_and_compile_preset, validate_preset_toml, AccessConfig, ActionCommand, ActionRule,
    ActionRuleMode, BudgetConfig, CompiledActionRule, CompiledPreset, MinIntervalBehavior,
    PresetName, PresetSpec, ValidationReport,
};
