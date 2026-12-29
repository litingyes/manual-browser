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
use crate::config::{ConnectionMode, SessionId, resolve_home_dir};
use crate::daemon::ipc::{
    now_unix_ms, read_meta, remove_meta, screenshots_dir, terminate_pid_gracefully, write_meta,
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
use crate::snapshot::tree::{
    FrameTransform, collect_same_origin_frames, extract_quad_rect, parse_content_size,
    parse_layout_metrics, parse_scroll_offset, resolve_frame_transform, translate_and_clip,
};
use crate::snapshot::{
    RefEntry, SnapshotOpts, SnapshotStore, annotate_png, capture_snapshot, count_readable_words,
    resolve_and_guard_target,
};

const DEFAULT_SCROLL_PX: f64 = 500.0;
const NAV_SETTLE_TIMEOUT_NORMAL: Duration = Duration::from_secs(10);
const NAV_SETTLE_TIMEOUT_INSTANT: Duration = Duration::from_millis(250);
const WAIT_TEXT_POLL_INTERVAL: Duration = Duration::from_millis(100);
const CHROME_CLOSE_GRACE: Duration = Duration::from_secs(2);
const DEFAULT_SCREENSHOT_TIMEOUT_MS: u64 = 30_000;
const ANNOTATION_BOX_CONCURRENCY: usize = 16;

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
    owned_targets: Vec<String>,
    last_url: Option<String>,
    cdp: CdpClient,
    event_rx: broadcast::Receiver<CdpEvent>,
    frame_tree: FrameSessionTree,
    snapshot_store: SnapshotStore,
    human: HumanEngine,
}

impl SessionRuntime {
    /// Connects to (or launches) Chrome, attaches to a pinned target, and writes `daemon.meta.json`.
    pub async fn start(opts: &DaemonStartOpts) -> Result<Self, AppError> {
        let home = resolve_home_dir();
        Self::start_in_home(home, opts).await
    }

    /// Same as [`SessionRuntime::start`] with an explicit state home directory.
    pub async fn start_in_home(home: PathBuf, opts: &DaemonStartOpts) -> Result<Self, AppError> {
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

            let (target_id, owned_targets, last_url, initial_pace, initial_seed) =
                if let Some(meta) = retained {
                    let tid = meta.target_id.clone().unwrap();
                    let live_owned: Vec<String> = meta
                        .owned_targets
                        .iter()
                        .filter(|id| live_targets.iter().any(|t| &t.target_id == *id))
                        .cloned()
                        .collect();
                    let seed = opts.seed.unwrap_or(meta.seed);
                    (tid, live_owned, meta.last_url.clone(), meta.pace, seed)
                } else {
                    let tid = if !is_owned_chrome {
                        // External attach MUST open a dedicated window (`newWindow: true`).
                        cdp.create_target("about:blank", true).await?
                    } else if let Some(initial_page) =
                        live_targets.iter().find(|t| t.target_type == "page")
                    {
                        initial_page.target_id.clone()
                    } else {
                        cdp.create_target("about:blank", false).await?
                    };
                    let seed = opts.seed.unwrap_or_else(|| rand::rng().random());
                    (
                        tid.clone(),
                        vec![tid],
                        Some("about:blank".to_string()),
                        opts.pace,
                        seed,
                    )
                };

            let frame_tree = attach_and_init_page(&cdp, &target_id).await?;
            Ok::<_, AppError>((
                cdp,
                event_rx,
                frame_tree,
                owned_targets,
                last_url,
                initial_pace,
                initial_seed,
            ))
        }
        .await;

