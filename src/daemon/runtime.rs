use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine;
use futures_util::stream::{self, StreamExt};
use rand::Rng;
use serde_json::{Value, json};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::cdp::{
    CdpClient, CdpEvent, FrameSessionTree, TargetInfo, attach_and_init_page,
    drain_and_init_child_sessions, is_method_not_found, is_session_gone_error,
};
use crate::config::{ConnectionMode, PacePreset, SessionId, resolve_home_dir};
use crate::daemon::ipc::{
    ExternalWindowLock, collect_sibling_session_targets, now_unix_ms,
    prune_external_window_targets, read_external_window_entry, read_meta, remove_meta,
    replace_external_window_entry, screenshots_dir, terminate_pid_gracefully,
    upsert_external_window_targets, write_meta,
};
use crate::daemon::protocol::{
    DaemonCommand, DaemonMeta, DaemonStartOpts, GetKind, IpcRequest, IpcResponse, ResponseMeta,
    ScrollDirection,
};
use crate::error::{AppError, ErrorCode};
use crate::human::{CdpInputDriver, HumanEngine, MAX_SCROLL_DISTANCE_PX};
use crate::launcher::{
    LaunchOptions, launch_isolated_chrome, read_default_chrome_active_port, resolve_cdp_ws_url,
    resolve_profile_dir, verify_active_port_reachable,
};
use crate::preset::{
    ActionCommand, ActionTarget, AutoMatchResult, ExploreEvent, ExploreLandmark, ExploreRecorder,
    GuardedCommandKind, HandoffState, HandoffTriggerKind, MAX_CAPTURE_LANDMARKS, NavPreDecision,
    PolicyDecision, PresetBinding, PresetSessionState, PresetSource, PresetWarning,
    compute_landmark_delta, evaluate_live_audit, explore_journal_path, load_preset_by_name,
    load_preset_from_dir, match_presets_for_host, redact_url_for_explore,
};
use crate::snapshot::tree::{
    FrameTransform, collect_same_origin_frames, extract_quad_rect, parse_content_size,
    parse_layout_metrics, parse_scroll_offset, resolve_frame_transform, translate_and_clip,
};
use crate::snapshot::{
    PageSignals, RefEntry, SnapshotOpts, SnapshotStore, annotate_png, capture_snapshot,
    collect_focused_ax_node, collect_live_page_audit_snapshot, collect_page_signals,
    count_readable_words, extract_handoff_texts_from_ax, extract_landmarks_from_ax,
    resolve_and_guard_target,
};

const DEFAULT_SCROLL_PX: f64 = 500.0;
const NAV_SETTLE_TIMEOUT_NORMAL: Duration = Duration::from_secs(10);
const NAV_SETTLE_TIMEOUT_INSTANT: Duration = Duration::from_millis(250);
const WAIT_TEXT_POLL_INTERVAL: Duration = Duration::from_millis(100);
const CHROME_CLOSE_GRACE: Duration = Duration::from_secs(2);
const DEFAULT_SCREENSHOT_TIMEOUT_MS: u64 = 30_000;
const SCREENSHOT_STALL_PROBE_VIEWPORT: Duration = Duration::from_secs(3);
const SCREENSHOT_STALL_PROBE_FULL_PAGE: Duration = Duration::from_secs(5);
const SCREENSHOT_WAKE_SETTLE: Duration = Duration::from_millis(150);
const DEFAULT_REQ_TIMEOUT_MS: u64 = 30_000;
const ANNOTATION_BOX_CONCURRENCY: usize = 16;
const MAX_NOTABLE_SNAPSHOT_LABELS: usize = 20;

/// Resolves effective human pacing precedence: `--pace` > `--explore` (`careful`) > `preset.default_pace` > `natural`.
pub(crate) fn resolve_effective_pace(
    explicit_pace: Option<PacePreset>,
    exploring: bool,
    preset_default_pace: Option<PacePreset>,
) -> PacePreset {
    explicit_pace
        .or(if exploring {
            Some(PacePreset::Careful)
        } else {
            None
        })
        .or(preset_default_pace)
        .unwrap_or(PacePreset::Natural)
}

/// Exhaustively classifies every [`DaemonCommand`] for manual-handoff gating.
pub(crate) fn guarded_command_kind(cmd: &DaemonCommand) -> GuardedCommandKind {
    match cmd {
        DaemonCommand::Status
        | DaemonCommand::Get { .. }
        | DaemonCommand::Snapshot { .. }
        | DaemonCommand::Screenshot { .. }
        | DaemonCommand::TabList
        | DaemonCommand::PresetStatus
        | DaemonCommand::PresetVerifyLive { .. }
        | DaemonCommand::ExploreStatus
        | DaemonCommand::ExploreCapture { .. } => GuardedCommandKind::Inspection,
        DaemonCommand::Close { .. } | DaemonCommand::Shutdown { .. } => GuardedCommandKind::Cleanup,
        DaemonCommand::PresetResume => GuardedCommandKind::Resume,
        DaemonCommand::TabUse { .. }
        | DaemonCommand::TabClose { .. }
        | DaemonCommand::TabNew { .. }
        | DaemonCommand::ExploreStart { .. }
        | DaemonCommand::ExploreStop => GuardedCommandKind::TabSwitchOrMutate,
        DaemonCommand::Wait { .. } => GuardedCommandKind::Wait,
        DaemonCommand::Open { .. }
        | DaemonCommand::Back
        | DaemonCommand::Forward
        | DaemonCommand::Reload { .. } => GuardedCommandKind::Navigation,
        DaemonCommand::Click { .. }
        | DaemonCommand::DblClick { .. }
        | DaemonCommand::Hover { .. }
        | DaemonCommand::Fill { .. }
        | DaemonCommand::Type { .. }
        | DaemonCommand::Press { .. }
        | DaemonCommand::Scroll { .. } => GuardedCommandKind::Write,
    }
}

/// Signals the IPC server loop to exit after flushing the response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownAction {
    Exit,
}

/// Persistent session state combining CDP transport, OOPIF tree, snapshot refs, and human engine.
pub struct SessionRuntime {
    home: PathBuf,
    session: SessionId,
    connection_mode: ConnectionMode,
    is_owned_chrome: bool,
    ws_url: String,
    owned_chrome_pid: Option<u32>,
    isolated_dir: Option<PathBuf>,
    dedicated_window_id: Option<i64>,
    owned_targets: Vec<String>,
    pending_window_prunes: Vec<String>,
    last_url: Option<String>,
    cdp: CdpClient,
    event_rx: broadcast::Receiver<CdpEvent>,
    frame_tree: FrameSessionTree,
    snapshot_store: SnapshotStore,
    human: HumanEngine,
    explicit_pace: Option<PacePreset>,
    project_presets_dir: Option<PathBuf>,
    preset_state: Option<PresetSessionState>,
    exploring: bool,
    explore_recorder: Option<ExploreRecorder>,
    last_explore_write_ms: Option<u64>,
    last_explore_landmarks: Option<(String, String, Vec<String>)>,
    guide_hint_pending: bool,
    preset_newly_attached: bool,
    request_warnings: Vec<PresetWarning>,
}

impl SessionRuntime {
    /// Connects to (or launches) Chrome, attaches to a pinned target, and writes `daemon.meta.json`.
    pub async fn start(opts: &DaemonStartOpts) -> Result<Self, AppError> {
        let home = resolve_home_dir();
        Self::start_in_home(home, opts).await
    }

    /// Same as [`SessionRuntime::start`] with an explicit state home directory.
    pub async fn start_in_home(home: PathBuf, opts: &DaemonStartOpts) -> Result<Self, AppError> {
        // Fail fast on explicit --preset before launching or attaching Chrome.
        let explicit_preset_handle = match opts.preset.as_deref() {
            Some(name) => Some(load_preset_by_name(
                name,
                opts.project_presets_dir.as_deref(),
                &home,
            )?),
            None => None,
        };

        let connect_timeout = Duration::from_millis(opts.connect_timeout_ms.max(1));
        let existing_meta = read_meta(&home, &opts.session);

        let (ws_url, is_owned_chrome, owned_chrome_pid, isolated_dir) =
            resolve_connection(&home, opts, connect_timeout).await?;

        let connect_result = async {
            let slow_cb: Box<dyn FnOnce() + Send> = Box::new(|| {
                eprintln!("Waiting for Chrome remote debugging approval dialog...");
            });
            let cdp = CdpClient::connect(&ws_url, connect_timeout, Some(slow_cb)).await?;
            // Subscribe before target creation/attach so zero early Target/Page events are missed.
            let event_rx = cdp.subscribe_events();

            let live_targets = cdp.get_targets().await.unwrap_or_default();
            let retained = existing_meta.as_ref().filter(|m| {
                !is_owned_chrome
                    && m.connection_mode == opts.connection_mode
                    && m.ws_url == ws_url
                    && m.target_id.as_ref().is_some_and(|tid| {
                        m.owned_targets.contains(tid)
                            && live_targets
                                .iter()
                                .any(|t| t.target_id == *tid && t.target_type == "page")
                    })
            });

            let (
                target_id,
                owned_targets,
                dedicated_window_id,
                last_url,
                explicit_pace,
                preset_state,
                exploring,
                explore_recorder,
                guide_hint_pending,
                initial_pace,
                initial_seed,
            ) = if let Some(meta) = retained {
                let tid = meta.target_id.clone().unwrap();
                let live_owned: Vec<String> = meta
                    .owned_targets
                    .iter()
                    .filter(|id| live_targets.iter().any(|t| &t.target_id == *id))
                    .cloned()
                    .collect();
                let seed = opts.seed.unwrap_or(meta.seed);
                let explicit_pace = opts.explicit_pace.or(meta.explicit_pace);
                let exploring = opts.exploring || meta.exploring;
                let mut guide_hint_pending = false;

                let preset_state = if let Some(ref preset_path) = meta.preset_path {
                    let source = infer_preset_source(&home, preset_path);
                    let handle = load_preset_from_dir(preset_path, source)?;
                    if let Some(ref requested) = opts.preset {
                        if requested != handle.name() {
                            return Err(session_preset_mismatch_error(
                                &opts.session,
                                handle.name(),
                                requested,
                            ));
                        }
                    }
                    let mut binding = meta.preset_binding.unwrap_or(PresetBinding::Explicit);
                    if opts.preset.as_deref() == Some(handle.name()) {
                        binding = PresetBinding::Explicit;
                    }
                    Some(PresetSessionState::new(
                        handle,
                        binding,
                        &home,
                        &opts.connection_mode,
                        meta.handoff_pending.clone(),
                    ))
                } else if let Some(handle) = explicit_preset_handle {
                    let mut state = PresetSessionState::new(
                        handle,
                        PresetBinding::Explicit,
                        &home,
                        &opts.connection_mode,
                        None,
                    );
                    let live_target_url =
                        pick_retained_target_url(&live_targets, &tid, meta.last_url.as_deref());
                    if let Some(u) = live_target_url {
                        if !u.eq_ignore_ascii_case("about:blank") {
                            match state.evaluate_nav_pre(u) {
                                NavPreDecision::Allow => {}
                                NavPreDecision::Blocked(err) => return Err(err),
                                NavPreDecision::NavigateThenHandoff { reason_pattern } => {
                                    state.set_handoff(HandoffState {
                                        trigger_kind: HandoffTriggerKind::Url,
                                        rule_id: None,
                                        matched_pattern: Some(reason_pattern),
                                        target_id: Some(tid.clone()),
                                        url: u.to_string(),
                                        target_name: None,
                                        detected_at_ms: now_unix_ms(),
                                    });
                                }
                            }
                        }
                    }
                    guide_hint_pending = state.handle().has_guide();
                    Some(state)
                } else {
                    None
                };

                let explore_recorder = if exploring {
                    let truncate = opts.exploring && !meta.exploring;
                    Some(ExploreRecorder::new(&home, &opts.session, truncate)?)
                } else {
                    None
                };

                let initial_pace =
                    if explicit_pace.is_none() && !exploring && preset_state.is_none() {
                        meta.pace
                    } else {
                        resolve_effective_pace(
                            explicit_pace,
                            exploring,
                            preset_state
                                .as_ref()
                                .and_then(|s| s.handle().compiled().default_pace),
                        )
                    };

                let retained_last_url =
                    pick_retained_target_url(&live_targets, &tid, meta.last_url.as_deref())
                        .map(str::to_string);

                let dedicated_window_id = cdp
                    .browser_get_window_for_target(&tid)
                    .await
                    .ok()
                    .flatten()
                    .or(meta.window_id);
                if let Ok(_lock) = ExternalWindowLock::acquire(&home, Duration::from_secs(2)).await
                {
                    let live_page_ids: Vec<String> = live_targets
                        .iter()
                        .filter(|t| t.target_type == "page")
                        .map(|t| t.target_id.clone())
                        .collect();
                    let _ = upsert_external_window_targets(
                        &home,
                        &ws_url,
                        dedicated_window_id,
                        &live_page_ids,
                        &live_owned,
                    );
                }

                (
                    tid,
                    live_owned,
                    dedicated_window_id,
                    retained_last_url,
                    explicit_pace,
                    preset_state,
                    exploring,
                    explore_recorder,
                    guide_hint_pending,
                    initial_pace,
                    seed,
                )
            } else {
                let (tid, dedicated_window_id) = if !is_owned_chrome {
                    let (seed_owned, seed_window_id) = match existing_meta.as_ref() {
                        Some(m) if m.owned_chrome_pid.is_none() && m.ws_url == ws_url => {
                            (m.owned_targets.as_slice(), m.window_id)
                        }
                        _ => (&[][..], None),
                    };
                    create_external_dedicated_tab(
                        &home,
                        &ws_url,
                        &cdp,
                        seed_owned,
                        seed_window_id,
                        false,
                    )
                    .await?
                } else if let Some(initial_page) =
                    live_targets.iter().find(|t| t.target_type == "page")
                {
                    (initial_page.target_id.clone(), None)
                } else {
                    (
                        cdp.create_target_with_options("about:blank", false, true)
                            .await?,
                        None,
                    )
                };
                let seed = opts.seed.unwrap_or_else(|| rand::rng().random());
                let explicit_pace = opts.explicit_pace;
                let exploring = opts.exploring;
                let explore_recorder = if exploring {
                    Some(ExploreRecorder::new(&home, &opts.session, true)?)
                } else {
                    None
                };
                let (preset_state, guide_hint_pending) = match explicit_preset_handle {
                    Some(handle) => {
                        let has_guide = handle.has_guide();
                        let state = PresetSessionState::new(
                            handle,
                            PresetBinding::Explicit,
                            &home,
                            &opts.connection_mode,
                            None,
                        );
                        (Some(state), has_guide)
                    }
                    None => (None, false),
                };
                let initial_pace = resolve_effective_pace(
                    explicit_pace,
                    exploring,
                    preset_state
                        .as_ref()
                        .and_then(|s| s.handle().compiled().default_pace),
                );
                (
                    tid.clone(),
                    vec![tid],
                    dedicated_window_id,
                    Some("about:blank".to_string()),
                    explicit_pace,
                    preset_state,
                    exploring,
                    explore_recorder,
                    guide_hint_pending,
                    initial_pace,
                    seed,
                )
            };

            let frame_tree = attach_and_init_page(&cdp, &target_id).await?;
            Ok::<_, AppError>((
                cdp,
                event_rx,
                frame_tree,
                owned_targets,
                dedicated_window_id,
                last_url,
                explicit_pace,
                preset_state,
                exploring,
                explore_recorder,
                guide_hint_pending,
                initial_pace,
                initial_seed,
            ))
        }
        .await;

        let (
            cdp,
            event_rx,
            frame_tree,
            owned_targets,
            dedicated_window_id,
            last_url,
            explicit_pace,
            preset_state,
            exploring,
            explore_recorder,
            guide_hint_pending,
            initial_pace,
            initial_seed,
        ) = match connect_result {
            Ok(ok) => ok,
            Err(err) => {
                if is_owned_chrome {
                    if let Some(pid) = owned_chrome_pid {
                        terminate_pid_gracefully(pid, Duration::from_millis(200)).await;
                    }
                    if let Some(ref dir) = isolated_dir {
                        let _ = std::fs::remove_dir_all(dir);
                    }
                }
                return Err(err);
            }
        };

        let runtime = Self {
            home,
            session: opts.session.clone(),
            connection_mode: opts.connection_mode.clone(),
            is_owned_chrome,
            ws_url,
            owned_chrome_pid,
            isolated_dir,
            dedicated_window_id,
            owned_targets,
            pending_window_prunes: Vec::new(),
            last_url,
            cdp,
            event_rx,
            frame_tree,
            snapshot_store: SnapshotStore::new(),
            human: HumanEngine::new(initial_pace, initial_seed),
            explicit_pace,
            project_presets_dir: opts.project_presets_dir.clone(),
            preset_state,
            exploring,
            explore_recorder,
            last_explore_write_ms: None,
            last_explore_landmarks: None,
            guide_hint_pending,
            preset_newly_attached: false,
            request_warnings: Vec::new(),
        };
        runtime.persist_meta()?;
        Ok(runtime)
    }

