pub mod cdp;
pub mod cli;
pub mod config;
pub mod daemon;
pub mod error;
pub mod human;
pub mod launcher;
pub mod preset;
pub mod snapshot;

/// Embedded core skill markdown shipped inside the compiled binary.
pub const CORE_SKILL_MD: &str = include_str!("../skills/core.md");

/// Embedded site-preset authoring skill markdown shipped inside the compiled binary.
pub const PRESET_AUTHOR_SKILL_MD: &str = include_str!("../skills/preset-author.md");
