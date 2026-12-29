pub mod cdp;
pub mod config;
pub mod daemon;
pub mod error;
pub mod human;
pub mod launcher;
pub mod snapshot;

/// Embedded core skill markdown shipped inside the compiled binary.
pub const CORE_SKILL_MD: &str = include_str!("../skills/core.md");

/// Temporary CLI entry placeholder replaced by `src/cli/` in Task 7.
pub mod cli {
    use std::process::ExitCode;

    pub fn main_entry() -> ExitCode {
        println!(
            "manual-browser {} — Browser automation that acts manual.",
            env!("CARGO_PKG_VERSION")
        );
        ExitCode::SUCCESS
    }
}