    /// Executes one IPC request sequentially against this session runtime.
    pub async fn handle_request(
        &mut self,
        req: IpcRequest,
    ) -> (IpcResponse, Option<ShutdownAction>) {
        let start = Instant::now();
        let req_id = req.id.clone();
        self.request_warnings.clear();
        self.preset_newly_attached = false;

        let is_shutdown = matches!(req.command, DaemonCommand::Shutdown { .. });
        let is_close = matches!(req.command, DaemonCommand::Close { .. });

        if !is_shutdown {
            if let Err(err) = self.validate_session_config(&req) {
                return (
                    IpcResponse::err(req_id, err, self.response_meta(start)),
                    None,
                );
            }
            if req.client_version != env!("CARGO_PKG_VERSION") {
                let err = AppError::new(
                    ErrorCode::DaemonError,
                    format!(
                        "daemon version mismatch (daemon={}, client={})",
                        env!("CARGO_PKG_VERSION"),
                        req.client_version
                    ),
                )
                .with_hint("Reconnect to trigger a graceful daemon restart.")
                .with_details(json!({
                    "reason": "version_mismatch",
                    "daemon_version": env!("CARGO_PKG_VERSION"),
                    "client_version": req.client_version,
                }));
                return (
                    IpcResponse::err(req_id, err, self.response_meta(start)),
                    None,
                );
            }
            if !is_close {
                // Reject preset name mismatches before touching CDP or session state.
                if let (Some(requested), Some(state)) = (&req.preset, &self.preset_state) {
                    if requested != state.name() {
                        let err =
                            session_preset_mismatch_error(&self.session, state.name(), requested);
                        return (
                            IpcResponse::err(req_id, err, self.response_meta(start)),
                            None,
                        );
                    }
                }

                if let Some(ref mut state) = self.preset_state {
                    match state.reload_if_changed() {
                        Ok(true) => {
                            self.sync_effective_pace();
                            let _ = self.persist_meta();
                        }
                        Ok(false) => {}
                        Err(err) => {
                            return (
                                IpcResponse::err(req_id, err, self.response_meta(start)),
                                None,
                            );
                        }
                    }
                }
            }
        }

        let skip_sync = is_close || is_shutdown;
        let allow_sync_failure = matches!(
            req.command,
            DaemonCommand::TabList
                | DaemonCommand::TabNew { .. }
                | DaemonCommand::TabUse { .. }
                | DaemonCommand::TabClose { .. }
                | DaemonCommand::Status
                | DaemonCommand::PresetStatus
                | DaemonCommand::PresetVerifyLive { .. }
                | DaemonCommand::PresetResume
                | DaemonCommand::ExploreStatus
                | DaemonCommand::ExploreCapture { .. }
        );
        if !skip_sync {
            if let Err(err) = self.sync_events().await {
                if !allow_sync_failure {
                    let mapped = self.map_main_session_err(err);
                    return (
                        IpcResponse::err(req_id, mapped, self.response_meta(start)),
                        None,
                    );
                }
            }
        }

        let is_handoff_pending = self
            .preset_state
            .as_ref()
            .is_some_and(|s| s.handoff_error().is_some());

        // Enforce handoff gate BEFORE mutating `exploring`, `explicit_pace`, preset binding, or `daemon.meta.json`.
        if !is_close
            && !is_shutdown
            && is_handoff_pending
            && !PresetSessionState::is_allowed_during_handoff(guarded_command_kind(&req.command))
        {
            if let Some(err) = self.preset_state.as_ref().and_then(|s| s.handoff_error()) {
                return (
                    IpcResponse::err(req_id, err, self.response_meta(start)),
                    None,
                );
            }
        }

        if !is_close && !is_shutdown && !is_handoff_pending {
            if let Some(ref preset_name) = req.preset {
                if let Err(err) = self
                    .apply_request_preset(preset_name, req.project_presets_dir.as_deref())
                    .await
                {
                    return (
                        IpcResponse::err(req_id, err, self.response_meta(start)),
                        None,
                    );
                }
            } else if let Some(ref project_dir) = req.project_presets_dir {
                self.project_presets_dir = Some(project_dir.clone());
            }

            if self.guide_hint_pending {
                self.guide_hint_pending = false;
                self.preset_newly_attached = true;
            }

            if let Some(pace) = req.pace {
                self.explicit_pace = Some(pace);
                self.sync_effective_pace();
                let _ = self.persist_meta();
            }

            if req.explore && !self.exploring {
                if let Err(err) = self.enable_explore(false) {
                    return (
                        IpcResponse::err(req_id, err, self.response_meta(start)),
                        None,
                    );
                }
            }
        }

        let req_timeout_ms = req.timeout_ms.unwrap_or(DEFAULT_REQ_TIMEOUT_MS);
        let req_screenshot_timeout_ms = req.timeout_ms;
        let (result, shutdown) = match req.command {
            DaemonCommand::Open { url } => (self.cmd_open(&url, req_timeout_ms).await, None),
            DaemonCommand::Back => (self.cmd_history_step(-1, req_timeout_ms).await, None),
            DaemonCommand::Forward => (self.cmd_history_step(1, req_timeout_ms).await, None),
            DaemonCommand::Reload { ignore_cache } => {
                (self.cmd_reload(ignore_cache, req_timeout_ms).await, None)
            }
            DaemonCommand::Snapshot {
                interactive_only,
                delta,
                max_depth,
            } => (
                self.cmd_snapshot(interactive_only, delta, max_depth).await,
                None,
            ),
            DaemonCommand::Get { kind, ref_id, attr } => (
                self.cmd_get(kind, ref_id.as_deref(), attr.as_deref()).await,
                None,
            ),
            DaemonCommand::Screenshot {
                path,
                full_page,
                annotate,
            } => (
                self.cmd_screenshot(path, full_page, annotate, req_screenshot_timeout_ms)
                    .await,
                None,
            ),
            DaemonCommand::Click { ref_id } => {
                (self.cmd_click(&ref_id, req_timeout_ms).await, None)
            }
            DaemonCommand::DblClick { ref_id } => {
                (self.cmd_dblclick(&ref_id, req_timeout_ms).await, None)
            }
            DaemonCommand::Hover { ref_id } => {
                (self.cmd_hover(&ref_id, req_timeout_ms).await, None)
            }
            DaemonCommand::Fill { ref_id, text } => {
                (self.cmd_fill(&ref_id, &text, req_timeout_ms).await, None)
            }
            DaemonCommand::Type { ref_id, text } => {
                (self.cmd_type(&ref_id, &text, req_timeout_ms).await, None)
            }
            DaemonCommand::Press { key } => (self.cmd_press(&key, req_timeout_ms).await, None),
            DaemonCommand::Scroll { direction, px } => {
                (self.cmd_scroll(direction, px, req_timeout_ms).await, None)
            }
            DaemonCommand::Wait {
                ms,
                text,
                timeout_ms,
            } => (self.cmd_wait(ms, text.as_deref(), timeout_ms).await, None),
            DaemonCommand::TabList => (self.cmd_tab_list().await, None),
            DaemonCommand::TabNew { url, focus } => (
                self.cmd_tab_new(url.as_deref(), focus, req_timeout_ms)
                    .await,
                None,
            ),
            DaemonCommand::TabUse { target, focus } => {
                (self.cmd_tab_use(&target, focus).await, None)
            }
            DaemonCommand::TabClose { target_id } => (self.cmd_tab_close(target_id).await, None),
            DaemonCommand::Status => (Ok(self.cmd_status()), None),
            DaemonCommand::PresetResume => (self.cmd_preset_resume().await, None),
            DaemonCommand::PresetStatus => (Ok(self.cmd_preset_status()), None),
            DaemonCommand::PresetVerifyLive {
                name,
                project_presets_dir,
            } => (
                self.cmd_preset_verify_live(&name, project_presets_dir.as_deref())
                    .await,
                None,
            ),
            DaemonCommand::ExploreStart { fresh } => (self.cmd_explore_start(fresh), None),
            DaemonCommand::ExploreStop => (self.cmd_explore_stop(), None),
            DaemonCommand::ExploreStatus => (Ok(self.cmd_explore_status()), None),
            DaemonCommand::ExploreCapture { note } => (
                self.cmd_explore_capture(note.as_deref(), is_handoff_pending)
                    .await,
                None,
            ),
            DaemonCommand::Close { keep_tab } => {
                self.cleanup_on_close(keep_tab).await;
                (
                    Ok(json!({ "closed": true, "keep_tab": keep_tab })),
                    Some(ShutdownAction::Exit),
                )
            }
            DaemonCommand::Shutdown { retain_target } => {
                if retain_target && !self.is_owned_chrome {
                    let _ = self.persist_meta();
                } else {
                    self.cleanup_on_close(false).await;
                }
                (
                    Ok(json!({ "shutdown": true, "retain_target": retain_target })),
                    Some(ShutdownAction::Exit),
                )
            }
        };

        if !is_close && !is_shutdown {
            self.flush_pending_window_prunes().await;
        }

        let meta = self.response_meta(start);
        let response = match result {
            Ok(data) => IpcResponse::ok(req_id, data, meta),
            Err(err) => IpcResponse::err(req_id, err, meta),
        };
        (response, shutdown)
    }

    /// Cleans up on idle timeout: closes owned Chrome and deletes `--isolated` dir; detaches external Chrome.
    pub async fn shutdown_on_idle(&mut self) {
        if self.is_owned_chrome {
            self.cleanup_on_close(false).await;
        } else {
            let _ = self.persist_meta();
        }
    }

    /// Synchronizes queued CDP broadcast events, OOPIF child sessions, and nav-generation resets.
    pub async fn sync_events(&mut self) -> Result<(), AppError> {
        let mut saw_lag = false;
        let mut owned_changed = false;
        let mut removed_owned: Vec<String> = Vec::new();

        loop {
            match self.event_rx.try_recv() {
                Ok(event) => {
                    if let Some(tid) = self.apply_cdp_event(&event) {
                        removed_owned.push(tid);
                        owned_changed = true;
                    }
                }
                Err(broadcast::error::TryRecvError::Lagged(_)) => {
                    saw_lag = true;
                }
                Err(broadcast::error::TryRecvError::Empty)
                | Err(broadcast::error::TryRecvError::Closed) => break,
            }
        }

        if saw_lag {
            if let Ok(targets) = self.cdp.get_targets().await {
                let before_len = self.owned_targets.len();
                let mut kept = Vec::with_capacity(before_len);
                for tid in std::mem::take(&mut self.owned_targets) {
                    if targets.iter().any(|t| t.target_id == tid) {
                        kept.push(tid);
                    } else {
                        removed_owned.push(tid);
                    }
                }
                self.owned_targets = kept;
                if self.owned_targets.len() != before_len {
                    owned_changed = true;
                }
                if !self.frame_tree.is_target_gone()
                    && !targets
                        .iter()
                        .any(|t| t.target_id == self.frame_tree.target_id())
                {
                    let tid = self.frame_tree.target_id().to_string();
                    let synthetic = CdpEvent {
                        method: "Target.targetDestroyed".to_string(),
                        session_id: None,
                        params: json!({ "targetId": tid }),
                    };
                    self.frame_tree.apply_event(&synthetic);
                    if !removed_owned.iter().any(|r| r == &tid) {
                        removed_owned.push(tid);
                    }
                    owned_changed = true;
                }
            }
        }

        if self.frame_tree.main_nav_generation() != self.snapshot_store.last_nav_generation() {
            self.snapshot_store.reset_on_navigation();
            self.snapshot_store
                .set_last_nav_generation(self.frame_tree.main_nav_generation());
        }

        if !self.frame_tree.is_target_gone() {
            if let Err(err) = drain_and_init_child_sessions(&self.cdp, &mut self.frame_tree).await {
                let mapped = self.map_main_session_err(err);
                if !self.is_owned_chrome && !removed_owned.is_empty() {
                    self.queue_window_prunes(&removed_owned);
                }
                self.flush_pending_window_prunes().await;
                return Err(mapped);
            }
        }

        if owned_changed {
            let _ = self.persist_meta();
        }
        if !self.is_owned_chrome && !removed_owned.is_empty() {
            self.queue_window_prunes(&removed_owned);
            self.flush_pending_window_prunes().await;
        }
        Ok(())
    }

    fn apply_cdp_event(&mut self, event: &CdpEvent) -> Option<String> {
        let mut removed = None;
        if event.method == "Target.targetDestroyed" {
            if let Some(tid) = event.params.get("targetId").and_then(Value::as_str) {
                let before = self.owned_targets.len();
                self.owned_targets.retain(|id| id != tid);
                if self.owned_targets.len() != before {
                    removed = Some(tid.to_string());
                }
            }
        }
        self.frame_tree.apply_event(event);
        removed
    }

    fn queue_window_prunes(&mut self, ids: &[String]) {
        for id in ids {
            if !self.pending_window_prunes.iter().any(|p| p == id) {
                self.pending_window_prunes.push(id.clone());
            }
        }
    }

    async fn flush_pending_window_prunes(&mut self) {
        if self.is_owned_chrome || self.pending_window_prunes.is_empty() {
            self.pending_window_prunes.clear();
            return;
        }
        let ids = std::mem::take(&mut self.pending_window_prunes);
        let _ = prune_external_window_targets(&self.home, &self.ws_url, &ids).await;
    }

    fn validate_session_config(&self, req: &IpcRequest) -> Result<(), AppError> {
        if let Some(ref mode) = req.connection_mode {
            if mode != &self.connection_mode {
                return Err(AppError::new(
                    ErrorCode::SessionConfigMismatch,
                    format!(
                        "session {:?} is bound to connection mode {:?}, requested {:?}",
                        self.session.as_str(),
                        self.connection_mode,
                        mode
                    ),
                )
                .with_hint(
                    "Use a different --session name or run `manual-browser close` before changing connection mode.",
                ));
            }
        }
        if let Some(seed) = req.seed {
            if seed != self.human.seed() {
                return Err(AppError::new(
                    ErrorCode::SessionConfigMismatch,
                    format!(
                        "session {:?} is bound to seed {}, requested {}",
                        self.session.as_str(),
                        self.human.seed(),
                        seed
                    ),
                )
                .with_hint(
                    "Use a different --session name or run `manual-browser close` before changing --seed.",
                ));
            }
        }
        Ok(())
    }

    fn ensure_target_alive(&self) -> Result<(), AppError> {
        if self.frame_tree.is_target_gone() {
            return Err(self.tab_gone_error());
        }
        Ok(())
    }

    fn tab_gone_error(&self) -> AppError {
        let last_url = self.last_url.as_deref().unwrap_or("about:blank");
        AppError::new(
            ErrorCode::TabGone,
            format!(
                "pinned tab {} is gone (last_url: {last_url})",
                self.frame_tree.target_id()
            ),
        )
        .with_hint(
            "Run `manual-browser tab new` or `manual-browser tab use <owned_id>` to recover.",
        )
        .with_details(json!({
            "target_id": self.frame_tree.target_id(),
            "last_url": self.last_url,
        }))
    }

    fn map_main_session_err(&mut self, err: AppError) -> AppError {
        if err.code == ErrorCode::CdpError && is_session_gone_error(&err) {
            let synthetic = CdpEvent {
                method: "Target.targetDestroyed".to_string(),
                session_id: None,
                params: json!({ "targetId": self.frame_tree.target_id() }),
            };
            self.frame_tree.apply_event(&synthetic);
            let tid = self.frame_tree.target_id().to_string();
            let before = self.owned_targets.len();
            self.owned_targets.retain(|id| id != &tid);
            if !self.is_owned_chrome && self.owned_targets.len() != before {
                self.queue_window_prunes(&[tid]);
            }
            let _ = self.persist_meta();
            return self.tab_gone_error();
        }
        err
    }

    fn drain_queued_events_nonblocking(&mut self) {
        let mut owned_changed = false;
        let mut removed = Vec::new();
        while let Ok(event) = self.event_rx.try_recv() {
            if let Some(tid) = self.apply_cdp_event(&event) {
                removed.push(tid);
                owned_changed = true;
            }
        }
        if !self.is_owned_chrome && !removed.is_empty() {
            self.queue_window_prunes(&removed);
        }
        if owned_changed {
            let _ = self.persist_meta();
        }
    }

    fn map_action_err(&mut self, err: AppError) -> AppError {
        if err.code == ErrorCode::CdpError && is_session_gone_error(&err) {
            return self.map_main_session_err(err);
        }
        if err.code == ErrorCode::StaleRef {
            self.drain_queued_events_nonblocking();
            if self.frame_tree.is_target_gone() {
                return self.tab_gone_error();
            }
        }
        err
    }

    fn map_ref_cdp_err(&mut self, ref_session_id: &str, err: AppError, context: &str) -> AppError {
        if ref_session_id == self.frame_tree.page_session_id() && is_session_gone_error(&err) {
            return self.map_main_session_err(err);
        }
        AppError::new(ErrorCode::StaleRef, format!("{context}: {}", err.message))
            .with_hint("Re-run `manual-browser snapshot` to refresh refs.")
    }

    fn sync_effective_pace(&mut self) {
        let preset_default = self
            .preset_state
            .as_ref()
            .and_then(|s| s.handle().compiled().default_pace);
        let effective = resolve_effective_pace(self.explicit_pace, self.exploring, preset_default);
        self.human.set_pace(effective);
    }

    async fn apply_request_preset(
        &mut self,
        requested_name: &str,
        req_project_dir: Option<&Path>,
    ) -> Result<(), AppError> {
        if let Some(ref mut state) = self.preset_state {
            if state.name() == requested_name {
                if state.binding() == PresetBinding::Auto {
                    state.upgrade_to_explicit();
                    let _ = self.persist_meta();
                }
                return Ok(());
            }
            return Err(session_preset_mismatch_error(
                &self.session,
                state.name(),
                requested_name,
            ));
        }

        let lookup_dir = req_project_dir.or(self.project_presets_dir.as_deref());
        let handle = load_preset_by_name(requested_name, lookup_dir, &self.home)?;
        let mut candidate = PresetSessionState::new(
            handle,
            PresetBinding::Explicit,
            &self.home,
            &self.connection_mode,
            None,
        );

        let current_url = if !self.frame_tree.is_target_gone() {
            self.read_url_and_title()
                .await
                .ok()
                .map(|(u, _)| u)
                .or_else(|| self.last_url.clone())
        } else {
            self.last_url.clone()
        };

        let mut latched_handoff: Option<(String, HandoffState)> = None;
        if let Some(ref cur_url) = current_url {
            if !cur_url.is_empty() && !cur_url.eq_ignore_ascii_case("about:blank") {
                match candidate.evaluate_nav_pre(cur_url) {
                    NavPreDecision::Allow => {}
                    NavPreDecision::Blocked(err) => return Err(err),
                    NavPreDecision::NavigateThenHandoff { reason_pattern } => {
                        let target_id = if self.frame_tree.is_target_gone() {
                            None
                        } else {
                            Some(self.frame_tree.target_id().to_string())
                        };
                        let state = HandoffState {
                            trigger_kind: HandoffTriggerKind::Url,
                            rule_id: None,
                            matched_pattern: Some(reason_pattern),
                            target_id,
                            url: cur_url.clone(),
                            target_name: None,
                            detected_at_ms: now_unix_ms(),
                        };
                        candidate.set_handoff(state.clone());
                        latched_handoff = Some((cur_url.clone(), state));
                    }
                }
            }
        }

        if candidate.handle().has_guide() {
            self.preset_newly_attached = true;
        }
        if let Some(dir) = req_project_dir {
            self.project_presets_dir = Some(dir.to_path_buf());
        }
        self.preset_state = Some(candidate);
        self.sync_effective_pace();
        self.persist_meta()?;
        if let Some((url, state)) = latched_handoff {
            self.record_explore_signal(&url, &state);
        }
        Ok(())
    }