        let (cdp, event_rx, frame_tree, owned_targets, last_url, initial_pace, initial_seed) =
            match connect_result {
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
            owned_targets,
            last_url,
            cdp,
            event_rx,
            frame_tree,
            snapshot_store: SnapshotStore::new(),
            human: HumanEngine::new(initial_pace, initial_seed),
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

        if !matches!(req.command, DaemonCommand::Shutdown { .. }) {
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
            if let Some(pace) = req.pace {
                self.human.set_pace(pace);
                let _ = self.persist_meta();
            }
        }

        let skip_sync = matches!(
            req.command,
            DaemonCommand::Close { .. } | DaemonCommand::Shutdown { .. }
        );
        let allow_sync_failure = matches!(
            req.command,
            DaemonCommand::TabList
                | DaemonCommand::TabNew { .. }
                | DaemonCommand::TabUse { .. }
                | DaemonCommand::TabClose { .. }
                | DaemonCommand::Status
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

        let req_timeout_ms = req.timeout_ms;
        let (result, shutdown) = match req.command {
            DaemonCommand::Open { url } => (self.cmd_open(&url).await, None),
            DaemonCommand::Back => (self.cmd_history_step(-1).await, None),
            DaemonCommand::Forward => (self.cmd_history_step(1).await, None),
            DaemonCommand::Reload { ignore_cache } => (self.cmd_reload(ignore_cache).await, None),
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
                self.cmd_screenshot(path, full_page, annotate, req_timeout_ms)
                    .await,
                None,
            ),
            DaemonCommand::Click { ref_id } => (self.cmd_click(&ref_id).await, None),
            DaemonCommand::DblClick { ref_id } => (self.cmd_dblclick(&ref_id).await, None),
            DaemonCommand::Hover { ref_id } => (self.cmd_hover(&ref_id).await, None),
            DaemonCommand::Fill { ref_id, text } => (self.cmd_fill(&ref_id, &text).await, None),
            DaemonCommand::Type { ref_id, text } => (self.cmd_type(&ref_id, &text).await, None),
            DaemonCommand::Press { key } => (self.cmd_press(&key).await, None),
            DaemonCommand::Scroll { direction, px } => (self.cmd_scroll(direction, px).await, None),
            DaemonCommand::Wait {
                ms,
                text,
                timeout_ms,
            } => (self.cmd_wait(ms, text.as_deref(), timeout_ms).await, None),
            DaemonCommand::TabList => (self.cmd_tab_list().await, None),
            DaemonCommand::TabNew { url } => (self.cmd_tab_new(url.as_deref()).await, None),
            DaemonCommand::TabUse { target } => (self.cmd_tab_use(&target).await, None),
            DaemonCommand::TabClose { target_id } => (self.cmd_tab_close(target_id).await, None),
            DaemonCommand::Status => (Ok(self.cmd_status()), None),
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

        loop {
            match self.event_rx.try_recv() {
                Ok(event) => {
                    if self.apply_cdp_event(&event) {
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
                self.owned_targets
                    .retain(|tid| targets.iter().any(|t| &t.target_id == tid));
                if self.owned_targets.len() != before_len {
                    owned_changed = true;
                }
                if !self.frame_tree.is_target_gone()
                    && !targets
                        .iter()
                        .any(|t| t.target_id == self.frame_tree.target_id())
                {
                    let synthetic = CdpEvent {
                        method: "Target.targetDestroyed".to_string(),
                        session_id: None,
                        params: json!({ "targetId": self.frame_tree.target_id() }),
                    };
                    self.frame_tree.apply_event(&synthetic);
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
                return Err(self.map_main_session_err(err));
            }
        }

        if owned_changed {
            let _ = self.persist_meta();
        }
        Ok(())
    }

    fn apply_cdp_event(&mut self, event: &CdpEvent) -> bool {
        let mut owned_changed = false;
        if event.method == "Target.targetDestroyed" {
            if let Some(tid) = event.params.get("targetId").and_then(Value::as_str) {
                let before = self.owned_targets.len();
                self.owned_targets.retain(|id| id != tid);
                if self.owned_targets.len() != before {
                    owned_changed = true;
                }
            }
        }
        self.frame_tree.apply_event(event);
        owned_changed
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
            self.owned_targets.retain(|id| id != &tid);
            let _ = self.persist_meta();
            return self.tab_gone_error();
        }
        err
    }

    fn drain_queued_events_nonblocking(&mut self) {
        let mut owned_changed = false;
        while let Ok(event) = self.event_rx.try_recv() {
            if self.apply_cdp_event(&event) {
                owned_changed = true;
            }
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
            seed: self.human.seed(),
            owned_chrome_pid: self.owned_chrome_pid,
            isolated_dir: self.isolated_dir.clone(),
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
        let main_sid = self.frame_tree.page_session_id();
        let hist_res = self.cdp.page_get_navigation_history(main_sid).await;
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
                return Ok((url, title));
            }
        } else if let Err(ref err) = hist_res {
            if !is_method_not_found(err) {
                return Err(err.clone());
            }
        }

        let tree = self.cdp.page_get_frame_tree(main_sid).await?;
        let url = tree
            .pointer("/frameTree/frame/url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Ok((url, String::new()))
    }

    async fn count_page_readable_words(&self) -> usize {
        let main_sid = self.frame_tree.page_session_id();
        let Ok(raw) = self.cdp.ax_get_full_tree(main_sid, None, None).await else {
            return 0;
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
        count_readable_words(&text)
    }

    async fn cmd_open(&mut self, url: &str) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
        self.drain_queued_events_nonblocking();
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

        let words = self.count_page_readable_words().await;
        let driver = CdpInputDriver::new(self.cdp.clone(), main_sid);
        self.human.reading_dwell(&driver, words, 1.0).await?;

        Ok(json!({
            "url": current_url,
            "title": current_title,
            "readable_words": words,
        }))
    }

    async fn cmd_history_step(&mut self, delta: isize) -> Result<Value, AppError> {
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
        let entry_id = entries[target_idx as usize]
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                AppError::new(ErrorCode::CdpError, "history entry missing numeric id")
            })?;
        self.drain_queued_events_nonblocking();
        if let Err(err) = self
            .cdp
            .page_navigate_to_history_entry(&main_sid, entry_id)
            .await
        {
            return Err(self.map_main_session_err(err));
        }

        self.wait_for_navigation_settle(false).await;
        self.sync_events().await?;
        self.ensure_target_alive()?;

        let (current_url, current_title) = match self.read_url_and_title().await {
            Ok(pair) => pair,
            Err(err) => return Err(self.map_main_session_err(err)),
        };
        self.last_url = Some(current_url.clone());
        let _ = self.persist_meta();

        let words = self.count_page_readable_words().await;
        let driver = CdpInputDriver::new(self.cdp.clone(), main_sid);
        self.human.reading_dwell(&driver, words, 0.5).await?;

        Ok(json!({
            "url": current_url,
            "title": current_title,
            "readable_words": words,
        }))
    }

    async fn cmd_reload(&mut self, ignore_cache: bool) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
        let main_sid = self.frame_tree.page_session_id().to_string();
        self.drain_queued_events_nonblocking();
        if let Err(err) = self.cdp.page_reload(&main_sid, ignore_cache).await {
            return Err(self.map_main_session_err(err));
        }

        self.wait_for_navigation_settle(false).await;
        self.sync_events().await?;
        self.ensure_target_alive()?;

        let (current_url, current_title) = match self.read_url_and_title().await {
            Ok(pair) => pair,
            Err(err) => return Err(self.map_main_session_err(err)),
        };
        self.last_url = Some(current_url.clone());
        let _ = self.persist_meta();

        let words = self.count_page_readable_words().await;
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
        let _ = self.cdp.activate_target(&target_id).await;

        let capture_timeout_ms = timeout_ms.unwrap_or(DEFAULT_SCREENSHOT_TIMEOUT_MS).max(1);
        let capture_timeout = Duration::from_millis(capture_timeout_ms);
        let b64 = match self
            .cdp
            .page_capture_screenshot_with_timeout(&main_sid, "png", full_page, capture_timeout)
            .await
        {
            Ok(v) => v,
            Err(err) if err.code == ErrorCode::ConnectTimeout => {
                return Err(AppError::new(
                    ErrorCode::ConnectTimeout,
                    format!("timed out after {capture_timeout_ms}ms capturing screenshot"),
                )
                .with_hint("Ensure the tab is active or increase --timeout."));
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

    async fn cmd_click(&mut self, ref_id: &str) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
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
        Ok(json!({
            "ref_id": ref_id,
            "x": target.target_point.0,
            "y": target.target_point.1,
        }))
    }

    async fn cmd_dblclick(&mut self, ref_id: &str) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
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
        if let Err(err) = self
            .human
            .dblclick_point(&driver, target.target_point, target.box_rect)
            .await
        {
            return Err(self.map_main_session_err(err));
        }
        Ok(json!({
            "ref_id": ref_id,
            "x": target.target_point.0,
            "y": target.target_point.1,
        }))
    }

    async fn cmd_hover(&mut self, ref_id: &str) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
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
        if let Err(err) = self
            .human
            .hover_point(&driver, target.target_point, target.box_rect)
            .await
        {
            return Err(self.map_main_session_err(err));
        }
        Ok(json!({
            "ref_id": ref_id,
            "x": target.target_point.0,
            "y": target.target_point.1,
        }))
    }

