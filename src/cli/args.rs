use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::config::{ConnectionMode, PacePreset, SessionId};
use crate::daemon::{DaemonCommand, GetKind, ScrollDirection};
use crate::error::{AppError, ErrorCode};
use crate::human::MAX_SCROLL_DISTANCE_PX;

pub const DEFAULT_CONNECT_TIMEOUT_MS: u64 = 30_000;
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
pub const MAX_AUTO_COMMAND_TIMEOUT_MS: u64 = 600_000;
pub const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 1_800;

/// Browser automation that acts manual. Human-paced CLI for AI agents on your local Chrome.
#[derive(Debug, Parser)]
#[command(
    name = "manual-browser",
    version,
    about = "Browser automation that acts manual. Human-paced CLI for AI agents on your local Chrome.",
    propagate_version = false
)]
pub struct Cli {
    /// Session name isolating daemon state, pinned tab, and virtual cursor.
    #[arg(
        long,
        global = true,
        env = "MANUAL_BROWSER_SESSION",
        default_value = "default"
    )]
    pub session: String,

    /// Behavioral pacing preset (sticky per session; defaults to `natural` for new sessions).
    #[arg(long, global = true, env = "MANUAL_BROWSER_PACE", value_enum)]
    pub pace: Option<PacePresetArg>,

    /// Launch an isolated persistent Chrome profile by name or directory path.
    #[arg(long, global = true, env = "MANUAL_BROWSER_PROFILE")]
    pub profile: Option<String>,

    /// Launch an ephemeral isolated Chrome profile deleted on `close`.
    #[arg(long, global = true)]
    pub isolated: bool,

    /// Connect to an explicit CDP port, http:// URL, or ws:// / wss:// URL.
    #[arg(long, global = true)]
    pub cdp: Option<String>,

    /// Explicit path to the Google Chrome executable.
    #[arg(long, global = true, env = "MANUAL_BROWSER_CHROME_PATH")]
    pub chrome_path: Option<PathBuf>,

    /// Timeout in milliseconds while connecting to or launching Chrome.
    #[arg(long, global = true, default_value_t = DEFAULT_CONNECT_TIMEOUT_MS)]
    pub connect_timeout: u64,

    /// Timeout in milliseconds for command execution (defaults to 30000ms for daemon, 15000ms for registry; auto-extends for long `fill`/`type` and `wait <ms>`).
    #[arg(long, global = true)]
    pub timeout: Option<u64>,

    /// Deterministic RNG seed bound at session creation.
    #[arg(long, global = true)]
    pub seed: Option<u64>,

    /// Emit machine-readable JSON output envelope.
    #[arg(long, global = true)]
    pub json: bool,

    /// Bind an explicit site preset by name (overrides host auto-matching).
    #[arg(long, global = true, env = "MANUAL_BROWSER_PRESET")]
    pub preset: Option<String>,

    /// Record a sanitized exploration journal (`$MANUAL_BROWSER_HOME/explore/<session>.jsonl`).
    #[arg(long, global = true)]
    pub explore: bool,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PacePresetArg {
    Brisk,
    Natural,
    Careful,
}