    fn enable_explore(&mut self, fresh: bool) -> Result<(), AppError> {
        if fresh || self.explore_recorder.is_none() {
            let recorder = ExploreRecorder::new(&self.home, &self.session, fresh)?;
            self.explore_recorder = Some(recorder);
        }
        if fresh {
            self.last_explore_write_ms = None;
        }
        self.exploring = true;
        self.sync_effective_pace();
        self.persist_meta()?;
        Ok(())
    }

    fn maybe_auto_attach_for_url(&mut self, url: &str) -> Result<(), AppError> {
        if self.preset_state.is_some() {
            return Ok(());
        }
        let Ok(parsed) = url::Url::parse(url.trim()) else {
            return Ok(());
        };
        if !matches!(parsed.scheme(), "http" | "https") {
            return Ok(());
        }
        let Some(host) = parsed.host_str().filter(|h| !h.is_empty()) else {
            return Ok(());
        };

        match match_presets_for_host(host, self.project_presets_dir.as_deref(), &self.home) {
            AutoMatchResult::None { warnings } => {
                self.request_warnings.extend(warnings);
                Ok(())
            }
            AutoMatchResult::Ambiguous {
                candidates,
                warnings,
            } => {
                self.request_warnings.extend(warnings);
                Err(AppError::new(
                    ErrorCode::PresetAmbiguous,
                    format!(
                        "multiple site presets match host {host:?}: {}",
                        candidates.join(", ")
                    ),
                )
                .with_hint(
                    "Pass `--preset <name>` explicitly to choose which preset binds this session.",
                )
                .with_details(json!({
                    "host": host,
                    "candidates": candidates,
                })))
            }
            AutoMatchResult::Matched { handle, warnings } => {
                self.request_warnings.extend(warnings);
                if handle.has_guide() {
                    self.preset_newly_attached = true;
                }
                self.preset_state = Some(PresetSessionState::new(
                    handle,
                    PresetBinding::Auto,
                    &self.home,
                    &self.connection_mode,
                    None,
                ));
                self.sync_effective_pace();
                let _ = self.persist_meta();
                Ok(())
            }
        }
    }

    fn populate_handoff_target_id(&self, state: &mut HandoffState, error: &mut AppError) {
        if state.target_id.is_none() && !self.frame_tree.is_target_gone() {
            let tid = self.frame_tree.target_id().to_string();
            state.target_id = Some(tid.clone());
            if let Some(obj) = error.details.as_mut().and_then(Value::as_object_mut) {
                obj.insert("target_id".to_string(), json!(tid));
            }
        }
    }

    async fn check_budget_no_sleep(&mut self, req_timeout_ms: u64) -> Result<(), AppError> {
        let Some(ref state) = self.preset_state else {
            return Ok(());
        };
        let now_ms = now_unix_ms();
        match state.evaluate_write_pre(now_ms, req_timeout_ms, None)? {
            PolicyDecision::Allow { .. } | PolicyDecision::SleepThenAllow { .. } => Ok(()),
            PolicyDecision::Blocked(err) | PolicyDecision::RateLimited(err) => Err(err),
            PolicyDecision::Handoff {
                mut state,
                mut error,
            } => {
                self.populate_handoff_target_id(&mut state, &mut error);
                let url = state.url.clone();
                if let Some(ref mut ps) = self.preset_state {
                    ps.set_handoff(state.clone());
                }
                let _ = self.persist_meta();
                self.record_explore_signal(&url, &state);
                Err(error)
            }
        }
    }

    async fn enforce_write_pre(
        &mut self,
        req_timeout_ms: u64,
        target: Option<&ActionTarget<'_>>,
    ) -> Result<Option<Vec<String>>, AppError> {
        let decision = {
            let Some(ref state) = self.preset_state else {
                return Ok(None);
            };
            state.evaluate_write_pre(now_unix_ms(), req_timeout_ms, target)?
        };

        match decision {
            PolicyDecision::Allow {
                matched_cooldown_rule_ids,
            } => Ok(Some(matched_cooldown_rule_ids)),
            PolicyDecision::SleepThenAllow {
                wait,
                matched_cooldown_rule_ids,
            } => {
                tokio::time::sleep(wait).await;
                Ok(Some(matched_cooldown_rule_ids))
            }
            PolicyDecision::Blocked(err) | PolicyDecision::RateLimited(err) => Err(err),
            PolicyDecision::Handoff {
                mut state,
                mut error,
            } => {
                self.populate_handoff_target_id(&mut state, &mut error);
                let url = state.url.clone();
                if let Some(ref mut ps) = self.preset_state {
                    ps.set_handoff(state.clone());
                }
                let _ = self.persist_meta();
                self.record_explore_signal(&url, &state);
                Err(error)
            }
        }
    }

    fn commit_budget(
        &mut self,
        matched_cooldown_rule_ids: Option<&[String]>,
    ) -> Result<(), AppError> {
        let Some(rule_ids) = matched_cooldown_rule_ids else {
            return Ok(());
        };
        if let Some(ref mut state) = self.preset_state {
            state.commit_write(now_unix_ms(), rule_ids)?;
        }
        Ok(())
    }

    fn evaluate_signals_split(
        &mut self,
        main_url: &str,
        all_urls: &[String],
        ax_texts: &[String],
    ) -> Option<(HandoffState, AppError)> {
        let target_id = if self.frame_tree.is_target_gone() {
            None
        } else {
            Some(self.frame_tree.target_id().to_string())
        };
        let now_ms = now_unix_ms();
        let was_pending = self
            .preset_state
            .as_ref()
            .is_some_and(|s| s.handoff_pending().is_some());

        let hit = {
            let state = self.preset_state.as_mut()?;
            evaluate_signals_split_on_state(
                state,
                target_id.as_deref(),
                main_url,
                all_urls,
                ax_texts,
                now_ms,
            )
        };

        if let Some((ref handoff_state, _)) = hit {
            if !was_pending {
                let _ = self.persist_meta();
                self.record_explore_signal(main_url, handoff_state);
            }
        }
        hit
    }

    async fn check_post_nav_handoff(
        &mut self,
        main_url: &str,
    ) -> Result<Option<AppError>, AppError> {
        if self.preset_state.is_none() {
            return Ok(None);
        }
        let signals = match collect_page_signals(&self.cdp, &self.frame_tree).await {
            Ok(s) => s,
            Err(err) => return Err(self.map_main_session_err(err)),
        };
        Ok(self
            .evaluate_signals_split(main_url, &signals.urls, &signals.ax_texts)
            .map(|(_, err)| err))
    }

    async fn check_pre_write_handoff(&mut self, main_url: &str) -> Result<(), AppError> {
        let needs_ax_texts = match self.preset_state.as_ref() {
            Some(state) => {
                let compiled = state.handle().compiled();
                !compiled.handoff_text_patterns.is_empty()
                    || !compiled.handoff_text_regex.is_empty()
            }
            None => return Ok(()),
        };

        let signals = if needs_ax_texts {
            match collect_page_signals(&self.cdp, &self.frame_tree).await {
                Ok(s) => s,
                Err(err) => return Err(self.map_main_session_err(err)),
            }
        } else {
            let mut urls = vec![main_url.to_string()];
            if let Ok(frame_tree_val) = self
                .cdp
                .page_get_frame_tree(self.frame_tree.page_session_id())
                .await
            {
                collect_frame_tree_urls(&frame_tree_val, &mut urls);
            }
            for child in self.frame_tree.child_sessions() {
                if !child.url.is_empty() && !urls.contains(&child.url) {
                    urls.push(child.url);
                }
            }
            PageSignals {
                urls,
                ax_texts: Vec::new(),
            }
        };

        if let Some((_, err)) =
            self.evaluate_signals_split(main_url, &signals.urls, &signals.ax_texts)
        {
            return Err(err);
        }
        Ok(())
    }

    async fn read_live_url_for_guard(&mut self) -> Result<String, AppError> {
        let (url, _) = match self.read_url_and_title().await {
            Ok(pair) => pair,
            Err(err) => return Err(self.map_main_session_err(err)),
        };
        if !url.is_empty() && self.last_url.as_deref() != Some(url.as_str()) {
            self.last_url = Some(url.clone());
            let _ = self.persist_meta();
        }
        Ok(url)
    }

    fn next_explore_interval_ms(&mut self, now_ms: u64) -> Option<u64> {
        let prev = self.last_explore_write_ms;
        self.last_explore_write_ms = Some(now_ms);
        prev.map(|p| now_ms.saturating_sub(p))
    }

    fn compute_and_update_explore_delta(
        &mut self,
        host: &str,
        path_pattern: &str,
        landmarks: &[ExploreLandmark],
    ) -> (Vec<String>, Vec<String>) {
        let curr_keys: Vec<String> = landmarks.iter().map(ExploreLandmark::delta_key).collect();
        let delta = match self.last_explore_landmarks {
            Some((_, _, ref prev)) => compute_landmark_delta(prev, &curr_keys),
            None => (Vec::new(), Vec::new()),
        };
        self.last_explore_landmarks = Some((host.to_string(), path_pattern.to_string(), curr_keys));
        delta
    }

    async fn fetch_lightweight_landmarks(&self) -> Vec<ExploreLandmark> {
        if self.frame_tree.is_target_gone() {
            return Vec::new();
        }
        let main_sid = self.frame_tree.page_session_id();
        match self.cdp.ax_get_full_tree(main_sid, None, None).await {
            Ok(raw) => extract_landmarks_from_ax(&raw, MAX_CAPTURE_LANDMARKS),
            Err(_) => Vec::new(),
        }
    }