    async fn cmd_fill(&mut self, ref_id: &str, text: &str) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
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
        Ok(json!({
            "ref_id": ref_id,
            "length": text.chars().count(),
            "suppress_typos": target.suppress_typos,
        }))
    }

    async fn cmd_type(&mut self, ref_id: &str, text: &str) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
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
        Ok(json!({
            "ref_id": ref_id,
            "length": text.chars().count(),
            "suppress_typos": target.suppress_typos,
        }))
    }

    async fn cmd_press(&mut self, key: &str) -> Result<Value, AppError> {
        self.ensure_target_alive()?;
        let driver = CdpInputDriver::new(self.cdp.clone(), self.frame_tree.page_session_id());
        if let Err(err) = self.human.press_key(&driver, key).await {
            return Err(self.map_main_session_err(err));
        }
        Ok(json!({ "key": key }))
    }

    async fn cmd_scroll(
        &mut self,
        direction: ScrollDirection,
        px: Option<f64>,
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
                let main_sid = self.frame_tree.page_session_id().to_string();
                let main_frame_id = self.frame_tree.main_frame_id().to_string();
                let child_sessions = self.frame_tree.child_sessions();
                let oopif_frame_ids: HashSet<String> =
                    child_sessions.iter().map(|c| c.frame_id.clone()).collect();

                let mut targets: Vec<(String, Option<String>)> = vec![(main_sid.clone(), None)];
                if let Ok(frame_tree_val) = self.cdp.page_get_frame_tree(&main_sid).await {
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
                    targets.push((child.session_id, None));
                }
                for (sid, fid) in targets {
                    if let Ok(raw) = self.cdp.ax_get_full_tree(&sid, fid.as_deref(), None).await {
                        if ax_tree_contains_text(&raw, substr) {
                            found = true;
                            break;
                        }
                    }
                }
                if found {
                    return Ok(json!({ "matched": true, "text": substr }));
                }
                let now = tokio::time::Instant::now();
                if now >= deadline {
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
        for tid in &self.owned_targets {
            if let Some(info) = all
                .iter()
                .find(|t| t.target_id == *tid && t.target_type == "page")
            {
                live.push(info.clone());
                kept_ids.push(tid.clone());
            }
        }
        if kept_ids.len() != self.owned_targets.len() {
            self.owned_targets = kept_ids;
            let _ = self.persist_meta();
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
    ) -> Result<(), AppError> {
        let new_tree = attach_and_init_page(&self.cdp, target_id).await?;
        let _ = self.cdp.activate_target(target_id).await;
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

    async fn cmd_tab_new(&mut self, url: Option<&str>) -> Result<Value, AppError> {
        let new_window = !self.is_owned_chrome;
        let target_id = self.cdp.create_target("about:blank", new_window).await?;
        if !self.owned_targets.contains(&target_id) {
            self.owned_targets.push(target_id.clone());
        }

        self.switch_frame_tree(&target_id, Some("about:blank".to_string()))
            .await?;

        if let Some(dest) = url.filter(|u| !u.is_empty() && *u != "about:blank") {
            let nav_data = self.cmd_open(dest).await?;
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

    async fn cmd_tab_use(&mut self, target: &str) -> Result<Value, AppError> {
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
            let _ = self.cdp.activate_target(&chosen.target_id).await;
            return Ok(json!({
                "target_id": chosen.target_id,
                "url": chosen.url,
                "title": chosen.title,
            }));
        }

        self.switch_frame_tree(&chosen.target_id, Some(chosen.url.clone()))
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

        Ok(json!({ "closed": tid }))
    }

    fn cmd_status(&self) -> Value {
        let cursor = self.human.cursor();
        let active_tid = if self.frame_tree.is_target_gone() {
            None
        } else {
            Some(self.frame_tree.target_id())
        };
        json!({
            "session": self.session.as_str(),
            "pid": std::process::id(),
            "binary_version": env!("CARGO_PKG_VERSION"),
            "connection_mode": self.connection_mode,
            "owned_chrome": self.is_owned_chrome,
            "owned_chrome_pid": self.owned_chrome_pid,
            "owned_targets": self.owned_targets,
            "target_id": active_tid,
            "target_gone": self.frame_tree.is_target_gone(),
            "last_url": self.last_url,
            "pace": self.human.pace(),
            "seed": self.human.seed(),
            "attention_state": self.human.attention().as_str(),
            "cursor": { "x": cursor.0, "y": cursor.1 },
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
            for tid in targets {
                let _ = self
                    .cdp
                    .close_target_with_timeout(&tid, Duration::from_secs(3))
                    .await;
            }
        }
        remove_meta(&self.home, &self.session);
    }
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