impl From<PacePresetArg> for PacePreset {
    fn from(value: PacePresetArg) -> Self {
        match value {
            PacePresetArg::Brisk => Self::Brisk,
            PacePresetArg::Natural => Self::Natural,
            PacePresetArg::Careful => Self::Careful,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum GetKindArg {
    Url,
    Title,
    Text,
    Value,
    Attr,
    Box,
}

impl From<GetKindArg> for GetKind {
    fn from(value: GetKindArg) -> Self {
        match value {
            GetKindArg::Url => Self::Url,
            GetKindArg::Title => Self::Title,
            GetKindArg::Text => Self::Text,
            GetKindArg::Value => Self::Value,
            GetKindArg::Attr => Self::Attr,
            GetKindArg::Box => Self::Box,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ScrollDirectionArg {
    Up,
    Down,
    Left,
    Right,
}

impl From<ScrollDirectionArg> for ScrollDirection {
    fn from(value: ScrollDirectionArg) -> Self {
        match value {
            ScrollDirectionArg::Up => Self::Up,
            ScrollDirectionArg::Down => Self::Down,
            ScrollDirectionArg::Left => Self::Left,
            ScrollDirectionArg::Right => Self::Right,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Navigate the pinned tab to a URL (with L2 reading dwell).
    #[command(alias = "goto")]
    Open {
        /// Target URL to navigate to.
        url: String,
    },
    /// Navigate back in tab history.
    Back,
    /// Navigate forward in tab history.
    Forward,
    /// Reload the pinned tab.
    Reload {
        /// Bypass browser cache while reloading.
        #[arg(long)]
        ignore_cache: bool,
    },
    /// Capture a compact accessibility-tree snapshot with `@eN` refs.
    Snapshot(SnapshotArgs),
    /// Read page or element metadata with zero artificial delay.
    Get(GetArgs),
    /// Capture a viewport or full-page PNG screenshot without DOM injection.
    Screenshot(ScreenshotArgs),
    /// Move smoothly to `@ref`, verify visibility/occlusion, and left-click.
    Click {
        /// Target element ref (e.g. `@e1`).
        ref_id: String,
    },
    /// Move smoothly to `@ref`, verify visibility/occlusion, and double-click.
    Dblclick {
        /// Target element ref (e.g. `@e1`).
        ref_id: String,
    },
    /// Move smoothly to `@ref` and settle hover state.
    Hover {
        /// Target element ref (e.g. `@e1`).
        ref_id: String,
    },
    /// Click `@ref`, select all, clear, and human-type text.
    Fill(FillArgs),
    /// Click `@ref` and append text using human typing cadence.
    Type(TypeArgs),
    /// Press a key or modifier chord (e.g. `Enter`, `Control+a`).
    Press {
        /// Key name or chord.
        key: String,
    },
    /// Emit pulsed mouse wheel scroll bursts.
    Scroll(ScrollArgs),
    /// Wait for a fixed duration in milliseconds or until text appears in the AX tree.
    Wait(WaitArgs),
    /// Manage tabs owned by this session.
    Tab {
        #[command(subcommand)]
        action: TabCommand,
    },
    /// Inspect active session daemon state.
    Status,
    /// Close the current session (or all active sessions with `--all`).
    Close(CloseArgs),
    /// Diagnose local Chrome binary, remote debugging status, home directory, and active sessions.
    Doctor,
    /// Inspect embedded version-matched agent skill documents.
    Skills {
        #[command(subcommand)]
        action: SkillsCommand,
    },
    /// Manage and inspect declarative site presets and exploration journals.
    Preset {
        #[command(subcommand)]
        action: PresetCommand,
    },
    /// Internal detached daemon entry point.
    #[command(name = "__daemon", hide = true)]
    Daemon(DaemonArgs),
}

#[derive(Debug, Args)]
pub struct SnapshotArgs {
    /// Include only interactive elements and minimal landmark/heading context.
    #[arg(short = 'i', long = "interactive")]
    pub interactive: bool,
    /// Return only line diffs relative to the previous snapshot.
    #[arg(long)]
    pub delta: bool,
    /// Maximum tree depth to include.
    #[arg(long)]
    pub max_depth: Option<usize>,
}

#[derive(Debug, Args)]
pub struct GetArgs {
    /// Property to inspect (`url`, `title`, `text`, `value`, `attr`, `box`).
    #[arg(value_enum)]
    pub kind: GetKindArg,
    /// Target element ref (e.g. `@e1`) for element-scoped properties.
    pub ref_id: Option<String>,
    /// Attribute name when `kind` is `attr`.
    pub attr: Option<String>,
}

#[derive(Debug, Args)]
pub struct ScreenshotArgs {
    /// Optional destination PNG path; defaults to `$MANUAL_BROWSER_HOME/screenshots/...`.
    pub path: Option<PathBuf>,
    /// Capture beyond the current viewport.
    #[arg(long)]
    pub full_page: bool,
    /// Draw offscreen `@eN` bounding boxes and labels directly onto the PNG buffer.
    #[arg(long)]
    pub annotate: bool,
}

#[derive(Debug, Args)]
pub struct FillArgs {
    /// Target element ref (e.g. `@e1`).
    pub ref_id: String,
    /// Replacement text to enter.
    #[arg(allow_hyphen_values = true)]
    pub text: String,
}

#[derive(Debug, Args)]
pub struct TypeArgs {
    /// Target element ref (e.g. `@e1`).
    pub ref_id: String,
    /// Text to append.
    #[arg(allow_hyphen_values = true)]
    pub text: String,
}

#[derive(Debug, Args)]
pub struct ScrollArgs {
    /// Scroll direction.
    #[arg(value_enum)]
    pub direction: ScrollDirectionArg,
    /// Distance in CSS pixels (defaults to 500).
    pub px: Option<f64>,
}

#[derive(Debug, Args)]
pub struct CloseArgs {
    /// Close all active sessions under `$MANUAL_BROWSER_HOME`.
    #[arg(long)]
    pub all: bool,
    /// Keep owned tabs open when detaching from externally owned Chrome.
    #[arg(long)]
    pub keep_tab: bool,
}

#[derive(Debug, Args)]
pub struct DaemonArgs {
    /// Idle shutdown timeout in seconds (0 disables idle shutdown).
    #[arg(
        long,
        env = "MANUAL_BROWSER_IDLE_TIMEOUT_SECS",
        default_value_t = DEFAULT_IDLE_TIMEOUT_SECS
    )]
    pub idle_timeout_secs: u64,
    /// Optional resolved project presets directory passed by the CLI launcher.
    #[arg(long, hide = true)]
    pub project_presets_dir: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct WaitArgs {
    /// Duration to wait in milliseconds.
    pub ms: Option<u64>,
    /// Poll AX tree until this substring appears.
    #[arg(long)]
    pub text: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum TabCommand {
    /// List live tabs owned by this session.
    List,
    /// Open a new owned tab in the dedicated manual-browser window (background by default).
    New {
        /// Optional initial URL to load.
        url: Option<String>,
        /// Bring the newly created tab/window to the foreground.
        #[arg(long)]
        focus: bool,
    },
    /// Switch the pinned tab to an owned `targetId` or numeric index (without stealing focus unless `--focus` is set).
    Use {
        /// Owned target ID or index from `tab list`.
        target: String,
        /// Bring the target tab/window to the foreground.
        #[arg(long)]
        focus: bool,
    },
    /// Close an owned tab (defaults to the active pinned tab).
    Close {
        /// Optional owned target ID to close.
        target_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum SkillsCommand {
    /// List embedded agent skills.
    List,
    /// Print an embedded agent skill markdown document.
    Get {
        /// Skill name (e.g. `core`).
        name: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum PresetCommand {
    /// List discovered project and user-global site presets.
    List,
    /// Show compiled details, file paths, validation state, and live status for a preset.
    Show {
        /// Preset name (e.g. `my-site`).
        name: String,
    },
    /// Print the `guide.md` agent playbook for a site preset.
    Guide {
        /// Preset name (e.g. `my-site`).
        name: String,
    },
    /// Initialize a new starter site preset (`preset.toml` + `guide.md`).
    Init(PresetInitArgs),
    /// Validate one preset or all discovered presets (`preset.toml` schema & rules).
    Validate {
        /// Optional preset name; omit to validate all discovered presets.
        name: Option<String>,
    },
    /// Verify package structure, privacy/security lint rules, and optionally live page matches.
    Verify(PresetVerifyArgs),
    /// Re-check all owned tabs and resume after a manual `handoff_required` pause.
    Resume,
    /// Control exploration journal recording or summarize an existing journal.
    Explore {
        #[command(subcommand)]
        action: PresetExploreCommand,
    },
    /// Synthesize a draft preset from a recorded exploration journal.
    Draft(PresetDraftArgs),
    /// Search presets in the GitHub-backed community Registry.
    Search(PresetSearchArgs),
    /// Install a preset from the community Registry (`<name>[@<rev>]`) or `github:<owner>/<repo>[/<subdir>][@<ref>]`.
    Install(PresetInstallArgs),
    /// Check and update externally installed presets from their upstream source.
    Update(PresetUpdateArgs),
    /// Remove a local or installed preset directory (retains rolling budget ledgers).
    Remove(PresetRemoveArgs),
    /// Submit a `working` or `broken` health report for a community preset.
    Report(PresetReportArgs),
}

#[derive(Debug, Args)]
pub struct PresetInitArgs {
    /// Preset name (`^[a-z0-9][a-z0-9_-]{0,63}$`).
    pub name: String,
    /// Primary target domain (defaults to `example.com`).
    #[arg(long)]
    pub domain: Option<String>,
    /// Write into `<repo>/.manual-browser/presets/<name>`.
    #[arg(long)]
    pub project: bool,
    /// Write into `$MANUAL_BROWSER_HOME/presets/<name>`.
    #[arg(long)]
    pub user: bool,
    /// Overwrite an existing preset directory.
    #[arg(long)]
    pub force: bool,
    /// Also generate a starter `meta.toml` for community sharing.
    #[arg(long)]
    pub with_meta: bool,
}

#[derive(Debug, Args)]
pub struct PresetVerifyArgs {
    /// Optional preset name; required when `--live` is specified.
    pub name: Option<String>,
    /// Audit `domains`, handoff signals, and `[[action_rules]]` against the active live tab.
    #[arg(long)]
    pub live: bool,
    /// Audit `domains` and `[[action_rules]]` offline across multi-state captures/interactions in an exploration journal.
    #[arg(long)]
    pub from_session: Option<String>,
    /// Enforce community CI rules (required `meta.toml`, required guide headings, zero PII/paths).
    #[arg(long)]
    pub strict: bool,
}

#[derive(Debug, Args)]
pub struct PresetDraftArgs {
    /// Preset name (`^[a-z0-9][a-z0-9_-]{0,63}$`).
    pub name: String,
    /// Source session whose explore journal is summarized (defaults to `--session`).
    #[arg(long)]
    pub from_session: Option<String>,
    /// Write into `<repo>/.manual-browser/presets/<name>`.
    #[arg(long)]
    pub project: bool,
    /// Write into `$MANUAL_BROWSER_HOME/presets/<name>`.
    #[arg(long)]
    pub user: bool,
    /// Overwrite an existing preset directory.
    #[arg(long)]
    pub force: bool,
    /// Also generate a starter `meta.toml` for community sharing.
    #[arg(long)]
    pub with_meta: bool,
}

#[derive(Debug, Args)]
pub struct PresetSearchArgs {
    /// Optional search keyword (name, description, or domain).
    pub query: Option<String>,
    /// Filter by target domain.
    #[arg(long)]
    pub domain: Option<String>,
    /// Filter by tag slug.
    #[arg(long)]
    pub tag: Option<String>,
    /// Filter by community health status.
    #[arg(long, value_enum)]
    pub status: Option<HealthStatusArg>,
    /// Override community Registry base URL.
    #[arg(long, env = "MANUAL_BROWSER_REGISTRY_URL")]
    pub registry: Option<String>,
    /// Maximum number of results (1..=100).
    #[arg(long, default_value_t = 20)]
    pub limit: u32,
}

#[derive(Debug, Args)]
pub struct PresetInstallArgs {
    /// Install specification (Registry name or `github:` URL spec).
    pub spec: String,
    /// Verify local target name equals remote `preset.toml` name (does not rename).
    #[arg(long = "as")]
    pub as_name: Option<String>,
    /// Install into `<repo>/.manual-browser/presets/`.
    #[arg(long)]
    pub project: bool,
    /// Install into `$MANUAL_BROWSER_HOME/presets/`.
    #[arg(long)]
    pub user: bool,
    /// Override community Registry base URL.
    #[arg(long, env = "MANUAL_BROWSER_REGISTRY_URL")]
    pub registry: Option<String>,
    /// Confirm security audit summary without interactive prompt (required in non-TTY).
    #[arg(long)]
    pub yes: bool,
    /// Download, validate, lint, and show security summary without installing.
    #[arg(long)]
    pub dry_run: bool,
    /// Replace an existing preset directory or override `min_cli_version`.
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct PresetUpdateArgs {
    /// Installed preset name to update (mutually exclusive with `--all`).
    pub name: Option<String>,
    /// Update all externally installed presets across discovered roots.
    #[arg(long)]
    pub all: bool,
    /// Restrict lookup to `<repo>/.manual-browser/presets/`.
    #[arg(long)]
    pub project: bool,
    /// Restrict lookup to `$MANUAL_BROWSER_HOME/presets/`.
    #[arg(long)]
    pub user: bool,
    /// Override community Registry base URL.
    #[arg(long, env = "MANUAL_BROWSER_REGISTRY_URL")]
    pub registry: Option<String>,
    /// Confirm update summary without interactive prompt (required in non-TTY).
    #[arg(long)]
    pub yes: bool,
    /// Overwrite local edits or override `min_cli_version`.
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct PresetRemoveArgs {
    /// Preset name to remove.
    pub name: String,
    /// Remove from `<repo>/.manual-browser/presets/`.
    #[arg(long)]
    pub project: bool,
    /// Remove from `$MANUAL_BROWSER_HOME/presets/`.
    #[arg(long)]
    pub user: bool,
    /// Confirm removal without interactive prompt (required in non-TTY).
    #[arg(long)]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct PresetReportArgs {
    /// Preset name in the community Registry.
    pub name: String,
    /// Reported health status (`working` or `broken`).
    #[arg(long, value_enum)]
    pub status: ReportStatusArg,
    /// Failure reason (required when `--status broken`, forbidden when `working`).
    #[arg(long, value_enum)]
    pub reason: Option<ReportReasonArg>,
    /// Optional sanitized note describing what changed (<= 500 chars, no secrets/PII).
    #[arg(long)]
    pub note: Option<String>,
    /// Override community Registry base URL.
    #[arg(long, env = "MANUAL_BROWSER_REGISTRY_URL")]
    pub registry: Option<String>,
    /// Registry bearer auth token (falls back to `MANUAL_BROWSER_REGISTRY_TOKEN`).
    #[arg(long, env = "MANUAL_BROWSER_REGISTRY_TOKEN")]
    pub token: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum HealthStatusArg {
    Healthy,
    Suspect,
    Broken,
}

impl HealthStatusArg {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Suspect => "suspect",
            Self::Broken => "broken",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ReportStatusArg {
    Working,
    Broken,
}

impl ReportStatusArg {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Broken => "broken",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ReportReasonArg {
    RouteChanged,
    SelectorChanged,
    HandoffChanged,
    RateLimitChanged,
    GuideOutdated,
    Other,
}

impl ReportReasonArg {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::RouteChanged => "route_changed",
            Self::SelectorChanged => "selector_changed",
            Self::HandoffChanged => "handoff_changed",
            Self::RateLimitChanged => "rate_limit_changed",
            Self::GuideOutdated => "guide_outdated",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum PresetExploreCommand {
    /// Enable exploration recording on the active session.
    Start {
        /// Truncate any existing exploration journal for this session first.
        #[arg(long)]
        fresh: bool,
    },
    /// Stop exploration recording on the active session.
    Stop,
    /// Query exploration recording status on the active session.
    Status,
    /// Capture a read-only pure-CDP landmark snapshot into the exploration journal.
    Capture {
        /// Optional note describing the current page, modal, or flow step.
        #[arg(long)]
        note: Option<String>,
    },
    /// Summarize a recorded exploration journal (`$MANUAL_BROWSER_HOME/explore/<session>.jsonl`).
    Summary {
        /// Source session whose explore journal is summarized (defaults to `--session`).
        #[arg(long)]
        from_session: Option<String>,
    },
}

/// Target root preference for `preset init` and `preset draft`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetTargetScope {
    Auto,
    Project,
    User,
}

/// Validates mutually exclusive `--project` and `--user` target scope flags.
pub fn resolve_preset_target_scope(
    project: bool,
    user: bool,
) -> Result<PresetTargetScope, AppError> {
    match (project, user) {
        (true, true) => Err(AppError::new(
            ErrorCode::InvalidArgs,
            "cannot combine `--project` and `--user`",
        )
        .with_hint("Pass either `--project` or `--user` (or omit both for auto-selection).")),
        (true, false) => Ok(PresetTargetScope::Project),
        (false, true) => Ok(PresetTargetScope::User),
        (false, false) => Ok(PresetTargetScope::Auto),
    }
}

/// Parses CLI arguments from an arbitrary iterator.
pub fn parse_from<I, T>(iter: I) -> Result<Cli, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    Cli::try_parse_from(iter)
}

/// Validates `--profile` / `--isolated` / `--cdp` and returns `(explicit_mode, effective_mode)`.
///
/// `explicit_mode` is `None` when no connection flag was passed so follow-up commands reuse the
/// running session's bound connection mode without triggering `session_config_mismatch`.
pub fn resolve_connection_mode(
    cli: &Cli,
) -> Result<(Option<ConnectionMode>, ConnectionMode), AppError> {
    let effective =
        ConnectionMode::from_flags(cli.profile.as_deref(), cli.isolated, cli.cdp.as_deref())?;
    let has_explicit = cli.profile.is_some() || cli.isolated || cli.cdp.is_some();
    let explicit = if has_explicit {
        Some(effective.clone())
    } else {
        None
    };
    Ok((explicit, effective))
}

/// Parses and validates `--session`.
pub fn resolve_session_id(cli: &Cli) -> Result<SessionId, AppError> {
    SessionId::parse(&cli.session)
}

/// Returns the effective daemon command timeout in milliseconds (defaults to `30_000`).
pub fn resolve_command_timeout_ms(cli: &Cli) -> u64 {
    cli.timeout.unwrap_or(DEFAULT_TIMEOUT_MS)
}

/// Returns the effective daemon command timeout in milliseconds, auto-extending for long
/// `fill`/`type` inputs and longer `wait <ms>` durations unless `--timeout` is explicitly set.
pub fn resolve_effective_command_timeout_ms(cli: &Cli, effective_pace: PacePreset) -> u64 {
    if let Some(explicit) = cli.timeout {
        return explicit;
    }

    match &cli.command {
        Commands::Fill(args) => {
            crate::human::estimate_typing_timeout_ms(&args.text, effective_pace)
                .clamp(DEFAULT_TIMEOUT_MS, MAX_AUTO_COMMAND_TIMEOUT_MS)
        }
        Commands::Type(args) => {
            crate::human::estimate_typing_timeout_ms(&args.text, effective_pace)
                .clamp(DEFAULT_TIMEOUT_MS, MAX_AUTO_COMMAND_TIMEOUT_MS)
        }
        Commands::Wait(args) if args.ms.is_some() => args
            .ms
            .unwrap()
            .saturating_add(10_000)
            .max(DEFAULT_TIMEOUT_MS),
        _ => DEFAULT_TIMEOUT_MS,
    }
}

/// Returns the effective Registry HTTP timeout in milliseconds (defaults to `15_000`, capped at `60_000`).
pub fn resolve_registry_timeout_ms(cli: &Cli) -> u64 {
    use crate::preset::{DEFAULT_REGISTRY_TIMEOUT_MS, MAX_REGISTRY_TIMEOUT_MS};
    cli.timeout
        .unwrap_or(DEFAULT_REGISTRY_TIMEOUT_MS)
        .clamp(1_000, MAX_REGISTRY_TIMEOUT_MS)
}

/// Returns the explicit `--pace` preset if provided (preserving sticky session pace when omitted).
pub fn resolve_explicit_pace(cli: &Cli) -> Option<PacePreset> {
    cli.pace.map(Into::into)
}

/// Converts a daemon-backed CLI subcommand into its validated [`DaemonCommand`].
pub fn to_daemon_command(cli: &Cli) -> Result<Option<DaemonCommand>, AppError> {
    let cmd = match &cli.command {
        Commands::Open { url } => DaemonCommand::Open { url: url.clone() },
        Commands::Back => DaemonCommand::Back,
        Commands::Forward => DaemonCommand::Forward,
        Commands::Reload { ignore_cache } => DaemonCommand::Reload {
            ignore_cache: *ignore_cache,
        },
        Commands::Snapshot(args) => DaemonCommand::Snapshot {
            interactive_only: args.interactive,
            delta: args.delta,
            max_depth: args.max_depth,
        },
        Commands::Get(args) => {
            let kind: GetKind = args.kind.into();
            validate_get_args(kind, args.ref_id.as_deref(), args.attr.as_deref())?;
            DaemonCommand::Get {
                kind,
                ref_id: args.ref_id.clone(),
                attr: args.attr.clone(),
            }
        }
        Commands::Screenshot(args) => DaemonCommand::Screenshot {
            path: args.path.clone(),
            full_page: args.full_page,
            annotate: args.annotate,
        },
        Commands::Click { ref_id } => DaemonCommand::Click {
            ref_id: ref_id.clone(),
        },
        Commands::Dblclick { ref_id } => DaemonCommand::DblClick {
            ref_id: ref_id.clone(),
        },
        Commands::Hover { ref_id } => DaemonCommand::Hover {
            ref_id: ref_id.clone(),
        },
        Commands::Fill(args) => DaemonCommand::Fill {
            ref_id: args.ref_id.clone(),
            text: args.text.clone(),
        },
        Commands::Type(args) => DaemonCommand::Type {
            ref_id: args.ref_id.clone(),
            text: args.text.clone(),
        },
        Commands::Press { key } => DaemonCommand::Press { key: key.clone() },
        Commands::Scroll(args) => {
            if let Some(val) = args.px {
                if !val.is_finite() || val < 0.0 || val > MAX_SCROLL_DISTANCE_PX {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgs,
                        format!(
                            "scroll distance must be a finite number between 0 and {MAX_SCROLL_DISTANCE_PX}, got {val}"
                        ),
                    ));
                }
            }
            DaemonCommand::Scroll {
                direction: args.direction.into(),
                px: args.px,
            }
        }
        Commands::Wait(args) => match (args.ms, args.text.as_deref()) {
            (Some(ms), None) => DaemonCommand::Wait {
                ms: Some(ms),
                text: None,
                timeout_ms: None,
            },
            (None, Some(text)) => {
                if text.is_empty() {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgs,
                        "`wait --text` cannot be empty",
                    ));
                }
                DaemonCommand::Wait {
                    ms: None,
                    text: Some(text.to_string()),
                    timeout_ms: Some(resolve_command_timeout_ms(cli)),
                }
            }
            (Some(_), Some(_)) => {
                return Err(AppError::new(
                    ErrorCode::InvalidArgs,
                    "cannot specify both <ms> and --text for `wait`",
                )
                .with_hint("Use either `manual-browser wait <ms>` or `manual-browser wait --text <substr>`."));
            }
            (None, None) => {
                return Err(AppError::new(
                    ErrorCode::InvalidArgs,
                    "`wait` requires either <ms> or --text <substr>",
                )
                .with_hint("Use either `manual-browser wait <ms>` or `manual-browser wait --text <substr>`."));
            }
        },
        Commands::Tab { action } => match action {
            TabCommand::List => DaemonCommand::TabList,
            TabCommand::New { url, focus } => DaemonCommand::TabNew {
                url: url.clone(),
                focus: *focus,
            },
            TabCommand::Use { target, focus } => DaemonCommand::TabUse {
                target: target.clone(),
                focus: *focus,
            },
            TabCommand::Close { target_id } => DaemonCommand::TabClose {
                target_id: target_id.clone(),
            },
        },
        Commands::Status => DaemonCommand::Status,
        Commands::Close(args) => {
            if args.all {
                if args.keep_tab {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgs,
                        "`--keep-tab` cannot be combined with `--all`",
                    ));
                }
                return Ok(None);
            }
            DaemonCommand::Close {
                keep_tab: args.keep_tab,
            }
        }
        Commands::Preset { action } => match action {
            PresetCommand::Init(args) => {
                resolve_preset_target_scope(args.project, args.user)?;
                return Ok(None);
            }
            PresetCommand::Draft(args) => {
                resolve_preset_target_scope(args.project, args.user)?;
                return Ok(None);
            }
            PresetCommand::Install(args) => {
                resolve_preset_target_scope(args.project, args.user)?;
                return Ok(None);
            }
            PresetCommand::Remove(args) => {
                resolve_preset_target_scope(args.project, args.user)?;
                return Ok(None);
            }
            PresetCommand::Update(args) => {
                resolve_preset_target_scope(args.project, args.user)?;
                match (args.name.as_deref(), args.all) {
                    (Some(_), false) | (None, true) => return Ok(None),
                    (Some(_), true) => {
                        return Err(AppError::new(
                            ErrorCode::InvalidArgs,
                            "cannot specify both <name> and `--all` for `preset update`",
                        ));
                    }
                    (None, false) => {
                        return Err(AppError::new(
                            ErrorCode::InvalidArgs,
                            "`preset update` requires either <name> or `--all`",
                        ));
                    }
                }
            }
            PresetCommand::Verify(args) => {
                if args.live && args.name.is_none() {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgs,
                        "`preset verify --live` requires a preset <name>",
                    ));
                }
                return Ok(None);
            }
            PresetCommand::Search(args) => {
                if args.limit == 0 || args.limit > 100 {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgs,
                        format!("`--limit` must be between 1 and 100, got {}", args.limit),
                    ));
                }
                return Ok(None);
            }
            PresetCommand::Report(args) => match (args.status, args.reason) {
                (ReportStatusArg::Broken, None) => {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgs,
                        "`--reason` is required when `--status broken`",
                    ));
                }
                (ReportStatusArg::Working, Some(_)) => {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgs,
                        "`--reason` cannot be set when `--status working`",
                    ));
                }
                _ => return Ok(None),
            },
            PresetCommand::Resume => DaemonCommand::PresetResume,
            PresetCommand::Explore { action } => match action {
                PresetExploreCommand::Start { fresh } => {
                    DaemonCommand::ExploreStart { fresh: *fresh }
                }
                PresetExploreCommand::Stop => DaemonCommand::ExploreStop,
                PresetExploreCommand::Status => DaemonCommand::ExploreStatus,
                PresetExploreCommand::Capture { .. } | PresetExploreCommand::Summary { .. } => {
                    return Ok(None);
                }
            },
            PresetCommand::List
            | PresetCommand::Show { .. }
            | PresetCommand::Guide { .. }
            | PresetCommand::Validate { .. } => return Ok(None),
        },
        Commands::Doctor | Commands::Skills { .. } | Commands::Daemon { .. } => return Ok(None),
    };
    Ok(Some(cmd))
}

fn validate_get_args(
    kind: GetKind,
    ref_id: Option<&str>,
    attr: Option<&str>,
) -> Result<(), AppError> {
    match kind {
        GetKind::Url | GetKind::Title => {
            if ref_id.is_some() || attr.is_some() {
                return Err(AppError::new(
                    ErrorCode::InvalidArgs,
                    format!("`get {:?}` does not accept extra arguments", kind)
                        .to_ascii_lowercase(),
                )
                .with_hint("Usage: manual-browser get url | manual-browser get title"));
            }
        }
        GetKind::Text | GetKind::Value | GetKind::Box => {
            if ref_id.is_none_or(|s| s.is_empty()) {
                return Err(AppError::new(
                    ErrorCode::InvalidArgs,
                    "`get` for this property requires a <@ref>",
                )
                .with_hint("Usage: manual-browser get <text|value|box> <@ref>"));
            }
            if attr.is_some() {
                return Err(AppError::new(
                    ErrorCode::InvalidArgs,
                    "unexpected extra argument after <@ref>",
                )
                .with_hint("Usage: manual-browser get <text|value|box> <@ref>"));
            }
        }
        GetKind::Attr => {
            if ref_id.is_none_or(|s| s.is_empty()) || attr.is_none_or(|s| s.is_empty()) {
                return Err(AppError::new(
                    ErrorCode::InvalidArgs,
                    "`get attr` requires both <@ref> and <attr>",
                )
                .with_hint("Usage: manual-browser get attr <@ref> <attr>"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ConnectionMode, PacePreset};

    #[test]
    fn test_cli_parses_all_v01_commands_and_rejects_instant_flag() {
        let valid_cases: &[&[&str]] = &[
            &["manual-browser", "open", "https://example.com"],
            &["manual-browser", "goto", "https://example.com"],
            &["manual-browser", "back"],
            &["manual-browser", "forward"],
            &["manual-browser", "reload"],
            &["manual-browser", "snapshot", "-i", "--delta"],
            &[
                "manual-browser",
                "snapshot",
                "--interactive",
                "--max-depth",
                "4",
            ],
            &["manual-browser", "get", "url"],
            &["manual-browser", "get", "title"],
            &["manual-browser", "get", "text", "@e1"],
            &["manual-browser", "get", "value", "@e2"],
            &["manual-browser", "get", "attr", "@e1", "href"],
            &["manual-browser", "get", "box", "@e1"],
            &["manual-browser", "screenshot", "--annotate"],
            &[
                "manual-browser",
                "screenshot",
                "/tmp/out.png",
                "--full-page",
                "--annotate",
            ],
            &["manual-browser", "click", "@e1"],
            &["manual-browser", "dblclick", "@e1"],
            &["manual-browser", "hover", "@e1"],
            &["manual-browser", "fill", "@e2", "hi"],
            &["manual-browser", "fill", "@e2", "-42"],
            &["manual-browser", "type", "@e2", "hi"],
            &["manual-browser", "press", "Control+a"],
            &["manual-browser", "scroll", "down", "400"],
            &["manual-browser", "wait", "--text", "Ready"],
            &["manual-browser", "wait", "250"],
            &["manual-browser", "tab", "list"],
            &["manual-browser", "tab", "new", "https://example.com"],
            &[
                "manual-browser",
                "tab",
                "new",
                "https://example.com",
                "--focus",
            ],
            &["manual-browser", "tab", "use", "0"],
            &["manual-browser", "tab", "use", "0", "--focus"],
            &["manual-browser", "tab", "close"],
            &["manual-browser", "status"],
            &["manual-browser", "close", "--keep-tab"],
            &["manual-browser", "close", "--all"],
            &["manual-browser", "doctor"],
            &["manual-browser", "skills", "list"],
            &["manual-browser", "skills", "get", "core"],
            &[
                "manual-browser",
                "--pace",
                "brisk",
                "--isolated",
                "--json",
                "open",
                "https://example.com",
            ],
            &[
                "manual-browser",
                "__daemon",
                "--session",
                "default",
                "--pace",
                "natural",
                "--idle-timeout-secs",
                "1800",
            ],
        ];

        for args in valid_cases {
            let parsed = parse_from(*args).unwrap_or_else(|err| {
                panic!("expected args {args:?} to parse cleanly, got: {err}")
            });
            let _ = to_daemon_command(&parsed).unwrap_or_else(|err| {
                panic!("expected args {args:?} to validate cleanly, got: {err}")
            });
        }

        // Omitting --pace must keep it as None so sticky session pace is never overwritten.
        let default_pace_cli = parse_from(["manual-browser", "status"]).unwrap();
        assert_eq!(default_pace_cli.pace, None);
        assert_eq!(resolve_explicit_pace(&default_pace_cli), None);
        assert_eq!(
            resolve_connection_mode(&default_pace_cli).unwrap(),
            (None, ConnectionMode::DefaultReuse)
        );

        let brisk_cli = parse_from(["manual-browser", "--pace", "brisk", "click", "@e1"]).unwrap();
        assert_eq!(resolve_explicit_pace(&brisk_cli), Some(PacePreset::Brisk));

        let iso_cli = parse_from(["manual-browser", "--isolated", "status"]).unwrap();
        assert_eq!(
            resolve_connection_mode(&iso_cli).unwrap(),
            (Some(ConnectionMode::Isolated), ConnectionMode::Isolated)
        );

        // --instant must never exist.
        assert!(parse_from(["manual-browser", "--instant", "status"]).is_err());
        assert!(parse_from(["manual-browser", "click", "@e1", "--instant"]).is_err());
    }

    #[test]
    fn test_cli_rejects_conflicting_connection_flags() {
        let c1 =
            parse_from(["manual-browser", "--profile", "foo", "--isolated", "status"]).unwrap();
        let err1 = resolve_connection_mode(&c1).unwrap_err();
        assert_eq!(err1.exit_code(), 2);

        let c2 = parse_from(["manual-browser", "--isolated", "--cdp", "9222", "status"]).unwrap();
        let err2 = resolve_connection_mode(&c2).unwrap_err();
        assert_eq!(err2.exit_code(), 2);
    }

    #[test]
    fn test_cli_validates_get_wait_and_close_combinations() {
        let missing_attr = parse_from(["manual-browser", "get", "attr", "@e1"]).unwrap();
        assert_eq!(to_daemon_command(&missing_attr).unwrap_err().exit_code(), 2);

        let extra_url_arg = parse_from(["manual-browser", "get", "url", "@e1"]).unwrap();
        assert_eq!(
            to_daemon_command(&extra_url_arg).unwrap_err().exit_code(),
            2
        );

        let empty_wait = parse_from(["manual-browser", "wait"]).unwrap();
        assert_eq!(to_daemon_command(&empty_wait).unwrap_err().exit_code(), 2);

        let dual_wait = parse_from(["manual-browser", "wait", "100", "--text", "ok"]).unwrap();
        assert_eq!(to_daemon_command(&dual_wait).unwrap_err().exit_code(), 2);

        let bad_close = parse_from(["manual-browser", "close", "--all", "--keep-tab"]).unwrap();
        assert_eq!(to_daemon_command(&bad_close).unwrap_err().exit_code(), 2);
    }

    #[test]
    fn test_cli_rejects_excessive_scroll_distance() {
        for raw in ["100001", "1e20"] {
            let cli = parse_from(["manual-browser", "scroll", "down", raw]).unwrap();
            let err = to_daemon_command(&cli).unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidArgs);
            assert_eq!(err.exit_code(), 2);
        }

        let boundary = parse_from(["manual-browser", "scroll", "down", "100000"]).unwrap();
        assert!(to_daemon_command(&boundary).unwrap().is_some());
    }

    #[test]
    fn test_cli_parses_preset_commands_and_rejects_bypass_flags() {
        let valid_cases: &[&[&str]] = &[
            &[
                "manual-browser",
                "--preset",
                "google-flow",
                "open",
                "https://example.com",
            ],
            &["manual-browser", "--explore", "open", "https://example.com"],
            &["manual-browser", "preset", "list"],
            &["manual-browser", "preset", "show", "google-flow"],
            &["manual-browser", "preset", "guide", "google-flow"],
            &[
                "manual-browser",
                "preset",
                "init",
                "foo",
                "--domain",
                "foo.com",
                "--project",
            ],
            &["manual-browser", "preset", "validate"],
            &["manual-browser", "preset", "validate", "google-flow"],
            &["manual-browser", "preset", "resume"],
            &["manual-browser", "preset", "explore", "start", "--fresh"],
            &["manual-browser", "preset", "explore", "stop"],
            &["manual-browser", "preset", "explore", "status"],
            &[
                "manual-browser",
                "preset",
                "explore",
                "summary",
                "--from-session",
                "s1",
            ],
            &[
                "manual-browser",
                "preset",
                "draft",
                "foo",
                "--from-session",
                "s1",
                "--force",
            ],
        ];

        for args in valid_cases {
            let parsed = parse_from(*args).unwrap_or_else(|err| {
                panic!("expected args {args:?} to parse cleanly, got: {err}")
            });
            let _ = to_daemon_command(&parsed).unwrap_or_else(|err| {
                panic!("expected args {args:?} to validate cleanly, got: {err}")
            });
        }

        let with_preset =
            parse_from(["manual-browser", "--preset", "google-flow", "status"]).unwrap();
        assert_eq!(with_preset.preset.as_deref(), Some("google-flow"));
        assert!(!with_preset.explore);

        let with_explore = parse_from(["manual-browser", "--explore", "status"]).unwrap();
        assert!(with_explore.explore);

        // Pre-flight Ruling 2: `__daemon` accepts global `--preset`, `--explore`, and hidden `--project-presets-dir`.
        let daemon_cli = parse_from([
            "manual-browser",
            "__daemon",
            "--session",
            "default",
            "--preset",
            "google-flow",
            "--explore",
            "--project-presets-dir",
            "/tmp/repo/.manual-browser/presets",
        ])
        .unwrap();
        assert_eq!(daemon_cli.preset.as_deref(), Some("google-flow"));
        assert!(daemon_cli.explore);
        assert!(matches!(
            daemon_cli.command,
            Commands::Daemon(DaemonArgs {
                project_presets_dir: Some(_),
                ..
            })
        ));

        // --project and --user are mutually exclusive (`InvalidArgs`, exit 2).
        let init_conflict = parse_from([
            "manual-browser",
            "preset",
            "init",
            "foo",
            "--project",
            "--user",
        ])
        .unwrap();
        let err = to_daemon_command(&init_conflict).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidArgs);
        assert_eq!(err.exit_code(), 2);

        let draft_conflict = parse_from([
            "manual-browser",
            "preset",
            "draft",
            "foo",
            "--project",
            "--user",
        ])
        .unwrap();
        let err = to_daemon_command(&draft_conflict).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidArgs);
        assert_eq!(err.exit_code(), 2);

        // Bypass flags must never exist.
        assert!(parse_from(["manual-browser", "--no-preset", "status"]).is_err());
        assert!(parse_from(["manual-browser", "--skip-preset", "status"]).is_err());
    }

    #[test]
    fn test_cli_parses_new_preset_subcommands_and_optional_timeout() {
        let default_cli = parse_from(["manual-browser", "status"]).unwrap();
        assert_eq!(default_cli.timeout, None);
        assert_eq!(resolve_command_timeout_ms(&default_cli), 30_000);
        assert_eq!(resolve_registry_timeout_ms(&default_cli), 15_000);

        let capped_cli = parse_from(["manual-browser", "--timeout", "120000", "status"]).unwrap();
        assert_eq!(resolve_command_timeout_ms(&capped_cli), 120_000);
        assert_eq!(resolve_registry_timeout_ms(&capped_cli), 60_000);

        let valid_cases: &[&[&str]] = &[
            &[
                "manual-browser",
                "preset",
                "explore",
                "capture",
                "--note",
                "Export modal",
            ],
            &["manual-browser", "preset", "init", "foo", "--with-meta"],
            &["manual-browser", "preset", "draft", "foo", "--with-meta"],
            &["manual-browser", "preset", "verify"],
            &[
                "manual-browser",
                "preset",
                "verify",
                "foo",
                "--live",
                "--strict",
            ],
            &[
                "manual-browser",
                "preset",
                "search",
                "docs",
                "--tag",
                "wiki",
                "--status",
                "healthy",
            ],
            &["manual-browser", "preset", "install", "demo", "--dry-run"],
            &[
                "manual-browser",
                "preset",
                "install",
                "github:org/repo/presets/demo@main",
                "--yes",
            ],
            &["manual-browser", "preset", "update", "--all", "--yes"],
            &["manual-browser", "preset", "update", "demo", "--force"],
            &["manual-browser", "preset", "remove", "demo", "--yes"],
            &[
                "manual-browser",
                "preset",
                "report",
                "demo",
                "--status",
                "working",
            ],
            &[
                "manual-browser",
                "preset",
                "report",
                "demo",
                "--status",
                "broken",
                "--reason",
                "selector-changed",
                "--note",
                "Renamed",
            ],
        ];
        for args in valid_cases {
            let parsed = parse_from(*args).unwrap_or_else(|e| panic!("failed {args:?}: {e}"));
            to_daemon_command(&parsed).unwrap_or_else(|e| panic!("invalid {args:?}: {e}"));
        }

        // Validation errors
        for bad in [
            &["manual-browser", "preset", "verify", "--live"][..],
            &["manual-browser", "preset", "update"][..],
            &["manual-browser", "preset", "update", "demo", "--all"][..],
            &[
                "manual-browser",
                "preset",
                "report",
                "demo",
                "--status",
                "broken",
            ][..],
            &[
                "manual-browser",
                "preset",
                "report",
                "demo",
                "--status",
                "working",
                "--reason",
                "other",
            ][..],
            &["manual-browser", "preset", "search", "--limit", "101"][..],
        ] {
            let parsed = parse_from(bad).unwrap();
            assert_eq!(
                to_daemon_command(&parsed).unwrap_err().exit_code(),
                2,
                "expected exit 2 for {bad:?}"
            );
        }
    }

    #[test]
    fn test_cli_parse_fits_within_windows_1mib_stack() {
        let handle = std::thread::Builder::new()
            .name("win-1mib-stack".to_string())
            .stack_size(1024 * 1024)
            .spawn(|| {
                let status = parse_from(["manual-browser", "--json", "status"]).unwrap();
                assert!(status.json);

                let capture = parse_from([
                    "manual-browser",
                    "preset",
                    "explore",
                    "capture",
                    "--note",
                    "stack check",
                ])
                .unwrap();
                assert!(matches!(capture.command, Commands::Preset { .. }));
            })
            .expect("spawn 1 MiB stack test thread");
        handle
            .join()
            .expect("CLI parsing must fit within a 1 MiB stack");
    }

    #[test]
    fn test_resolve_effective_command_timeout_ms_and_verify_from_session() {
        let short_fill = parse_from(["manual-browser", "fill", "@e1", "hi"]).unwrap();
        assert_eq!(
            resolve_effective_command_timeout_ms(&short_fill, PacePreset::Careful),
            30_000
        );

        let text_129 = "a".repeat(129);
        let long_fill = parse_from(["manual-browser", "fill", "@e1", &text_129]).unwrap();
        assert_eq!(
            resolve_effective_command_timeout_ms(&long_fill, PacePreset::Careful),
            87_080
        );

        let huge_text = "x".repeat(5_000);
        let huge_type = parse_from(["manual-browser", "type", "@e1", &huge_text]).unwrap();
        assert_eq!(
            resolve_effective_command_timeout_ms(&huge_type, PacePreset::Careful),
            600_000
        );

        let explicit_timeout = parse_from([
            "manual-browser",
            "--timeout",
            "12000",
            "fill",
            "@e1",
            &text_129,
        ])
        .unwrap();
        assert_eq!(
            resolve_effective_command_timeout_ms(&explicit_timeout, PacePreset::Careful),
            12_000
        );

        let wait_ms = parse_from(["manual-browser", "wait", "45000"]).unwrap();
        assert_eq!(
            resolve_effective_command_timeout_ms(&wait_ms, PacePreset::Natural),
            55_000
        );

        let wait_text = parse_from(["manual-browser", "wait", "--text", "Ready"]).unwrap();
        assert_eq!(
            resolve_effective_command_timeout_ms(&wait_text, PacePreset::Careful),
            30_000
        );

        let verify = parse_from([
            "manual-browser",
            "preset",
            "verify",
            "foo",
            "--from-session",
            "demo",
        ])
        .unwrap();
        match verify.command {
            Commands::Preset {
                action: PresetCommand::Verify(args),
            } => {
                assert_eq!(args.name.as_deref(), Some("foo"));
                assert_eq!(args.from_session.as_deref(), Some("demo"));
                assert!(!args.live);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }
}