    fn record_explore_nav(
        &mut self,
        command: &str,
        url: &str,
        title: &str,
        landmarks: Option<&[ExploreLandmark]>,
    ) {
        if self.explore_recorder.is_none() {
            return;
        }
        let Some((host, path_pattern)) = redact_url_for_explore(url) else {
            return;
        };
        let (delta_added, delta_removed) = match landmarks {
            Some(lms) => self.compute_and_update_explore_delta(&host, &path_pattern, lms),
            None => (Vec::new(), Vec::new()),
        };
        let now_ms = now_unix_ms();
        let interval_ms = self.next_explore_interval_ms(now_ms);
        if let Some(ref mut recorder) = self.explore_recorder {
            let _ = recorder.record(ExploreEvent::Nav {
                ts_ms: now_ms,
                seq: None,
                command: command.to_string(),
                host,
                path_pattern,
                title: (!title.is_empty()).then(|| title.to_string()),
                interval_ms,
                delta_added,
                delta_removed,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_explore_interaction(
        &mut self,
        command: &str,
        url: &str,
        role: Option<&str>,
        name: Option<&str>,
        input_type: Option<&str>,
        key: Option<&str>,
        check_route_change: bool,
    ) {
        if self.explore_recorder.is_none() {
            return;
        }
        let Some((host, path_pattern)) = redact_url_for_explore(url) else {
            return;
        };
        let (after_host, after_path_pattern) = if check_route_change {
            match self.read_url_and_title().await {
                Ok((post_url, _)) => match redact_url_for_explore(&post_url) {
                    Some((ah, ap)) if ah != host || ap != path_pattern => (Some(ah), Some(ap)),
                    _ => (None, None),
                },
                Err(_) => (None, None),
            }
        } else {
            (None, None)
        };
        let landmarks = self.fetch_lightweight_landmarks().await;
        let cache_host = after_host.as_deref().unwrap_or(&host);
        let cache_path = after_path_pattern.as_deref().unwrap_or(&path_pattern);
        let (delta_added, delta_removed) =
            self.compute_and_update_explore_delta(cache_host, cache_path, &landmarks);

        let now_ms = now_unix_ms();
        let interval_ms = self.next_explore_interval_ms(now_ms);
        if let Some(ref mut recorder) = self.explore_recorder {
            let _ = recorder.record(ExploreEvent::Interaction {
                ts_ms: now_ms,
                seq: None,
                command: command.to_string(),
                host,
                path_pattern,
                after_host,
                after_path_pattern,
                role: role.map(str::to_string),
                name: name.map(str::to_string),
                input_type: input_type.map(str::to_string),
                key: key.map(str::to_string),
                interval_ms,
                delta_added,
                delta_removed,
            });
        }
    }

    fn record_explore_wait(
        &mut self,
        url: &str,
        wait_text: Option<&str>,
        wait_ms: Option<u64>,
        matched: bool,
    ) {
        if self.explore_recorder.is_none() {
            return;
        }
        let Some((host, path_pattern)) = redact_url_for_explore(url) else {
            return;
        };
        if let Some(ref mut recorder) = self.explore_recorder {
            let _ = recorder.record(ExploreEvent::Wait {
                ts_ms: now_unix_ms(),
                seq: None,
                host,
                path_pattern,
                wait_text: wait_text.map(str::to_string),
                wait_ms,
                matched,
            });
        }
    }

    fn record_explore_snapshot(&mut self, url: &str, title: &str, ref_count: usize) {
        if self.explore_recorder.is_none() {
            return;
        }
        let Some((host, path_pattern)) = redact_url_for_explore(url) else {
            return;
        };
        let mut seen = HashSet::new();
        let mut notable_labels = Vec::new();
        for entry in self.snapshot_store.entries() {
            let trimmed = entry.name.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                notable_labels.push(trimmed.to_string());
                if notable_labels.len() >= MAX_NOTABLE_SNAPSHOT_LABELS {
                    break;
                }
            }
        }
        if let Some(ref mut recorder) = self.explore_recorder {
            let _ = recorder.record(ExploreEvent::SnapshotSummary {
                ts_ms: now_unix_ms(),
                seq: None,
                host,
                path_pattern,
                title: (!title.is_empty()).then(|| title.to_string()),
                ref_count,
                notable_labels,
            });
        }
    }

    fn record_explore_signal(&mut self, url: &str, state: &HandoffState) {
        if self.explore_recorder.is_none() {
            return;
        }
        let Some((host, path_pattern)) = redact_url_for_explore(url) else {
            return;
        };
        let detail = state
            .rule_id
            .as_deref()
            .or(state.matched_pattern.as_deref())
            .unwrap_or("triggered");
        let signal = format!("handoff:{}:{detail}", state.trigger_kind.as_str());
        if let Some(ref mut recorder) = self.explore_recorder {
            let _ = recorder.record(ExploreEvent::Signal {
                ts_ms: now_unix_ms(),
                seq: None,
                host,
                path_pattern,
                signal,
            });
        }
    }

    fn response_meta(&self, start: Instant) -> ResponseMeta {
        ResponseMeta {
            session: self.session.as_str().to_string(),
            target_id: if self.frame_tree.is_target_gone() {
                None
            } else {
                Some(self.frame_tree.target_id().to_string())
            },
            pace: self.human.pace(),
            attention_state: self.human.attention().as_str().to_string(),
            elapsed_ms: start.elapsed().as_millis() as u64,
            preset: self.preset_state.as_ref().map(|s| s.name().to_string()),
            preset_binding: self.preset_state.as_ref().map(|s| s.binding()),
            preset_guide_hint: self.preset_newly_attached.then_some(true),
            handoff_required: self
                .preset_state
                .as_ref()
                .is_some_and(|s| s.handoff_pending().is_some())
                .then_some(true),
            exploring: self.exploring.then_some(true),
            warnings: self.request_warnings.clone(),
        }
    }

    fn persist_meta(&self) -> Result<(), AppError> {
        let meta = DaemonMeta {
            pid: std::process::id(),
            binary_version: env!("CARGO_PKG_VERSION").to_string(),
            connection_mode: self.connection_mode.clone(),
            ws_url: self.ws_url.clone(),
            owned_targets: self.owned_targets.clone(),
            target_id: if self.frame_tree.is_target_gone() {
                None
            } else {
                Some(self.frame_tree.target_id().to_string())
            },
            last_url: self.last_url.clone(),
            pace: self.human.pace(),
            explicit_pace: self.explicit_pace,
            seed: self.human.seed(),
            owned_chrome_pid: self.owned_chrome_pid,
            isolated_dir: self.isolated_dir.clone(),
            window_id: self.dedicated_window_id,
            preset_name: self.preset_state.as_ref().map(|s| s.name().to_string()),
            preset_path: self
                .preset_state
                .as_ref()
                .map(|s| s.handle().dir().to_path_buf()),
            preset_binding: self.preset_state.as_ref().map(|s| s.binding()),
            handoff_pending: self
                .preset_state
                .as_ref()
                .and_then(|s| s.handoff_pending().cloned()),
            exploring: self.exploring,
        };
        write_meta(&self.home, &self.session, &meta)
    }

    async fn wait_for_navigation_settle(&mut self, same_doc_hint: bool) {
        let timeout = if is_debug_instant() || same_doc_hint {
            NAV_SETTLE_TIMEOUT_INSTANT
        } else {
            NAV_SETTLE_TIMEOUT_NORMAL
        };
        let deadline = tokio::time::Instant::now() + timeout;
        let main_sid = self.frame_tree.page_session_id().to_string();

        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            let remaining = deadline.saturating_duration_since(now);
            match tokio::time::timeout(remaining, self.event_rx.recv()).await {
                Ok(Ok(event)) => {
                    let on_main = event.session_id.as_deref() == Some(main_sid.as_str());
                    let is_load = on_main && event.method == "Page.loadEventFired";
                    let is_same_doc = on_main
                        && event.method == "Page.navigatedWithinDocument"
                        && event.params.get("frameId").and_then(Value::as_str)
                            == Some(self.frame_tree.main_frame_id());
                    let is_bfcache = on_main
                        && event.method == "Page.frameNavigated"
                        && event
                            .params
                            .pointer("/frame/parentId")
                            .is_none_or(Value::is_null)
                        && event.params.get("type").and_then(Value::as_str)
                            == Some("BackForwardCacheRestore");
                    self.apply_cdp_event(&event);
                    if is_load || is_same_doc || is_bfcache || self.frame_tree.is_target_gone() {
                        break;
                    }
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => break,
            }
        }
    }

    async fn read_url_and_title(&self) -> Result<(String, String), AppError> {
        self.read_url_and_title_for_session(self.frame_tree.page_session_id())
            .await
    }

    async fn read_url_and_title_for_session(
        &self,
        page_session_id: &str,
    ) -> Result<(String, String), AppError> {
        let hist_res = self.cdp.page_get_navigation_history(page_session_id).await;
        if let Ok(ref hist) = hist_res {
            let idx = hist
                .get("currentIndex")
                .and_then(Value::as_u64)
                .map(|i| i as usize);
            if let Some(entry) = idx.and_then(|i| {
                hist.get("entries")
                    .and_then(Value::as_array)
                    .and_then(|a| a.get(i))
            }) {
                let url = entry
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let title = entry
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if !url.trim().is_empty() {
                    return Ok((url, title));
                }
            }
        } else if let Err(ref err) = hist_res {
            if !is_method_not_found(err) {
                return Err(err.clone());
            }
        }

        let tree = self.cdp.page_get_frame_tree(page_session_id).await?;
        let url = tree
            .pointer("/frameTree/frame/url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Ok((url, String::new()))
    }

    async fn count_page_readable_words_and_landmarks(&self) -> (usize, Vec<ExploreLandmark>) {
        let main_sid = self.frame_tree.page_session_id();
        let Ok(raw) = self.cdp.ax_get_full_tree(main_sid, None, None).await else {
            return (0, Vec::new());
        };
        let mut text = String::new();
        if let Some(nodes) = raw.get("nodes").and_then(Value::as_array) {
            for node in nodes {
                let role = node
                    .pointer("/role/value")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if role.eq_ignore_ascii_case("StaticText") {
                    if let Some(name) = node.pointer("/name/value").and_then(Value::as_str) {
                        if !name.trim().is_empty() {
                            if !text.is_empty() {
                                text.push(' ');
                            }
                            text.push_str(name.trim());
                        }
                    }
                }
            }
        }
        let landmarks = if self.explore_recorder.is_some() {
            extract_landmarks_from_ax(&raw, MAX_CAPTURE_LANDMARKS)
        } else {
            Vec::new()
        };
        (count_readable_words(&text), landmarks)
    }

    async fn cmd_open(&mut self, url: &str, req_timeout_ms: u64) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
        self.drain_queued_events_nonblocking();
        self.maybe_auto_attach_for_url(url)?;

        let mut nav_handoff_pattern: Option<String> = None;
        if let Some(ref state) = self.preset_state {
            match state.evaluate_nav_pre(url) {
                NavPreDecision::Allow => {}
                NavPreDecision::NavigateThenHandoff { reason_pattern } => {
                    nav_handoff_pattern = Some(reason_pattern);
                }
                NavPreDecision::Blocked(err) => return Err(err),
            }
        }

        let matched_cooldown_rule_ids = if !url.eq_ignore_ascii_case("about:blank") {
            self.enforce_write_pre(req_timeout_ms, None).await?
        } else {
            None
        };

        let main_sid = self.frame_tree.page_session_id().to_string();
        let nav_res = match self.cdp.page_navigate(&main_sid, url).await {
            Ok(v) => v,
            Err(err) => return Err(self.map_main_session_err(err)),
        };
        if let Some(err_text) = nav_res
            .get("errorText")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return Err(AppError::new(
                ErrorCode::CdpError,
                format!("navigation to {url} failed: {err_text}"),
            ));
        }

        self.commit_budget(matched_cooldown_rule_ids.as_deref())?;

        let same_doc_hint = nav_res
            .get("loaderId")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty);
        self.wait_for_navigation_settle(same_doc_hint).await;
        self.sync_events().await?;
        self.ensure_target_alive()?;

        let (current_url, current_title) = match self.read_url_and_title().await {
            Ok(pair) => pair,
            Err(err) => return Err(self.map_main_session_err(err)),
        };
        self.last_url = Some(current_url.clone());
        let _ = self.persist_meta();

        if self.preset_state.is_none() {
            self.maybe_auto_attach_for_url(&current_url)?;
        }
        if self.preset_state.is_some() {
            if let Some(err) = self.check_post_nav_handoff(&current_url).await? {
                self.record_explore_nav("open", &current_url, &current_title, None);
                return Err(err);
            }
            if let Some(reason_pattern) = nav_handoff_pattern {
                let state = HandoffState {
                    trigger_kind: HandoffTriggerKind::Url,
                    rule_id: None,
                    matched_pattern: Some(reason_pattern),
                    target_id: Some(self.frame_tree.target_id().to_string()),
                    url: current_url.clone(),
                    target_name: None,
                    detected_at_ms: now_unix_ms(),
                };
                let err = {
                    let ps = self.preset_state.as_mut().expect("checked is_some");
                    ps.set_handoff(state.clone());
                    ps.handoff_error().expect("just set handoff")
                };
                let _ = self.persist_meta();
                self.record_explore_signal(&current_url, &state);
                self.record_explore_nav("open", &current_url, &current_title, None);
                return Err(err);
            }
        }

        let (words, nav_landmarks) = self.count_page_readable_words_and_landmarks().await;
        self.record_explore_nav("open", &current_url, &current_title, Some(&nav_landmarks));
        let driver = CdpInputDriver::new(self.cdp.clone(), main_sid);
        self.human.reading_dwell(&driver, words, 1.0).await?;

        Ok(json!({
            "url": current_url,
            "title": current_title,
            "readable_words": words,
        }))
    }

    async fn cmd_history_step(
        &mut self,
        delta: isize,
        req_timeout_ms: u64,
    ) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
        let main_sid = self.frame_tree.page_session_id().to_string();
        let hist = match self.cdp.page_get_navigation_history(&main_sid).await {
            Ok(v) => v,
            Err(err) => return Err(self.map_main_session_err(err)),
        };
        let current_idx = hist
            .get("currentIndex")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::CdpError,
                    "Page.getNavigationHistory missing currentIndex",
                )
            })?;
        let entries = hist
            .get("entries")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::CdpError,
                    "Page.getNavigationHistory missing entries",
                )
            })?;
        let target_idx = current_idx + delta as i64;
        if target_idx < 0 || (target_idx as usize) >= entries.len() {
            let dir = if delta < 0 { "back" } else { "forward" };
            return Err(AppError::new(
                ErrorCode::CdpError,
                format!("cannot navigate {dir}: no history entry available"),
            ));
        }
        let target_entry = &entries[target_idx as usize];
        let entry_id = target_entry
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                AppError::new(ErrorCode::CdpError, "history entry missing numeric id")
            })?;
        let target_url = target_entry
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default();

        self.maybe_auto_attach_for_url(target_url)?;
        let mut nav_handoff_pattern: Option<String> = None;
        if let Some(ref state) = self.preset_state {
            match state.evaluate_nav_pre(target_url) {
                NavPreDecision::Allow => {}
                NavPreDecision::NavigateThenHandoff { reason_pattern } => {
                    nav_handoff_pattern = Some(reason_pattern);
                }
                NavPreDecision::Blocked(err) => return Err(err),
            }
        }

        let matched_cooldown_rule_ids = self.enforce_write_pre(req_timeout_ms, None).await?;

        self.drain_queued_events_nonblocking();
        if let Err(err) = self
            .cdp
            .page_navigate_to_history_entry(&main_sid, entry_id)
            .await
        {
            return Err(self.map_main_session_err(err));
        }

        self.commit_budget(matched_cooldown_rule_ids.as_deref())?;

        self.wait_for_navigation_settle(false).await;
        self.sync_events().await?;
        self.ensure_target_alive()?;

        let (current_url, current_title) = match self.read_url_and_title().await {
            Ok(pair) => pair,
            Err(err) => return Err(self.map_main_session_err(err)),
        };
        self.last_url = Some(current_url.clone());
        let _ = self.persist_meta();

        let cmd_name = if delta < 0 { "back" } else { "forward" };
        if self.preset_state.is_none() {
            self.maybe_auto_attach_for_url(&current_url)?;
        }
        if self.preset_state.is_some() {
            if let Some(err) = self.check_post_nav_handoff(&current_url).await? {
                self.record_explore_nav(cmd_name, &current_url, &current_title, None);
                return Err(err);
            }
            if let Some(reason_pattern) = nav_handoff_pattern {
                let state = HandoffState {
                    trigger_kind: HandoffTriggerKind::Url,
                    rule_id: None,
                    matched_pattern: Some(reason_pattern),
                    target_id: Some(self.frame_tree.target_id().to_string()),
                    url: current_url.clone(),
                    target_name: None,
                    detected_at_ms: now_unix_ms(),
                };
                let err = {
                    let ps = self.preset_state.as_mut().expect("checked is_some");
                    ps.set_handoff(state.clone());
                    ps.handoff_error().expect("just set handoff")
                };
                let _ = self.persist_meta();
                self.record_explore_signal(&current_url, &state);
                self.record_explore_nav(cmd_name, &current_url, &current_title, None);
                return Err(err);
            }
        }

        let (words, nav_landmarks) = self.count_page_readable_words_and_landmarks().await;
        self.record_explore_nav(cmd_name, &current_url, &current_title, Some(&nav_landmarks));
        let driver = CdpInputDriver::new(self.cdp.clone(), main_sid);
        self.human.reading_dwell(&driver, words, 0.5).await?;

        Ok(json!({
            "url": current_url,
            "title": current_title,
            "readable_words": words,
        }))
    }

    async fn cmd_reload(
        &mut self,
        ignore_cache: bool,
        req_timeout_ms: u64,
    ) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
        let matched_cooldown_rule_ids = self.enforce_write_pre(req_timeout_ms, None).await?;
        let main_sid = self.frame_tree.page_session_id().to_string();
        self.drain_queued_events_nonblocking();
        if let Err(err) = self.cdp.page_reload(&main_sid, ignore_cache).await {
            return Err(self.map_main_session_err(err));
        }

        self.commit_budget(matched_cooldown_rule_ids.as_deref())?;

        self.wait_for_navigation_settle(false).await;
        self.sync_events().await?;
        self.ensure_target_alive()?;

        let (current_url, current_title) = match self.read_url_and_title().await {
            Ok(pair) => pair,
            Err(err) => return Err(self.map_main_session_err(err)),
        };
        self.last_url = Some(current_url.clone());
        let _ = self.persist_meta();

        if self.preset_state.is_none() {
            self.maybe_auto_attach_for_url(&current_url)?;
        }
        if self.preset_state.is_some() {
            if let Some(err) = self.check_post_nav_handoff(&current_url).await? {
                self.record_explore_nav("reload", &current_url, &current_title, None);
                return Err(err);
            }
        }

        let (words, nav_landmarks) = self.count_page_readable_words_and_landmarks().await;
        self.record_explore_nav("reload", &current_url, &current_title, Some(&nav_landmarks));
        let driver = CdpInputDriver::new(self.cdp.clone(), main_sid);
        self.human.reading_dwell(&driver, words, 0.5).await?;

        Ok(json!({
            "url": current_url,
            "title": current_title,
            "readable_words": words,
        }))
    }

    async fn cmd_snapshot(
        &mut self,
        interactive_only: bool,
        delta: bool,
        max_depth: Option<usize>,
    ) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
        let res = match capture_snapshot(
            &self.cdp,
            &self.frame_tree,
            &mut self.snapshot_store,
            SnapshotOpts {
                interactive_only,
                delta,
                max_depth,
            },
        )
        .await
        {
            Ok(v) => v,
            Err(err) => return Err(self.map_main_session_err(err)),
        };
        if self.last_url.as_deref() != Some(res.url.as_str()) {
            self.last_url = Some(res.url.clone());
            let _ = self.persist_meta();
        }

        if self.preset_state.is_none() {
            self.maybe_auto_attach_for_url(&res.url)?;
        }
        if self.preset_state.is_some() {
            // Reuse observed URLs + AX texts collected during snapshot capture (zero extra CDP calls).
            let _ =
                self.evaluate_signals_split(&res.url, &res.observed_urls, &res.observed_ax_texts);
        }
        self.record_explore_snapshot(&res.url, &res.title, res.ref_count);

        serde_json::to_value(res).map_err(|err| {
            AppError::new(
                ErrorCode::DaemonError,
                format!("failed to serialize snapshot result: {err}"),
            )
        })
    }

    async fn cmd_get(
        &mut self,
        kind: GetKind,
        ref_id: Option<&str>,
        attr: Option<&str>,
    ) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
        match kind {
            GetKind::Url => {
                let (url, _) = match self.read_url_and_title().await {
                    Ok(v) => v,
                    Err(err) => return Err(self.map_main_session_err(err)),
                };
                self.last_url = Some(url.clone());
                let _ = self.persist_meta();
                Ok(json!({ "kind": "url", "value": url }))
            }
            GetKind::Title => {
                let (_, title) = match self.read_url_and_title().await {
                    Ok(v) => v,
                    Err(err) => return Err(self.map_main_session_err(err)),
                };
                Ok(json!({ "kind": "title", "value": title }))
            }
            GetKind::Text => {
                let entry = self.lookup_live_ref(ref_id)?;
                let text = self.get_ref_text(&entry).await?;
                Ok(json!({ "kind": "text", "ref_id": entry.ref_id, "value": text }))
            }
            GetKind::Value => {
                let entry = self.lookup_live_ref(ref_id)?;
                let val = self.get_ref_value(&entry).await?;
                Ok(json!({ "kind": "value", "ref_id": entry.ref_id, "value": val }))
            }
            GetKind::Attr => {
                let entry = self.lookup_live_ref(ref_id)?;
                let attr_name = attr.filter(|s| !s.is_empty()).ok_or_else(|| {
                    AppError::new(
                        ErrorCode::InvalidArgs,
                        "`get attr` requires an attribute name",
                    )
                    .with_hint("Usage: manual-browser get attr <@ref> <attr>")
                })?;
                let val = self.get_ref_attr(&entry, attr_name).await?;
                Ok(json!({
                    "kind": "attr",
                    "ref_id": entry.ref_id,
                    "attr": attr_name,
                    "value": val,
                }))
            }
            GetKind::Box => {
                let entry = self.lookup_live_ref(ref_id)?;
                let transform =
                    resolve_frame_transform(&self.cdp, &self.frame_tree, &entry.key.session_id)
                        .await
                        .map_err(|err| self.map_action_err(err))?;
                let box_res = match self
                    .cdp
                    .dom_get_box_model(&entry.key.session_id, entry.key.backend_dom_node_id)
                    .await
                {
                    Ok(v) => v,
                    Err(err) => {
                        return Err(self.map_ref_cdp_err(
                            &entry.key.session_id,
                            err,
                            &format!("DOM.getBoxModel failed for {}", entry.ref_id),
                        ));
                    }
                };
                let local_rect = crate::snapshot::tree::extract_quad_rect(&box_res, true)
                    .ok_or_else(|| {
                        AppError::new(
                            ErrorCode::StaleRef,
                            format!("ref {} has an empty box model", entry.ref_id),
                        )
                        .with_hint("Re-run `manual-browser snapshot` to refresh refs.")
                    })?;
                let rect = translate_and_clip(local_rect, &transform).ok_or_else(|| {
                    AppError::new(
                        ErrorCode::StaleRef,
                        format!("ref {} is clipped outside its iframe", entry.ref_id),
                    )
                    .with_hint("Re-run `manual-browser snapshot` to refresh refs.")
                })?;
                Ok(json!({
                    "kind": "box",
                    "ref_id": entry.ref_id,
                    "x": rect.x,
                    "y": rect.y,
                    "width": rect.width,
                    "height": rect.height,
                    "value": {
                        "x": rect.x,
                        "y": rect.y,
                        "width": rect.width,
                        "height": rect.height,
                    },
                }))
            }
        }
    }

    fn lookup_live_ref(&self, ref_id: Option<&str>) -> Result<RefEntry, AppError> {
        let id = ref_id.filter(|s| !s.is_empty()).ok_or_else(|| {
            AppError::new(
                ErrorCode::InvalidArgs,
                "this `get` command requires a <@ref>",
            )
        })?;
        let entry = self.snapshot_store.get(id).cloned().ok_or_else(|| {
            AppError::new(ErrorCode::UnknownRef, format!("unknown ref: {id}"))
                .with_hint("Run `manual-browser snapshot` to inspect available refs.")
        })?;
        if !self.frame_tree.has_session(&entry.key.session_id) {
            return Err(AppError::new(
                ErrorCode::StaleRef,
                format!(
                    "ref {id} belongs to detached session {}",
                    entry.key.session_id
                ),
            )
            .with_hint("Re-run `manual-browser snapshot` to refresh refs."));
        }
        Ok(entry)
    }

    fn ax_frame_id_for_ref<'a>(&self, entry: &'a RefEntry) -> Option<&'a str> {
        if entry.key.session_id == self.frame_tree.page_session_id()
            && !entry.key.frame_id.is_empty()
            && entry.key.frame_id != self.frame_tree.main_frame_id()
        {
            Some(entry.key.frame_id.as_str())
        } else {
            None
        }
    }

    async fn fetch_live_ax_tree_for_ref(&mut self, entry: &RefEntry) -> Result<Value, AppError> {
        let frame_id = self.ax_frame_id_for_ref(entry).map(ToString::to_string);
        match self
            .cdp
            .ax_get_full_tree(&entry.key.session_id, frame_id.as_deref(), None)
            .await
        {
            Ok(raw) => Ok(raw),
            Err(err) => Err(self.map_ref_cdp_err(
                &entry.key.session_id,
                err,
                &format!("Accessibility.getFullAXTree failed for {}", entry.ref_id),
            )),
        }
    }

    fn stale_ref_error(ref_id: &str, reason: &str) -> AppError {
        AppError::new(ErrorCode::StaleRef, format!("ref {ref_id} {reason}"))
            .with_hint("Re-run `manual-browser snapshot` to refresh refs.")
    }

    async fn get_ref_text(&mut self, entry: &RefEntry) -> Result<String, AppError> {
        let ax_raw = self.fetch_live_ax_tree_for_ref(entry).await?;
        if find_live_ax_node(&ax_raw, entry.key.backend_dom_node_id).is_none() {
            return Err(Self::stale_ref_error(
                &entry.ref_id,
                "is no longer present in the accessibility tree",
            ));
        }

        if let Some(text) = find_ax_text(&ax_raw, entry.key.backend_dom_node_id) {
            if !text.is_empty() {
                return Ok(text);
            }
        }

        match self
            .cdp
            .send(
                Some(&entry.key.session_id),
                "DOM.describeNode",
                json!({
                    "backendNodeId": entry.key.backend_dom_node_id,
                    "depth": -1,
                    "pierce": true,
                }),
            )
            .await
        {
            Ok(desc) => {
                if let Some(node) = desc.get("node") {
                    let mut out = String::new();
                    collect_dom_text(node, &mut out);
                    return Ok(out.trim().to_string());
                }
            }
            Err(err)
                if entry.key.session_id == self.frame_tree.page_session_id()
                    && is_session_gone_error(&err) =>
            {
                return Err(self.map_main_session_err(err));
            }
            Err(_) => {}
        }

        Ok(String::new())
    }

    async fn get_ref_value(&mut self, entry: &RefEntry) -> Result<String, AppError> {
        let ax_raw = self.fetch_live_ax_tree_for_ref(entry).await?;
        let Some(node) = find_live_ax_node(&ax_raw, entry.key.backend_dom_node_id) else {
            return Err(Self::stale_ref_error(
                &entry.ref_id,
                "is no longer present in the accessibility tree",
            ));
        };

        if let Some(val) = node.pointer("/value/value") {
            match val {
                Value::String(s) => return Ok(s.clone()),
                Value::Number(n) => return Ok(n.to_string()),
                Value::Bool(b) => return Ok(b.to_string()),
                _ => {}
            }
        }

        // Real Chrome omits `value` on live empty form controls; do NOT fall back to stale HTML attributes.
        let ax_role = node
            .pointer("/role/value")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if is_live_value_control_role(&entry.role) || is_live_value_control_role(ax_role) {
            return Ok(String::new());
        }

        Ok(self
            .get_ref_attr_from_dom(entry, "value")
            .await?
            .unwrap_or_default())
    }

    async fn get_ref_attr(
        &mut self,
        entry: &RefEntry,
        attr_name: &str,
    ) -> Result<Option<String>, AppError> {
        let ax_raw = self.fetch_live_ax_tree_for_ref(entry).await?;
        if find_live_ax_node(&ax_raw, entry.key.backend_dom_node_id).is_none() {
            return Err(Self::stale_ref_error(
                &entry.ref_id,
                "is no longer present in the accessibility tree",
            ));
        }

        self.get_ref_attr_from_dom(entry, attr_name).await
    }

    async fn get_ref_attr_from_dom(
        &mut self,
        entry: &RefEntry,
        attr_name: &str,
    ) -> Result<Option<String>, AppError> {
        let desc = match self
            .cdp
            .dom_describe_node(&entry.key.session_id, entry.key.backend_dom_node_id)
            .await
        {
            Ok(v) => v,
            Err(err) => {
                return Err(self.map_ref_cdp_err(
                    &entry.key.session_id,
                    err,
                    &format!("DOM.describeNode failed for {}", entry.ref_id),
                ));
            }
        };
        let Some(node) = desc.get("node") else {
            return Ok(None);
        };

        if let Some(node_id) = node.get("nodeId").and_then(Value::as_i64) {
            if node_id > 0 {
                match self
                    .cdp
                    .dom_get_attributes(&entry.key.session_id, node_id)
                    .await
                {
                    Ok(attrs) => {
                        return Ok(find_attr_pair(&attrs, attr_name).map(ToString::to_string));
                    }
                    Err(err)
                        if entry.key.session_id == self.frame_tree.page_session_id()
                            && is_session_gone_error(&err) =>
                    {
                        return Err(self.map_main_session_err(err));
                    }
                    Err(_) => {}
                }
            }
        }

        let inline_attrs: Vec<String> = node
            .get("attributes")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Ok(find_attr_pair(&inline_attrs, attr_name).map(ToString::to_string))
    }

    async fn refresh_refs_for_annotation(
        &mut self,
        full_page_scroll: Option<(f64, f64)>,
    ) -> Result<Vec<RefEntry>, AppError> {
        let main_sid = self.frame_tree.page_session_id().to_string();
        let mut entries: Vec<RefEntry> =
            self.snapshot_store.entries().into_iter().cloned().collect();
        let mut transforms: HashMap<String, Option<FrameTransform>> = HashMap::new();

        for entry in &entries {
            if transforms.contains_key(&entry.key.session_id) {
                continue;
            }
            if !self.frame_tree.has_session(&entry.key.session_id) {
                transforms.insert(entry.key.session_id.clone(), None);
                continue;
            }
            match resolve_frame_transform(&self.cdp, &self.frame_tree, &entry.key.session_id).await
            {
                Ok(tr) => {
                    transforms.insert(entry.key.session_id.clone(), Some(tr));
                }
                Err(err) if is_session_gone_error(&err) && entry.key.session_id == main_sid => {
                    return Err(self.map_main_session_err(err));
                }
                Err(_) => {
                    transforms.insert(entry.key.session_id.clone(), None);
                }
            }
        }

        let tasks: Vec<(usize, String, i64, Option<FrameTransform>)> = entries
            .iter()
            .enumerate()
            .map(|(idx, entry)| {
                let tr = transforms.get(&entry.key.session_id).and_then(Clone::clone);
                (
                    idx,
                    entry.key.session_id.clone(),
                    entry.key.backend_dom_node_id,
                    tr,
                )
            })
            .collect();

        let results = stream::iter(tasks)
            .map(|(idx, sid, bid, transform)| {
                let cdp = self.cdp.clone();
                async move {
                    let Some(tr) = transform else {
                        return (idx, sid, Ok(None));
                    };
                    match cdp.dom_get_box_model(&sid, bid).await {
                        Ok(val) => {
                            let rect = extract_quad_rect(&val, true)
                                .and_then(|local_rect| translate_and_clip(local_rect, &tr))
                                .map(|mut r| {
                                    if let Some((sx, sy)) = full_page_scroll {
                                        r.x += sx;
                                        r.y += sy;
                                    }
                                    r
                                });
                            (idx, sid, Ok(rect))
                        }
                        Err(err) => (idx, sid, Err(err)),
                    }
                }
            })
            .buffer_unordered(ANNOTATION_BOX_CONCURRENCY)
            .collect::<Vec<_>>()
            .await;

        for (idx, sid, res) in results {
            match res {
                Ok(rect) => {
                    entries[idx].viewport_box = rect;
                }
                Err(err) => {
                    if sid == main_sid && is_session_gone_error(&err) {
                        return Err(self.map_main_session_err(err));
                    }
                    entries[idx].viewport_box = None;
                }
            }
        }

        Ok(entries)
    }

    async fn cmd_screenshot(
        &mut self,
        explicit_path: Option<PathBuf>,
        full_page: bool,
        annotate: bool,
        timeout_ms: Option<u64>,
    ) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
        let main_sid = self.frame_tree.page_session_id().to_string();
        let target_id = self.frame_tree.target_id().to_string();

        let capture_timeout_ms = timeout_ms.unwrap_or(DEFAULT_SCREENSHOT_TIMEOUT_MS).max(1);
        let capture_timeout = Duration::from_millis(capture_timeout_ms);
        let deadline = tokio::time::Instant::now() + capture_timeout;
        let stall_probe = if full_page {
            SCREENSHOT_STALL_PROBE_FULL_PAGE
        } else {
            SCREENSHOT_STALL_PROBE_VIEWPORT
        };
        let initial_timeout = if capture_timeout > stall_probe {
            stall_probe
        } else {
            (capture_timeout / 2).max(Duration::from_millis(1))
        };
        let b64 = match self
            .cdp
            .page_capture_screenshot_with_timeout(&main_sid, "png", full_page, initial_timeout)
            .await
        {
            Ok(v) => v,
            Err(err) if err.code == ErrorCode::ConnectTimeout => {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    return Err(AppError::new(
                        ErrorCode::ConnectTimeout,
                        format!("timed out after {capture_timeout_ms}ms capturing screenshot"),
                    )
                    .with_hint(
                        "Ensure the Chrome window is visible on the active desktop/Space or increase --timeout.",
                    ));
                }
                // Wake the target at most once when the silent screenshot probe stalls.
                if let Err(wake_err) = self.cdp.page_bring_to_front(&main_sid).await {
                    if is_method_not_found(&wake_err) {
                        let _ = self.cdp.activate_target(&target_id).await;
                    }
                }
                if !is_debug_instant() {
                    let settle = SCREENSHOT_WAKE_SETTLE.min(remaining);
                    if !settle.is_zero() {
                        tokio::time::sleep(settle).await;
                    }
                }
                let retry_timeout = deadline
                    .saturating_duration_since(tokio::time::Instant::now())
                    .max(Duration::from_millis(1));
                match self
                    .cdp
                    .page_capture_screenshot_with_timeout(
                        &main_sid,
                        "png",
                        full_page,
                        retry_timeout,
                    )
                    .await
                {
                    Ok(v) => v,
                    Err(retry_err) if retry_err.code == ErrorCode::ConnectTimeout => {
                        return Err(AppError::new(
                            ErrorCode::ConnectTimeout,
                            format!("timed out after {capture_timeout_ms}ms capturing screenshot"),
                        )
                        .with_hint(
                            "Ensure the Chrome window is visible on the active desktop/Space or increase --timeout.",
                        ));
                    }
                    Err(retry_err) => return Err(self.map_main_session_err(retry_err)),
                }
            }
            Err(err) => return Err(self.map_main_session_err(err)),
        };
        let cleaned: String = b64.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        let raw_png = base64::engine::general_purpose::STANDARD
            .decode(cleaned)
            .map_err(|err| {
                AppError::new(
                    ErrorCode::CdpError,
                    format!("failed to decode screenshot base64 payload: {err}"),
                )
            })?;

        let (png_width, png_height) = read_png_dimensions(&raw_png)?;

        let final_png = if annotate {
            if self.snapshot_store.entries().is_empty() {
                if let Err(err) = capture_snapshot(
                    &self.cdp,
                    &self.frame_tree,
                    &mut self.snapshot_store,
                    SnapshotOpts {
                        interactive_only: true,
                        delta: false,
                        max_depth: None,
                    },
                )
                .await
                {
                    return Err(self.map_main_session_err(err));
                }
            }
            let metrics = match self.cdp.page_get_layout_metrics(&main_sid).await {
                Ok(v) => v,
                Err(err) => return Err(self.map_main_session_err(err)),
            };
            let ((css_viewport_width, _css_viewport_height), layout_dpr) =
                parse_layout_metrics(&metrics);
            let scroll_offset = parse_scroll_offset(&metrics);
            let content_width = parse_content_size(&metrics).map(|(w, _)| w);
            let expected_css_width = if full_page {
                content_width.map_or(css_viewport_width, |cw| cw.max(css_viewport_width))
            } else {
                css_viewport_width
            };
            // Real Chrome's Page.getLayoutMetrics omits devicePixelRatio (defaults to 1.0);
            // derive the actual physical-to-CSS pixel ratio from the captured PNG header width.
            let effective_dpr = if expected_css_width > 0.0 {
                png_width as f64 / expected_css_width
            } else {
                layout_dpr
            };
            let full_page_scroll = if full_page { Some(scroll_offset) } else { None };
            let refs = self.refresh_refs_for_annotation(full_page_scroll).await?;
            annotate_png(&raw_png, &refs, effective_dpr)?
        } else {
            raw_png
        };

        let out_path = match explicit_path {
            Some(p) => p,
            None => {
                let dir = screenshots_dir(&self.home);
                std::fs::create_dir_all(&dir).map_err(|err| {
                    AppError::new(
                        ErrorCode::DaemonError,
                        format!("failed to create screenshots dir {}: {err}", dir.display()),
                    )
                })?;
                let suffix = &Uuid::new_v4().simple().to_string()[..8];
                dir.join(format!(
                    "{}-{}-{suffix}.png",
                    self.session.as_str(),
                    now_unix_ms()
                ))
            }
        };

        if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|err| {
                AppError::new(
                    ErrorCode::DaemonError,
                    format!(
                        "failed to create screenshot parent dir {}: {err}",
                        parent.display()
                    ),
                )
            })?;
        }

        std::fs::write(&out_path, &final_png).map_err(|err| {
            AppError::new(
                ErrorCode::DaemonError,
                format!("failed to write screenshot {}: {err}", out_path.display()),
            )
        })?;

        Ok(json!({
            "path": out_path.to_string_lossy(),
            "width": png_width,
            "height": png_height,
            "annotated": annotate,
        }))
    }

    async fn preflight_ref_write(
        &mut self,
        command: ActionCommand,
        ref_id: &str,
        req_timeout_ms: u64,
    ) -> Result<(String, Option<Vec<String>>), AppError> {
        self.ensure_target_alive()?;
        let current_url = self.read_live_url_for_guard().await?;
        if self.preset_state.is_none() {
            self.maybe_auto_attach_for_url(&current_url)?;
        }

        let Some(ref state) = self.preset_state else {
            return Ok((current_url, None));
        };
        let has_action_rules = !state.handle().compiled().action_rules.is_empty();
        self.check_pre_write_handoff(&current_url).await?;

        let matched_rules = if has_action_rules {
            let entry = self.lookup_live_ref(Some(ref_id))?;
            let ax_raw = self.fetch_live_ax_tree_for_ref(&entry).await?;
            let Some(live_node) = find_live_ax_node(&ax_raw, entry.key.backend_dom_node_id) else {
                return Err(Self::stale_ref_error(
                    &entry.ref_id,
                    "is no longer present in the accessibility tree",
                ));
            };
            let live_role = live_node
                .pointer("/role/value")
                .and_then(Value::as_str)
                .unwrap_or(&entry.role)
                .to_string();
            let live_name = live_node
                .pointer("/name/value")
                .and_then(Value::as_str)
                .unwrap_or(&entry.name)
                .to_string();
            let action_target = ActionTarget {
                command,
                current_url: &current_url,
                ref_id: Some(ref_id),
                role: Some(&live_role),
                name: Some(&live_name),
                key: None,
            };
            self.enforce_write_pre(req_timeout_ms, Some(&action_target))
                .await?
        } else {
            self.enforce_write_pre(req_timeout_ms, None).await?
        };

        Ok((current_url, matched_rules))
    }

    async fn cmd_click(&mut self, ref_id: &str, req_timeout_ms: u64) -> Result<Value, AppError> {
        let (current_url, matched_rules) = self
            .preflight_ref_write(ActionCommand::Click, ref_id, req_timeout_ms)
            .await?;
        let driver = CdpInputDriver::new(self.cdp.clone(), self.frame_tree.page_session_id());
        let target = match resolve_and_guard_target(
            &self.cdp,
            &self.frame_tree,
            &self.snapshot_store,
            &mut self.human,
            &driver,
            ref_id,
        )
        .await
        {
            Ok(t) => t,
            Err(err) => return Err(self.map_action_err(err)),
        };
        self.commit_budget(matched_rules.as_deref())?;
        if let Err(err) = self
            .human
            .click_point(
                &driver,
                target.target_point,
                target.box_rect,
                target.nearby_scan_hint,
            )
            .await
        {
            return Err(self.map_main_session_err(err));
        }
        self.record_explore_interaction(
            "click",
            &current_url,
            Some(&target.entry.role),
            Some(&target.entry.name),
            target.entry.input_type.as_deref(),
            None,
            true,
        )
        .await;
        Ok(json!({
            "ref_id": ref_id,
            "x": target.target_point.0,
            "y": target.target_point.1,
        }))
    }

    async fn cmd_dblclick(&mut self, ref_id: &str, req_timeout_ms: u64) -> Result<Value, AppError> {
        let (current_url, matched_rules) = self
            .preflight_ref_write(ActionCommand::Dblclick, ref_id, req_timeout_ms)
            .await?;
        let driver = CdpInputDriver::new(self.cdp.clone(), self.frame_tree.page_session_id());
        let target = match resolve_and_guard_target(
            &self.cdp,
            &self.frame_tree,
            &self.snapshot_store,
            &mut self.human,
            &driver,
            ref_id,
        )
        .await
        {
            Ok(t) => t,
            Err(err) => return Err(self.map_action_err(err)),
        };
        self.commit_budget(matched_rules.as_deref())?;
        if let Err(err) = self
            .human
            .dblclick_point(&driver, target.target_point, target.box_rect)
            .await
        {
            return Err(self.map_main_session_err(err));
        }
        self.record_explore_interaction(
            "dblclick",
            &current_url,
            Some(&target.entry.role),
            Some(&target.entry.name),
            target.entry.input_type.as_deref(),
            None,
            true,
        )
        .await;
        Ok(json!({
            "ref_id": ref_id,
            "x": target.target_point.0,
            "y": target.target_point.1,
        }))
    }

    async fn cmd_hover(&mut self, ref_id: &str, req_timeout_ms: u64) -> Result<Value, AppError> {
        let (current_url, matched_rules) = self
            .preflight_ref_write(ActionCommand::Hover, ref_id, req_timeout_ms)
            .await?;
        let driver = CdpInputDriver::new(self.cdp.clone(), self.frame_tree.page_session_id());
        let target = match resolve_and_guard_target(
            &self.cdp,
            &self.frame_tree,
            &self.snapshot_store,
            &mut self.human,
            &driver,
            ref_id,
        )
        .await
        {
            Ok(t) => t,
            Err(err) => return Err(self.map_action_err(err)),
        };
        self.commit_budget(matched_rules.as_deref())?;
        if let Err(err) = self
            .human
            .hover_point(&driver, target.target_point, target.box_rect)
            .await
        {
            return Err(self.map_main_session_err(err));
        }
        self.record_explore_interaction(
            "hover",
            &current_url,
            Some(&target.entry.role),
            Some(&target.entry.name),
            target.entry.input_type.as_deref(),
            None,
            false,
        )
        .await;
        Ok(json!({
            "ref_id": ref_id,
            "x": target.target_point.0,
            "y": target.target_point.1,
        }))
    }

    async fn cmd_fill(
        &mut self,
        ref_id: &str,
        text: &str,
        req_timeout_ms: u64,
    ) -> Result<Value, AppError> {
        let (current_url, matched_rules) = self
            .preflight_ref_write(ActionCommand::Fill, ref_id, req_timeout_ms)
            .await?;
        let driver = CdpInputDriver::new(self.cdp.clone(), self.frame_tree.page_session_id());
        let target = match resolve_and_guard_target(
            &self.cdp,
            &self.frame_tree,
            &self.snapshot_store,
            &mut self.human,
            &driver,
            ref_id,
        )
        .await
        {
            Ok(t) => t,
            Err(err) => return Err(self.map_action_err(err)),
        };
        self.commit_budget(matched_rules.as_deref())?;
        if let Err(err) = self
            .human
            .click_point(
                &driver,
                target.target_point,
                target.box_rect,
                target.nearby_scan_hint,
            )
            .await
        {
            return Err(self.map_main_session_err(err));
        }
        if let Err(err) = self.human.select_all_and_clear(&driver).await {
            return Err(self.map_main_session_err(err));
        }
        if let Err(err) = self
            .human
            .type_text(&driver, text, target.suppress_typos)
            .await
        {
            return Err(self.map_main_session_err(err));
        }
        // Privacy: never record `fill` input text in the exploration journal.
        self.record_explore_interaction(
            "fill",
            &current_url,
            Some(&target.entry.role),
            Some(&target.entry.name),
            target.entry.input_type.as_deref(),
            None,
            false,
        )
        .await;
        Ok(json!({
            "ref_id": ref_id,
            "length": text.chars().count(),
            "suppress_typos": target.suppress_typos,
        }))
    }

    async fn cmd_type(
        &mut self,
        ref_id: &str,
        text: &str,
        req_timeout_ms: u64,
    ) -> Result<Value, AppError> {
        let (current_url, matched_rules) = self
            .preflight_ref_write(ActionCommand::Type, ref_id, req_timeout_ms)
            .await?;
        let driver = CdpInputDriver::new(self.cdp.clone(), self.frame_tree.page_session_id());
        let target = match resolve_and_guard_target(
            &self.cdp,
            &self.frame_tree,
            &self.snapshot_store,
            &mut self.human,
            &driver,
            ref_id,
        )
        .await
        {
            Ok(t) => t,
            Err(err) => return Err(self.map_action_err(err)),
        };
        self.commit_budget(matched_rules.as_deref())?;
        if let Err(err) = self
            .human
            .click_point(
                &driver,
                target.target_point,
                target.box_rect,
                target.nearby_scan_hint,
            )
            .await
        {
            return Err(self.map_main_session_err(err));
        }
        if let Err(err) = self.human.move_caret_to_end(&driver).await {
            return Err(self.map_main_session_err(err));
        }
        if let Err(err) = self
            .human
            .type_text(&driver, text, target.suppress_typos)
            .await
        {
            return Err(self.map_main_session_err(err));
        }
        // Privacy: never record `type` input text in the exploration journal.
        self.record_explore_interaction(
            "type",
            &current_url,
            Some(&target.entry.role),
            Some(&target.entry.name),
            target.entry.input_type.as_deref(),
            None,
            false,
        )
        .await;
        Ok(json!({
            "ref_id": ref_id,
            "length": text.chars().count(),
            "suppress_typos": target.suppress_typos,
        }))
    }

    async fn cmd_press(&mut self, key: &str, req_timeout_ms: u64) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
        let current_url = self.read_live_url_for_guard().await?;
        if self.preset_state.is_none() {
            self.maybe_auto_attach_for_url(&current_url)?;
        }

        let mut focused_role_name: Option<(String, String)> = None;
        let matched_rules = if let Some(ref state) = self.preset_state {
            let needs_focus = state.handle().compiled().action_rules.iter().any(|rule| {
                rule.commands.contains(&ActionCommand::Press)
                    && rule
                        .match_key
                        .iter()
                        .any(|expected| expected.eq_ignore_ascii_case(key.trim()))
                    && (!rule.match_role.is_empty() || rule.match_name_regex.is_some())
            });
            self.check_pre_write_handoff(&current_url).await?;
            if needs_focus {
                focused_role_name = match collect_focused_ax_node(&self.cdp, &self.frame_tree).await
                {
                    Ok(v) => v,
                    Err(err) => return Err(self.map_main_session_err(err)),
                };
            }
            let target = ActionTarget {
                command: ActionCommand::Press,
                current_url: &current_url,
                ref_id: None,
                role: focused_role_name.as_ref().map(|(r, _)| r.as_str()),
                name: focused_role_name.as_ref().map(|(_, n)| n.as_str()),
                key: Some(key),
            };
            self.enforce_write_pre(req_timeout_ms, Some(&target))
                .await?
        } else {
            None
        };

        let driver = CdpInputDriver::new(self.cdp.clone(), self.frame_tree.page_session_id());
        if let Err(err) = self.human.press_key(&driver, key).await {
            return Err(self.map_main_session_err(err));
        }
        self.commit_budget(matched_rules.as_deref())?;
        self.record_explore_interaction(
            "press",
            &current_url,
            focused_role_name.as_ref().map(|(r, _)| r.as_str()),
            focused_role_name.as_ref().map(|(_, n)| n.as_str()),
            None,
            Some(key),
            true,
        )
        .await;
        Ok(json!({ "key": key }))
    }

    async fn cmd_scroll(
        &mut self,
        direction: ScrollDirection,
        px: Option<f64>,
        req_timeout_ms: u64,
    ) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
        let amount = px.unwrap_or(DEFAULT_SCROLL_PX);
        if !amount.is_finite() || amount < 0.0 || amount > MAX_SCROLL_DISTANCE_PX {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                format!(
                    "scroll distance must be a finite number between 0 and {MAX_SCROLL_DISTANCE_PX}, got {amount}"
                ),
            ));
        }

        let current_url = self.read_live_url_for_guard().await?;
        if self.preset_state.is_none() {
            self.maybe_auto_attach_for_url(&current_url)?;
        }
        let matched_rules = if self.preset_state.is_some() {
            self.check_pre_write_handoff(&current_url).await?;
            self.enforce_write_pre(req_timeout_ms, None).await?
        } else {
            None
        };

        let main_sid = self.frame_tree.page_session_id().to_string();
        match self.cdp.page_get_layout_metrics(&main_sid).await {
            Ok(metrics) => {
                let ((vw, vh), _dpr) = parse_layout_metrics(&metrics);
                self.human.ensure_cursor_initialized(vw, vh);
            }
            Err(err) if is_session_gone_error(&err) => {
                return Err(self.map_main_session_err(err));
            }
            Err(_) => {}
        }

        let (dx, dy) = match direction {
            ScrollDirection::Down => (0.0, amount),
            ScrollDirection::Up => (0.0, -amount),
            ScrollDirection::Right => (amount, 0.0),
            ScrollDirection::Left => (-amount, 0.0),
        };

        let driver = CdpInputDriver::new(self.cdp.clone(), main_sid);
        if let Err(err) = self.human.scroll_pulsed(&driver, dx, dy).await {
            return Err(self.map_main_session_err(err));
        }
        self.commit_budget(matched_rules.as_deref())?;
        self.record_explore_interaction("scroll", &current_url, None, None, None, None, false)
            .await;

        Ok(json!({
            "direction": direction,
            "px": amount,
            "dx": dx,
            "dy": dy,
        }))
    }

    async fn cmd_wait(
        &mut self,
        ms: Option<u64>,
        text: Option<&str>,
        timeout_ms: Option<u64>,
    ) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
        if let Some(substr) = text {
            let timeout = Duration::from_millis(timeout_ms.unwrap_or(30_000));
            let deadline = tokio::time::Instant::now() + timeout;
            loop {
                self.sync_events().await?;
                self.ensure_target_alive()?;

                let mut found = false;
                let has_preset = self.preset_state.is_some();
                let mut observed_urls = Vec::new();
                let mut observed_ax_texts = Vec::new();
                let mut main_url = self.last_url.clone().unwrap_or_default();

                let main_sid = self.frame_tree.page_session_id().to_string();
                let main_frame_id = self.frame_tree.main_frame_id().to_string();
                let child_sessions = self.frame_tree.child_sessions();
                let oopif_frame_ids: HashSet<String> =
                    child_sessions.iter().map(|c| c.frame_id.clone()).collect();

                let mut targets: Vec<(String, Option<String>)> = vec![(main_sid.clone(), None)];
                if let Ok(frame_tree_val) = self.cdp.page_get_frame_tree(&main_sid).await {
                    if has_preset {
                        if let Some(u) = frame_tree_val
                            .pointer("/frameTree/frame/url")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            main_url = u.to_string();
                            observed_urls.push(main_url.clone());
                        }
                        collect_frame_tree_urls(&frame_tree_val, &mut observed_urls);
                    }
                    let mut same_origin_ids = Vec::new();
                    collect_same_origin_frames(
                        &frame_tree_val,
                        &main_frame_id,
                        &oopif_frame_ids,
                        &mut same_origin_ids,
                    );
                    for fid in same_origin_ids {
                        targets.push((main_sid.clone(), Some(fid)));
                    }
                }
                for child in child_sessions {
                    if has_preset && !child.url.is_empty() && !observed_urls.contains(&child.url) {
                        observed_urls.push(child.url.clone());
                    }
                    targets.push((child.session_id, None));
                }
                for (sid, fid) in targets {
                    if let Ok(raw) = self.cdp.ax_get_full_tree(&sid, fid.as_deref(), None).await {
                        if has_preset {
                            observed_ax_texts.extend(extract_handoff_texts_from_ax(&raw));
                        }
                        if ax_tree_contains_text(&raw, substr) {
                            found = true;
                            if !has_preset {
                                break;
                            }
                        }
                    }
                }
                // Abort wait immediately if a CAPTCHA/login/handoff gate appears (never wait out gates).
                if has_preset {
                    if let Some((_, err)) =
                        self.evaluate_signals_split(&main_url, &observed_urls, &observed_ax_texts)
                    {
                        return Err(err);
                    }
                }
                if found {
                    self.record_explore_wait(&main_url, Some(substr), None, true);
                    return Ok(json!({ "matched": true, "text": substr }));
                }
                let now = tokio::time::Instant::now();
                if now >= deadline {
                    self.record_explore_wait(&main_url, Some(substr), None, false);
                    return Err(AppError::new(
                        ErrorCode::ConnectTimeout,
                        format!(
                            "timed out after {}ms waiting for text {:?}",
                            timeout.as_millis(),
                            substr
                        ),
                    ));
                }
                tokio::time::sleep(
                    deadline
                        .saturating_duration_since(now)
                        .min(WAIT_TEXT_POLL_INTERVAL),
                )
                .await;
            }
        }

        if let Some(duration_ms) = ms {
            tokio::time::sleep(Duration::from_millis(duration_ms)).await;
            if self.explore_recorder.is_some() {
                let mut url = self.last_url.clone().unwrap_or_default();
                if url.is_empty() || url.eq_ignore_ascii_case("about:blank") {
                    if let Ok((live_url, _)) = self.read_url_and_title().await {
                        url = live_url;
                    }
                }
                self.record_explore_wait(&url, None, Some(duration_ms), true);
            }
            return Ok(json!({ "waited_ms": duration_ms }));
        }

        Err(AppError::new(
            ErrorCode::InvalidArgs,
            "`wait` requires either <ms> or --text <substr>",
        ))
    }

    async fn live_owned_targets(&mut self) -> Result<Vec<TargetInfo>, AppError> {
        let all = self.cdp.get_targets().await?;
        let mut live = Vec::new();
        let mut kept_ids = Vec::new();
        let mut removed_ids = Vec::new();
        for tid in &self.owned_targets {
            if let Some(info) = all
                .iter()
                .find(|t| t.target_id == *tid && t.target_type == "page")
            {
                live.push(info.clone());
                kept_ids.push(tid.clone());
            } else {
                removed_ids.push(tid.clone());
            }
        }
        if kept_ids.len() != self.owned_targets.len() {
            self.owned_targets = kept_ids;
            let _ = self.persist_meta();
            if !self.is_owned_chrome {
                let _ = prune_external_window_targets(&self.home, &self.ws_url, &removed_ids).await;
            }
        }
        Ok(live)
    }

    async fn cmd_tab_list(&mut self) -> Result<Value, AppError> {
        let live = self.live_owned_targets().await?;
        let active_tid = if self.frame_tree.is_target_gone() {
            None
        } else {
            Some(self.frame_tree.target_id())
        };
        let tabs: Vec<Value> = live
            .iter()
            .enumerate()
            .map(|(index, t)| {
                json!({
                    "index": index,
                    "target_id": t.target_id,
                    "title": t.title,
                    "url": t.url,
                    "active": Some(t.target_id.as_str()) == active_tid,
                })
            })
            .collect();
        Ok(json!({ "tabs": tabs }))
    }

    async fn switch_frame_tree(
        &mut self,
        target_id: &str,
        last_url: Option<String>,
        focus: bool,
    ) -> Result<(), AppError> {
        let new_tree = attach_and_init_page(&self.cdp, target_id).await?;
        if focus {
            let _ = self.cdp.activate_target(target_id).await;
        }
        if !self.frame_tree.is_target_gone() && self.frame_tree.target_id() != target_id {
            let old_sid = self.frame_tree.page_session_id().to_string();
            let _ = self
                .cdp
                .send(
                    None,
                    "Target.detachFromTarget",
                    json!({ "sessionId": old_sid }),
                )
                .await;
        }
        self.frame_tree = new_tree;
        self.snapshot_store.reset_on_navigation();
        self.snapshot_store.set_last_nav_generation(0);
        self.last_url = last_url;
        let _ = self.persist_meta();
        Ok(())
    }

    async fn cmd_tab_new(
        &mut self,
        url: Option<&str>,
        focus: bool,
        req_timeout_ms: u64,
    ) -> Result<Value, AppError> {
        let initial_dest = url.filter(|u| !u.is_empty() && *u != "about:blank");
        // Validate auto-attach, nav policy, and budget BEFORE create_target so rejected calls leave zero orphan tabs.
        if let Some(dest) = initial_dest {
            self.maybe_auto_attach_for_url(dest)?;
            if let Some(ref state) = self.preset_state {
                if let NavPreDecision::Blocked(err) = state.evaluate_nav_pre(dest) {
                    return Err(err);
                }
            }
            self.check_budget_no_sleep(req_timeout_ms).await?;
        }

        let (target_id, window_id) = if !self.is_owned_chrome {
            create_external_dedicated_tab(
                &self.home,
                &self.ws_url,
                &self.cdp,
                &self.owned_targets,
                self.dedicated_window_id,
                focus,
            )
            .await?
        } else {
            let tid = self
                .cdp
                .create_target_with_options("about:blank", false, !focus)
                .await?;
            (tid, None)
        };
        if !self.is_owned_chrome {
            self.dedicated_window_id = window_id;
        }
        if !self.owned_targets.contains(&target_id) {
            self.owned_targets.push(target_id.clone());
        }

        self.switch_frame_tree(&target_id, Some("about:blank".to_string()), focus)
            .await?;

        if let Some(dest) = initial_dest {
            let nav_data = self.cmd_open(dest, req_timeout_ms).await?;
            return Ok(json!({
                "target_id": target_id,
                "url": nav_data["url"],
                "title": nav_data["title"],
            }));
        }

        Ok(json!({
            "target_id": target_id,
            "url": self.last_url,
        }))
    }

    async fn cmd_tab_use(&mut self, target: &str, focus: bool) -> Result<Value, AppError> {
        let live = self.live_owned_targets().await?;
        let chosen = live
            .iter()
            .find(|t| t.target_id == target)
            .or_else(|| target.parse::<usize>().ok().and_then(|idx| live.get(idx)))
            .cloned()
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::TabNotOwned,
                    format!(
                        "tab {target:?} is not owned by session {}",
                        self.session.as_str()
                    ),
                )
                .with_hint("Run `manual-browser tab list` to inspect tabs owned by this session.")
            })?;

        if chosen.target_id == self.frame_tree.target_id() && !self.frame_tree.is_target_gone() {
            if focus {
                let _ = self.cdp.activate_target(&chosen.target_id).await;
            }
            return Ok(json!({
                "target_id": chosen.target_id,
                "url": chosen.url,
                "title": chosen.title,
            }));
        }

        self.switch_frame_tree(&chosen.target_id, Some(chosen.url.clone()), focus)
            .await?;

        Ok(json!({
            "target_id": chosen.target_id,
            "url": chosen.url,
            "title": chosen.title,
        }))
    }

    async fn cmd_tab_close(&mut self, target_id: Option<String>) -> Result<Value, AppError> {
        let tid = match target_id {
            Some(explicit) => {
                if !self.owned_targets.iter().any(|id| id == &explicit) {
                    return Err(AppError::new(
                        ErrorCode::TabNotOwned,
                        format!(
                            "tab {explicit:?} is not owned by session {}",
                            self.session.as_str()
                        ),
                    )
                    .with_hint(
                        "Run `manual-browser tab list` to inspect tabs owned by this session.",
                    ));
                }
                explicit
            }
            None => {
                self.ensure_target_alive()?;
                self.frame_tree.target_id().to_string()
            }
        };

        let all = self.cdp.get_targets().await.unwrap_or_default();
        if all.iter().any(|t| t.target_id == tid) {
            let _ = self.cdp.close_target(&tid).await;
        }

        self.owned_targets.retain(|id| id != &tid);
        if tid == self.frame_tree.target_id() {
            let synthetic = CdpEvent {
                method: "Target.targetDestroyed".to_string(),
                session_id: None,
                params: json!({ "targetId": tid }),
            };
            self.frame_tree.apply_event(&synthetic);
            self.snapshot_store.reset_on_navigation();
        }
        let _ = self.persist_meta();
        if !self.is_owned_chrome {
            let _ =
                prune_external_window_targets(&self.home, &self.ws_url, std::slice::from_ref(&tid))
                    .await;
        }

        Ok(json!({ "closed": tid }))
    }

    async fn collect_tab_resume_signals(
        &self,
        frame_tree: &FrameSessionTree,
        fallback_url: &str,
    ) -> Result<TabResumeSignals, AppError> {
        let main_url = self
            .read_url_and_title_for_session(frame_tree.page_session_id())
            .await
            .ok()
            .map(|(u, _)| u.trim().to_string())
            .filter(|u| !u.is_empty())
            .or_else(|| {
                let trimmed = fallback_url.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            })
            .unwrap_or_default();

        let signals = collect_page_signals(&self.cdp, frame_tree).await?;
        // Never promote a subframe URL into main_url when the main frame URL is empty.
        let subframe_urls = signals
            .urls
            .into_iter()
            .filter(|u| main_url.is_empty() || u != &main_url)
            .collect();
        Ok(TabResumeSignals {
            main_url,
            subframe_urls,
            ax_texts: signals.ax_texts,
        })
    }

    async fn collect_inactive_tab_signals(
        &self,
        target_id: &str,
        fallback_url: &str,
    ) -> Result<Option<TabResumeSignals>, AppError> {
        let mut temp_rx = self.cdp.subscribe_events();
        let mut temp_tree = match attach_and_init_page(&self.cdp, target_id).await {
            Ok(tree) => tree,
            Err(err) if is_session_gone_error(&err) => return Ok(None),
            Err(err) => return Err(err),
        };

        let collect_res = async {
            while let Ok(ev) = temp_rx.try_recv() {
                temp_tree.apply_event(&ev);
            }
            let _ = drain_and_init_child_sessions(&self.cdp, &mut temp_tree).await;
            self.collect_tab_resume_signals(&temp_tree, fallback_url)
                .await
        }
        .await;

        for child in temp_tree.child_sessions() {
            let _ = self
                .cdp
                .send(
                    None,
                    "Target.detachFromTarget",
                    json!({ "sessionId": child.session_id }),
                )
                .await;
        }
        let _ = self
            .cdp
            .send(
                None,
                "Target.detachFromTarget",
                json!({ "sessionId": temp_tree.page_session_id() }),
            )
            .await;

        match collect_res {
            Ok(signals) => Ok(Some(signals)),
            Err(err) if is_session_gone_error(&err) => Ok(None),
            Err(err) => Err(err),
        }
    }

    async fn cmd_preset_resume(&mut self) -> Result<Value, AppError> {
        if self.preset_state.is_none() {
            return Ok(json!({
                "resumed": false,
                "preset": Value::Null,
                "cleared_handoff": Value::Null,
                "message": "no preset bound to this session",
            }));
        }

        let live = self.live_owned_targets().await?;
        let active_tid =
            (!self.frame_tree.is_target_gone()).then(|| self.frame_tree.target_id().to_string());

        let mut tabs_to_check: Vec<(String, TabResumeSignals)> = Vec::with_capacity(live.len());
        for target in &live {
            let signals = if active_tid.as_deref() == Some(target.target_id.as_str()) {
                match self
                    .collect_tab_resume_signals(&self.frame_tree, &target.url)
                    .await
                {
                    Ok(s) => s,
                    Err(err) if is_session_gone_error(&err) => {
                        let _ = self.map_main_session_err(err);
                        continue;
                    }
                    Err(err) => return Err(err),
                }
            } else {
                match self
                    .collect_inactive_tab_signals(&target.target_id, &target.url)
                    .await?
                {
                    Some(s) => s,
                    None => continue,
                }
            };
            tabs_to_check.push((target.target_id.clone(), signals));
        }

        // Check every tab without mutating `handoff_pending`, attributing any blocker accurately.
        let (preset_name, cleared) = {
            let state = self.preset_state.as_mut().expect("checked is_some");
            for (tid, sig) in &tabs_to_check {
                if let Some(err) = state.check_resume_blocker(
                    Some(tid.as_str()),
                    &sig.main_url,
                    &sig.subframe_urls,
                    &sig.ax_texts,
                ) {
                    return Err(err);
                }
            }
            let cleared = state.clear_handoff();
            (state.name().to_string(), cleared)
        };
        let _ = self.persist_meta();

        Ok(json!({
            "resumed": true,
            "preset": preset_name,
            "cleared_handoff": cleared,
            "checked_tabs": live.len(),
        }))
    }

    fn cmd_preset_status(&self) -> Value {
        match self.preset_state {
            Some(ref state) => {
                let mut payload = state.status_json(now_unix_ms());
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("bound".to_string(), json!(true));
                }
                payload
            }
            None => json!({ "bound": false }),
        }
    }

    fn cmd_explore_start(&mut self, fresh: bool) -> Result<Value, AppError> {
        self.enable_explore(fresh)?;
        Ok(self.cmd_explore_status())
    }

    fn cmd_explore_stop(&mut self) -> Result<Value, AppError> {
        self.exploring = false;
        self.explore_recorder = None;
        self.sync_effective_pace();
        self.persist_meta()?;
        Ok(self.cmd_explore_status())
    }

    async fn cmd_preset_verify_live(
        &mut self,
        name: &str,
        project_presets_dir: Option<&Path>,
    ) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
        let effective_project_dir = project_presets_dir.or(self.project_presets_dir.as_deref());
        let handle = load_preset_by_name(name, effective_project_dir, &self.home)?;

        let snapshot = match collect_live_page_audit_snapshot(&self.cdp, &self.frame_tree).await {
            Ok(s) => s,
            Err(err) => return Err(self.map_main_session_err(err)),
        };
        let main_url = if !snapshot.main_url.trim().is_empty() {
            snapshot.main_url
        } else {
            self.read_url_and_title()
                .await
                .map(|(u, _)| u)
                .unwrap_or_default()
        };

        let report = evaluate_live_audit(
            handle.compiled(),
            &main_url,
            &snapshot.subframe_urls,
            &snapshot.main_ax_texts,
            &snapshot.subframe_ax_texts,
            &snapshot.interactive_elements,
        );
        serde_json::to_value(&report).map_err(|err| {
            AppError::new(
                ErrorCode::DaemonError,
                format!("failed to serialize live audit report: {err}"),
            )
        })
    }

    async fn cmd_explore_capture(
        &mut self,
        note: Option<&str>,
        is_handoff_pending: bool,
    ) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
        let snapshot = match collect_live_page_audit_snapshot(&self.cdp, &self.frame_tree).await {
            Ok(s) => s,
            Err(err) => return Err(self.map_main_session_err(err)),
        };
        let (main_url, title) = match self.read_url_and_title().await {
            Ok((u, t)) => {
                let effective_url = if !u.trim().is_empty() {
                    u
                } else {
                    snapshot.main_url.clone()
                };
                (effective_url, t)
            }
            Err(_) => (snapshot.main_url.clone(), String::new()),
        };

        let Some((host, path_pattern)) = redact_url_for_explore(&main_url) else {
            return Err(AppError::new(
                ErrorCode::InvalidArgs,
                format!("cannot capture exploration snapshot on non-HTTP(S) URL {main_url:?}"),
            )
            .with_hint(
                "Navigate to an http:// or https:// page before running `preset explore capture`.",
            ));
        };

        let (delta_added, delta_removed) =
            self.compute_and_update_explore_delta(&host, &path_pattern, &snapshot.landmarks);

        let event = ExploreEvent::Capture {
            ts_ms: now_unix_ms(),
            seq: None,
            host: host.clone(),
            path_pattern: path_pattern.clone(),
            title: (!title.is_empty()).then(|| title.clone()),
            note: note.map(str::to_string),
            ref_count: snapshot.ref_count,
            landmarks: snapshot.landmarks.clone(),
            delta_added: delta_added.clone(),
            delta_removed: delta_removed.clone(),
        };

        let path = explore_journal_path(&self.home, &self.session);
        if let Some(ref mut recorder) = self.explore_recorder {
            recorder.record(event)?;
        } else if !is_handoff_pending {
            self.enable_explore(false)?;
            if let Some(ref mut recorder) = self.explore_recorder {
                recorder.record(event)?;
            }
        } else {
            // Preserve handoff lock invariants: append only without flipping `exploring`, `pace`, or `daemon.meta.json`.
            let mut temp_recorder = ExploreRecorder::new(&self.home, &self.session, false)?;
            temp_recorder.record(event)?;
        }

        Ok(json!({
            "host": host,
            "path_pattern": path_pattern,
            "title": (!title.is_empty()).then_some(title),
            "note": note,
            "ref_count": snapshot.ref_count,
            "landmark_count": snapshot.landmarks.len(),
            "landmarks": snapshot.landmarks,
            "delta_added": delta_added,
            "delta_removed": delta_removed,
            "journal_path": path.display().to_string(),
            "exploring": self.exploring,
        }))
    }

    fn cmd_explore_status(&self) -> Value {
        let path = explore_journal_path(&self.home, &self.session);
        let event_count = match self.explore_recorder {
            Some(ref rec) => rec.event_count(),
            None => std::fs::read_to_string(&path)
                .map(|raw| raw.lines().filter(|line| !line.trim().is_empty()).count())
                .unwrap_or(0),
        };
        json!({
            "exploring": self.exploring,
            "journal_path": path.display().to_string(),
            "event_count": event_count,
            "pace": self.human.pace(),
        })
    }

    fn cmd_status(&self) -> Value {
        let cursor = self.human.cursor();
        let active_tid = if self.frame_tree.is_target_gone() {
            None
        } else {
            Some(self.frame_tree.target_id())
        };
        let now_ms = now_unix_ms();
        let explore_path = self.exploring.then(|| {
            explore_journal_path(&self.home, &self.session)
                .display()
                .to_string()
        });
        json!({
            "session": self.session.as_str(),
            "pid": std::process::id(),
            "binary_version": env!("CARGO_PKG_VERSION"),
            "connection_mode": self.connection_mode,
            "owned_chrome": self.is_owned_chrome,
            "owned_chrome_pid": self.owned_chrome_pid,
            "window_id": self.dedicated_window_id,
            "owned_targets": self.owned_targets,
            "target_id": active_tid,
            "target_gone": self.frame_tree.is_target_gone(),
            "last_url": self.last_url,
            "pace": self.human.pace(),
            "explicit_pace": self.explicit_pace,
            "seed": self.human.seed(),
            "attention_state": self.human.attention().as_str(),
            "cursor": { "x": cursor.0, "y": cursor.1 },
            "preset": self.preset_state.as_ref().map(|s| s.status_json(now_ms)),
            "handoff_pending": self.preset_state.as_ref().and_then(|s| s.handoff_pending().cloned()),
            "exploring": self.exploring,
            "explore_journal_path": explore_path,
        })
    }

    async fn cleanup_on_close(&mut self, keep_tab: bool) {
        if self.is_owned_chrome {
            let _ = self
                .cdp
                .browser_close_with_timeout(Duration::from_secs(3))
                .await;
            if let Some(pid) = self.owned_chrome_pid {
                terminate_pid_gracefully(pid, CHROME_CLOSE_GRACE).await;
            }
            if let Some(ref dir) = self.isolated_dir {
                let _ = std::fs::remove_dir_all(dir);
            }
        } else if !keep_tab {
            let targets = self.owned_targets.clone();
            for tid in &targets {
                let _ = self
                    .cdp
                    .close_target_with_timeout(tid, Duration::from_secs(3))
                    .await;
            }
            let _ = prune_external_window_targets(&self.home, &self.ws_url, &targets).await;
        }
        remove_meta(&self.home, &self.session);
    }
}

/// Allocates an owned page target inside the single shared dedicated window for an external
/// Chrome instance, falling back to creating one dedicated window when none is live.
async fn create_external_dedicated_tab(
    home: &Path,
    ws_url: &str,
    cdp: &CdpClient,
    local_owned_targets: &[String],
    preferred_window_id: Option<i64>,
    focus: bool,
) -> Result<(String, Option<i64>), AppError> {
    let _lock = ExternalWindowLock::acquire(home, Duration::from_secs(5)).await?;

    let live_targets = cdp.get_targets().await.unwrap_or_default();
    let live_page_ids: Vec<String> = live_targets
        .iter()
        .filter(|t| t.target_type == "page")
        .map(|t| t.target_id.clone())
        .collect();
    let live_page_set: HashSet<&str> = live_page_ids.iter().map(String::as_str).collect();

    let registry_entry = read_external_window_entry(home, ws_url);
    let sibling_targets = collect_sibling_session_targets(home, ws_url);

    let mut candidates: Vec<String> = Vec::new();
    for source in [
        local_owned_targets,
        registry_entry
            .as_ref()
            .map(|e| e.target_ids.as_slice())
            .unwrap_or(&[]),
        sibling_targets.as_slice(),
    ] {
        for tid in source {
            if live_page_set.contains(tid.as_str())
                && !candidates.iter().any(|existing| existing == tid)
            {
                candidates.push(tid.clone());
            }
        }
    }

    let target_window = preferred_window_id.or_else(|| registry_entry.and_then(|e| e.window_id));
    let mut verified_anchor: Option<(String, i64)> = None;
    let mut first_verified_anchor: Option<(String, i64)> = None;
    let mut fallback_untyped_anchor: Option<String> = None;

    for cand in &candidates {
        match cdp.browser_get_window_for_target(cand).await {
            Ok(Some(wid)) => {
                if target_window == Some(wid) {
                    verified_anchor = Some((cand.clone(), wid));
                    break;
                }
                if first_verified_anchor.is_none() {
                    first_verified_anchor = Some((cand.clone(), wid));
                }
            }
            Ok(None) => {
                if fallback_untyped_anchor.is_none() {
                    fallback_untyped_anchor = Some(cand.clone());
                }
            }
            Err(_) => continue,
        }
    }

    let record_in_window = |wid: Option<i64>, new_tid: &str| {
        let mut live_plus_new = live_page_ids.clone();
        if !live_plus_new.iter().any(|id| id == new_tid) {
            live_plus_new.push(new_tid.to_string());
        }
        let _ = upsert_external_window_targets(
            home,
            ws_url,
            wid,
            &live_plus_new,
            &[new_tid.to_string()],
        );
    };

    if let Some((anchor_tid, mb_wid)) = verified_anchor.or(first_verified_anchor) {
        let tid = cdp
            .create_target_with_options("about:blank", false, !focus)
            .await?;
        match cdp.browser_get_window_for_target(&tid).await {
            Ok(Some(wid)) if wid == mb_wid => {
                record_in_window(Some(mb_wid), &tid);
                return Ok((tid, Some(mb_wid)));
            }
            Ok(Some(_other_wid)) => {
                // Chrome placed the tab in a foreign/personal window; remove it, focus the
                // dedicated window's anchor once, and retry in-window tab creation.
                let _ = cdp.close_target(&tid).await;
                let _ = cdp.activate_target(&anchor_tid).await;
                let retry_tid = cdp
                    .create_target_with_options("about:blank", false, !focus)
                    .await?;
                match cdp.browser_get_window_for_target(&retry_tid).await {
                    Ok(Some(wid)) if wid == mb_wid => {
                        record_in_window(Some(mb_wid), &retry_tid);
                        return Ok((retry_tid, Some(mb_wid)));
                    }
                    Ok(None) => {
                        record_in_window(Some(mb_wid), &retry_tid);
                        return Ok((retry_tid, Some(mb_wid)));
                    }
                    Ok(Some(_)) | Err(_) => {
                        let _ = cdp.close_target(&retry_tid).await;
                    }
                }
            }
            Ok(None) => {
                record_in_window(Some(mb_wid), &tid);
                return Ok((tid, Some(mb_wid)));
            }
            Err(_) => {
                let _ = cdp.close_target(&tid).await;
            }
        }
    } else if fallback_untyped_anchor.is_some() {
        let tid = cdp
            .create_target_with_options("about:blank", false, !focus)
            .await?;
        record_in_window(preferred_window_id, &tid);
        return Ok((tid, preferred_window_id));
    }

    // No live dedicated window exists (or verified retry failed): create one dedicated window.
    let tid = cdp
        .create_target_with_options("about:blank", true, false)
        .await?;
    let wid = cdp.browser_get_window_for_target(&tid).await.ok().flatten();
    let _ = replace_external_window_entry(home, ws_url, wid, std::slice::from_ref(&tid));
    Ok((tid, wid))
}

async fn resolve_connection(
    home: &Path,
    opts: &DaemonStartOpts,
    connect_timeout: Duration,
) -> Result<(String, bool, Option<u32>, Option<PathBuf>), AppError> {
    match &opts.connection_mode {
        ConnectionMode::DefaultReuse => {
            let active = read_default_chrome_active_port()?;
            let reach_timeout = connect_timeout.min(Duration::from_secs(2));
            verify_active_port_reachable(&active, reach_timeout).await?;
            Ok((active.ws_url(), false, None, None))
        }
        ConnectionMode::Cdp(endpoint) => {
            let ws_url = resolve_cdp_ws_url(endpoint, connect_timeout).await?;
            Ok((ws_url, false, None, None))
        }
        ConnectionMode::Profile(profile_arg) => {
            let user_data_dir = resolve_profile_dir(home, profile_arg);
            let launched = launch_isolated_chrome(&LaunchOptions {
                chrome_path: opts.chrome_path.clone(),
                user_data_dir,
                startup_timeout: connect_timeout,
            })
            .await?;
            Ok((launched.ws_url, true, Some(launched.child_pid), None))
        }
        ConnectionMode::Isolated => {
            let dir =
                home.join("tmp")
                    .join(format!("{}-{}", opts.session.as_str(), Uuid::new_v4()));
            let launched = launch_isolated_chrome(&LaunchOptions {
                chrome_path: opts.chrome_path.clone(),
                user_data_dir: dir.clone(),
                startup_timeout: connect_timeout,
            })
            .await;
            match launched {
                Ok(ch) => Ok((ch.ws_url, true, Some(ch.child_pid), Some(dir))),
                Err(err) => {
                    let _ = std::fs::remove_dir_all(&dir);
                    Err(err)
                }
            }
        }
    }
}

struct TabResumeSignals {
    main_url: String,
    subframe_urls: Vec<String>,
    ax_texts: Vec<String>,
}

fn pick_retained_target_url<'a>(
    live_targets: &'a [TargetInfo],
    target_id: &str,
    meta_last_url: Option<&'a str>,
) -> Option<&'a str> {
    live_targets
        .iter()
        .find(|t| t.target_id == target_id)
        .map(|t| t.url.trim())
        .filter(|u| !u.is_empty())
        .or_else(|| meta_last_url.map(str::trim).filter(|u| !u.is_empty()))
}

fn evaluate_signals_split_on_state(
    state: &mut PresetSessionState,
    target_id: Option<&str>,
    main_url: &str,
    all_urls: &[String],
    ax_texts: &[String],
    now_ms: u64,
) -> Option<(HandoffState, AppError)> {
    // Check main URL strictly against allow_domains only when non-empty so an unavailable URL
    // never triggers a spurious DisallowedScheme redirect handoff; still scan subframes/AX texts.
    let trimmed_main = main_url.trim();
    let main_hit = (!trimmed_main.is_empty())
        .then(|| {
            state.evaluate_page_signals(
                &[trimmed_main.to_string()],
                &[],
                target_id,
                trimmed_main,
                now_ms,
                true,
            )
        })
        .flatten();
    main_hit.or_else(|| {
        state.evaluate_page_signals(all_urls, ax_texts, target_id, trimmed_main, now_ms, false)
    })
}

fn infer_preset_source(home: &Path, preset_dir: &Path) -> PresetSource {
    let user_root = home.join("presets");
    let canonical_user = std::fs::canonicalize(&user_root).unwrap_or(user_root);
    let canonical_dir =
        std::fs::canonicalize(preset_dir).unwrap_or_else(|_| preset_dir.to_path_buf());
    if canonical_dir.starts_with(&canonical_user) {
        PresetSource::User
    } else {
        PresetSource::Project
    }
}

fn session_preset_mismatch_error(session: &SessionId, bound: &str, requested: &str) -> AppError {
    AppError::new(
        ErrorCode::SessionConfigMismatch,
        format!(
            "session {:?} is bound to preset {bound:?}, requested {requested:?}",
            session.as_str()
        ),
    )
    .with_hint(
        "Use a different --session name or run `manual-browser close` before changing --preset.",
    )
}

fn collect_frame_tree_urls(frame_tree_val: &Value, out: &mut Vec<String>) {
    fn walk(node: &Value, out: &mut Vec<String>) {
        if let Some(url) = node
            .pointer("/frame/url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if !out.iter().any(|existing| existing == url) {
                out.push(url.to_string());
            }
        }
        if let Some(children) = node.get("childFrames").and_then(Value::as_array) {
            for child in children {
                walk(child, out);
            }
        }
    }

    if let Some(root) = frame_tree_val.get("frameTree") {
        walk(root, out);
    }
}

fn is_debug_instant() -> bool {
    std::env::var_os("MANUAL_BROWSER_DEBUG_INSTANT").as_deref() == Some(OsStr::new("1"))
}

fn read_png_dimensions(png_bytes: &[u8]) -> Result<(u32, u32), AppError> {
    let decoder = png::Decoder::new(Cursor::new(png_bytes));
    let reader = decoder.read_info().map_err(|err| {
        AppError::new(
            ErrorCode::CdpError,
            format!("failed to decode screenshot PNG header: {err}"),
        )
    })?;
    let info = reader.info();
    Ok((info.width, info.height))
}

fn find_attr_pair<'a>(attrs: &'a [String], name: &str) -> Option<&'a str> {
    let mut i = 0usize;
    while i + 1 < attrs.len() {
        if attrs[i].eq_ignore_ascii_case(name) {
            return Some(attrs[i + 1].as_str());
        }
        i += 2;
    }
    None
}

fn find_live_ax_node(raw: &Value, backend_dom_node_id: i64) -> Option<&Value> {
    raw.get("nodes")
        .and_then(Value::as_array)?
        .iter()
        .find(|n| {
            n.get("backendDOMNodeId").and_then(Value::as_i64) == Some(backend_dom_node_id)
                && !n.get("ignored").and_then(Value::as_bool).unwrap_or(false)
        })
}

fn is_live_value_control_role(role: &str) -> bool {
    matches!(
        role.to_ascii_lowercase().as_str(),
        "textbox" | "searchbox" | "combobox" | "spinbutton" | "slider"
    )
}

fn find_ax_text(raw: &Value, backend_dom_node_id: i64) -> Option<String> {
    let nodes = raw.get("nodes").and_then(Value::as_array)?;
    let mut by_id = std::collections::HashMap::with_capacity(nodes.len());
    let mut target_node = None;
    for node in nodes {
        if let Some(nid) = node.get("nodeId").and_then(Value::as_str) {
            by_id.insert(nid, node);
        }
        if node.get("backendDOMNodeId").and_then(Value::as_i64) == Some(backend_dom_node_id) {
            target_node = Some(node);
        }
    }
    let node = target_node?;
    if let Some(name) = node.pointer("/name/value").and_then(Value::as_str) {
        if !name.trim().is_empty() {
            return Some(name.to_string());
        }
    }

    let mut parts = Vec::new();
    let mut stack: Vec<&str> = node
        .get("childIds")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    stack.reverse();
    while let Some(cid) = stack.pop() {
        let Some(child) = by_id.get(cid) else {
            continue;
        };
        let role = child
            .pointer("/role/value")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if role.eq_ignore_ascii_case("StaticText") {
            if let Some(text) = child.pointer("/name/value").and_then(Value::as_str) {
                if !text.trim().is_empty() {
                    parts.push(text.trim());
                }
            }
        }
        if let Some(grand) = child.get("childIds").and_then(Value::as_array) {
            for g in grand.iter().rev().filter_map(Value::as_str) {
                stack.push(g);
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

fn collect_dom_text(node: &Value, out: &mut String) {
    if node.get("nodeName").and_then(Value::as_str) == Some("#text") {
        if let Some(val) = node.get("nodeValue").and_then(Value::as_str) {
            if !val.trim().is_empty() {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(val.trim());
            }
        }
    }
    for key in ["children", "shadowRoots"] {
        if let Some(arr) = node.get(key).and_then(Value::as_array) {
            for child in arr {
                collect_dom_text(child, out);
            }
        }
    }
}

fn ax_tree_contains_text(raw: &Value, needle: &str) -> bool {
    let Some(nodes) = raw.get("nodes").and_then(Value::as_array) else {
        return false;
    };
    for node in nodes {
        if let Some(name) = node.pointer("/name/value").and_then(Value::as_str) {
            if name.contains(needle) {
                return true;
            }
        }
        if let Some(val) = node.pointer("/value/value").and_then(Value::as_str) {
            if val.contains(needle) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PacePreset;

    #[test]
    fn test_resolve_effective_pace_precedence() {
        // Explicit --pace wins over --explore and preset.default_pace.
        assert_eq!(
            resolve_effective_pace(Some(PacePreset::Brisk), true, Some(PacePreset::Careful)),
            PacePreset::Brisk
        );
        assert_eq!(
            resolve_effective_pace(Some(PacePreset::Natural), true, Some(PacePreset::Brisk)),
            PacePreset::Natural
        );
        // --explore forces Careful over preset.default_pace when no explicit --pace is set.
        assert_eq!(
            resolve_effective_pace(None, true, Some(PacePreset::Brisk)),
            PacePreset::Careful
        );
        assert_eq!(
            resolve_effective_pace(None, true, None),
            PacePreset::Careful
        );
        // preset.default_pace applies when neither explicit --pace nor --explore is active.
        assert_eq!(
            resolve_effective_pace(None, false, Some(PacePreset::Brisk)),
            PacePreset::Brisk
        );
        assert_eq!(
            resolve_effective_pace(None, false, Some(PacePreset::Careful)),
            PacePreset::Careful
        );
        // Fallback default is Natural.
        assert_eq!(
            resolve_effective_pace(None, false, None),
            PacePreset::Natural
        );
    }

    #[test]
    fn test_guarded_command_kind_handoff_rules() {
        let allowed = [
            DaemonCommand::Status,
            DaemonCommand::Get {
                kind: GetKind::Url,
                ref_id: None,
                attr: None,
            },
            DaemonCommand::Snapshot {
                interactive_only: true,
                delta: false,
                max_depth: None,
            },
            DaemonCommand::Screenshot {
                path: None,
                full_page: false,
                annotate: false,
            },
            DaemonCommand::TabList,
            DaemonCommand::PresetStatus,
            DaemonCommand::ExploreStatus,
            DaemonCommand::PresetResume,
            DaemonCommand::Close { keep_tab: false },
            DaemonCommand::Shutdown {
                retain_target: false,
            },
        ];
        for cmd in allowed {
            assert!(
                PresetSessionState::is_allowed_during_handoff(guarded_command_kind(&cmd)),
                "expected {cmd:?} to be allowed during handoff"
            );
        }

        let blocked = [
            DaemonCommand::TabUse {
                target: "0".to_string(),
                focus: false,
            },
            DaemonCommand::TabClose { target_id: None },
            DaemonCommand::TabNew {
                url: None,
                focus: false,
            },
            DaemonCommand::ExploreStart { fresh: false },
            DaemonCommand::ExploreStop,
            DaemonCommand::Wait {
                ms: Some(100),
                text: None,
                timeout_ms: None,
            },
            DaemonCommand::Open {
                url: "https://example.com".to_string(),
            },
            DaemonCommand::Back,
            DaemonCommand::Forward,
            DaemonCommand::Reload {
                ignore_cache: false,
            },
            DaemonCommand::Click {
                ref_id: "@e1".to_string(),
            },
            DaemonCommand::DblClick {
                ref_id: "@e1".to_string(),
            },
            DaemonCommand::Hover {
                ref_id: "@e1".to_string(),
            },
            DaemonCommand::Fill {
                ref_id: "@e1".to_string(),
                text: "x".to_string(),
            },
            DaemonCommand::Type {
                ref_id: "@e1".to_string(),
                text: "x".to_string(),
            },
            DaemonCommand::Press {
                key: "Enter".to_string(),
            },
            DaemonCommand::Scroll {
                direction: ScrollDirection::Down,
                px: None,
            },
        ];
        for cmd in blocked {
            assert!(
                !PresetSessionState::is_allowed_during_handoff(guarded_command_kind(&cmd)),
                "expected {cmd:?} to be blocked during handoff"
            );
        }
    }

    fn make_test_preset_state(label: &str, toml: &str) -> (PresetSessionState, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("mb-rt-preset-{label}-{}", Uuid::new_v4().simple()));
        let preset_dir = dir.join("presets").join("demo");
        std::fs::create_dir_all(&preset_dir).unwrap();
        std::fs::write(preset_dir.join("preset.toml"), toml).unwrap();
        let handle = load_preset_from_dir(&preset_dir, PresetSource::User).unwrap();
        let state = PresetSessionState::new(
            handle,
            PresetBinding::Explicit,
            &dir,
            &ConnectionMode::Isolated,
            None,
        );
        (state, dir)
    }

    #[test]
    fn test_evaluate_signals_split_skips_strict_check_on_empty_main_url() {
        let toml = r#"
schema_version = 1
name = "demo"
domains = ["flow.google.com"]

[access]
handoff_urls = ["*.recaptcha.net/*"]
handoff_text_patterns = ["Verify you are human"]
"#;
        let (mut state, dir) = make_test_preset_state("empty-main", toml);

        // Empty main URL + benign subframe/AX text must NOT trigger spurious DisallowedScheme handoff.
        assert!(
            evaluate_signals_split_on_state(
                &mut state,
                Some("T1"),
                "",
                &["https://cdn.example.net/widget.js".to_string()],
                &["Loading...".to_string()],
                1000,
            )
            .is_none()
        );
        assert!(state.handoff_pending().is_none());

        // Empty main URL MUST still detect handoff text and subframe handoff_urls non-strictly.
        let hit_text = evaluate_signals_split_on_state(
            &mut state,
            Some("T1"),
            "   ",
            &[],
            &["Please Verify you are human".to_string()],
            2000,
        );
        assert!(hit_text.is_some());
        assert_eq!(
            state.handoff_pending().unwrap().trigger_kind,
            HandoffTriggerKind::Text
        );

        let (mut state2, dir2) = make_test_preset_state("empty-main-iframe", toml);
        let hit_iframe = evaluate_signals_split_on_state(
            &mut state2,
            Some("T2"),
            "",
            &["https://www.recaptcha.net/recaptcha/api2/anchor".to_string()],
            &[],
            3000,
        );
        assert!(hit_iframe.is_some());
        assert_eq!(
            state2.handoff_pending().unwrap().target_id.as_deref(),
            Some("T2")
        );

        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(dir2);
    }

    #[test]
    fn test_pick_retained_target_url_prefers_live_target_over_stale_meta() {
        let targets = vec![
            TargetInfo {
                target_id: "T1".to_string(),
                target_type: "page".to_string(),
                title: "Live".to_string(),
                url: "https://evil.example.com/manual".to_string(),
                attached: false,
                opener_id: None,
                parent_frame_id: None,
            },
            TargetInfo {
                target_id: "T2".to_string(),
                target_type: "page".to_string(),
                title: "Empty".to_string(),
                url: "   ".to_string(),
                attached: false,
                opener_id: None,
                parent_frame_id: None,
            },
        ];

        assert_eq!(
            pick_retained_target_url(&targets, "T1", Some("https://flow.google.com/")),
            Some("https://evil.example.com/manual")
        );
        assert_eq!(
            pick_retained_target_url(&targets, "T2", Some("https://flow.google.com/")),
            Some("https://flow.google.com/")
        );
        assert_eq!(
            pick_retained_target_url(&targets, "missing", Some("https://flow.google.com/")),
            Some("https://flow.google.com/")
        );
        assert_eq!(pick_retained_target_url(&targets, "missing", None), None);
    }

    #[test]
    fn test_check_resume_blocker_preserves_pending_and_attributes_tab() {
        let toml = r#"
schema_version = 1
name = "demo"
domains = ["flow.google.com"]

[access]
handoff_urls = ["*.recaptcha.net/*"]
"#;
        let (mut state, dir) = make_test_preset_state("resume-blocker", toml);
        let original = HandoffState {
            trigger_kind: HandoffTriggerKind::Action,
            rule_id: Some("confirm-gen".to_string()),
            matched_pattern: None,
            target_id: Some("tab-active".to_string()),
            url: "https://flow.google.com/studio".to_string(),
            target_name: Some("Generate".to_string()),
            detected_at_ms: 123_456,
        };
        state.set_handoff(original.clone());

        // Empty main URL with benign CDN subframe must NOT falsely refuse resume.
        assert!(
            state
                .check_resume_blocker(
                    Some("tab-bg"),
                    "",
                    &["https://cdn.example.net/widget.js".to_string()],
                    &["Ready".to_string()],
                )
                .is_none()
        );

        // Inactive-tab blocking iframe attributes tab-bg, uses resume-refused message, and preserves original handoff_pending.
        let err = state
            .check_resume_blocker(
                Some("tab-bg"),
                "https://flow.google.com/other",
                &["https://www.recaptcha.net/recaptcha/api2/anchor".to_string()],
                &[],
            )
            .expect("expected resume refusal");
        assert_eq!(err.code, ErrorCode::HandoffRequired);
        assert!(
            err.message.starts_with("cannot resume preset 'demo':"),
            "unexpected message: {}",
            err.message
        );
        let details = err.details.unwrap();
        assert_eq!(details["blocking"]["target_id"], "tab-bg");
        assert_eq!(
            details["blocking"]["url"],
            "https://www.recaptcha.net/recaptcha/api2/anchor"
        );
        assert_eq!(details["pending_handoff"]["rule_id"], "confirm-gen");
        assert_eq!(details["pending_handoff"]["detected_at_ms"], 123_456);
        assert_eq!(state.handoff_pending(), Some(&original));

        let _ = std::fs::remove_dir_all(dir);
    }
}
