use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use crate::cdp::types::{
    CdpErrorPayload, CdpEvent, TargetInfo, is_method_not_found, validate_cdp_method,
};
use crate::error::{AppError, ErrorCode};

/// Default delay before notifying the user that Chrome may be waiting on approval.
pub const DEFAULT_SLOW_CONNECT_THRESHOLD: Duration = Duration::from_secs(2);
/// Default upper bound for any single CDP command awaiting a response.
pub const DEFAULT_CDP_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

const EVENT_CHANNEL_CAPACITY: usize = 1024;

enum RawResponse {
    Ok(Value),
    ProtocolError(CdpErrorPayload),
    Closed(String),
}

type PendingMap = HashMap<u64, oneshot::Sender<RawResponse>>;

struct PendingGuard<'a> {
    pending: &'a Mutex<PendingMap>,
    id: u64,
    active: bool,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            if let Ok(mut map) = self.pending.lock() {
                map.remove(&self.id);
            }
        }
    }
}

struct CdpClientInner {
    next_id: AtomicU64,
    outbound_tx: mpsc::UnboundedSender<String>,
    pending: Arc<Mutex<PendingMap>>,
    events_tx: broadcast::Sender<CdpEvent>,
    closed: Arc<AtomicBool>,
}

/// Thread-safe, cheaply cloneable multiplexed CDP WebSocket client.
///
/// Enforces the zero-`Runtime` / zero-script-injection invariant inside [`CdpClient::send`]
/// before any bytes are queued on the WebSocket transport.
#[derive(Clone)]
pub struct CdpClient {
    inner: Arc<CdpClientInner>,
}

impl CdpClient {
    /// Connects to a Chrome DevTools WebSocket URL.
    ///
    /// Fires `on_slow_connect` once if the handshake exceeds 2 seconds (e.g., while Chrome 144+
    /// awaits user confirmation on the remote debugging dialog).
    pub async fn connect(
        ws_url: &str,
        connect_timeout: Duration,
        on_slow_connect: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<Self, AppError> {
        Self::connect_with_slow_threshold(
            ws_url,
            connect_timeout,
            DEFAULT_SLOW_CONNECT_THRESHOLD,
            on_slow_connect,
        )
        .await
    }

    /// Connects to a Chrome DevTools WebSocket URL with a custom slow-connect callback threshold.
    pub async fn connect_with_slow_threshold(
        ws_url: &str,
        connect_timeout: Duration,
        slow_threshold: Duration,
        on_slow_connect: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<Self, AppError> {
        let connect_fut = tokio_tungstenite::connect_async(ws_url);
        tokio::pin!(connect_fut);
        let timeout_sleep = tokio::time::sleep(connect_timeout);
        tokio::pin!(timeout_sleep);
        let slow_sleep = tokio::time::sleep(slow_threshold);
        tokio::pin!(slow_sleep);

        let mut on_slow_connect = on_slow_connect;
        let mut slow_fired = on_slow_connect.is_none();

        let (ws_stream, _) = loop {
            tokio::select! {
                res = &mut connect_fut => {
                    break res.map_err(|e| {
                        AppError::new(
                            ErrorCode::CdpError,
                            format!("failed to connect to CDP WebSocket {ws_url}: {e}"),
                        )
                    })?;
                }
                _ = &mut slow_sleep, if !slow_fired => {
                    slow_fired = true;
                    if let Some(cb) = on_slow_connect.take() {
                        cb();
                    }
                }
                _ = &mut timeout_sleep => {
                    return Err(AppError::new(
                        ErrorCode::ConnectTimeout,
                        format!(
                            "timed out connecting to CDP WebSocket {ws_url} after {}ms",
                            connect_timeout.as_millis()
                        ),
                    )
                    .with_hint(
                        "If Chrome showed a remote debugging approval dialog, click Allow and retry.",
                    ));
                }
            }
        };

        let (mut ws_sink, mut ws_source) = ws_stream.split();
        let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel::<String>();
        let (events_tx, _) = broadcast::channel::<CdpEvent>(EVENT_CHANNEL_CAPACITY);
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));

        let task_pending = Arc::clone(&pending);
        let task_events = events_tx.clone();
        let task_closed = Arc::clone(&closed);

        tokio::spawn(async move {
            let close_reason = loop {
                tokio::select! {
                    maybe_outbound = outbound_rx.recv() => {
                        match maybe_outbound {
                            Some(payload) => {
                                if let Err(err) = ws_sink.send(Message::Text(payload.into())).await {
                                    break format!("CDP WebSocket write failed: {err}");
                                }
                            }
                            None => {
                                let _ = ws_sink.close().await;
                                break "CDP client dropped".to_string();
                            }
                        }
                    }
                    maybe_incoming = ws_source.next() => {
                        match maybe_incoming {
                            Some(Ok(Message::Text(text))) => {
                                handle_incoming_text(&text, &task_pending, &task_events);
                            }
                            Some(Ok(Message::Close(_))) | None => {
                                break "CDP WebSocket connection closed".to_string();
                            }
                            Some(Ok(_)) => {}
                            Some(Err(err)) => {
                                break format!("CDP WebSocket read failed: {err}");
                            }
                        }
                    }
                }
            };

            let waiters: Vec<oneshot::Sender<RawResponse>> = match task_pending.lock() {
                Ok(mut map) => {
                    task_closed.store(true, Ordering::Release);
                    map.drain().map(|(_, tx)| tx).collect()
                }
                Err(_) => {
                    task_closed.store(true, Ordering::Release);
                    Vec::new()
                }
            };
            for tx in waiters {
                let _ = tx.send(RawResponse::Closed(close_reason.clone()));
            }
        });

        Ok(Self {
            inner: Arc::new(CdpClientInner {
                next_id: AtomicU64::new(1),
                outbound_tx,
                pending,
                events_tx,
                closed,
            }),
        })
    }

    /// Returns true once the underlying WebSocket transport has closed.
    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire)
    }

    /// Subscribes to asynchronous CDP events broadcast from the WebSocket transport.
    pub fn subscribe_events(&self) -> broadcast::Receiver<CdpEvent> {
        self.inner.events_tx.subscribe()
    }

    /// Sends a CDP command using [`DEFAULT_CDP_COMMAND_TIMEOUT`] after enforcing the clean-CDP guard.
    pub async fn send(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, AppError> {
        self.send_with_timeout(session_id, method, params, DEFAULT_CDP_COMMAND_TIMEOUT)
            .await
    }

    /// Sends a CDP command bounded by `timeout`, removing the pending entry cleanly on expiry.
    pub async fn send_with_timeout(
        &self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, AppError> {
        validate_cdp_method(method)?;

        if self.is_closed() {
            return Err(AppError::new(
                ErrorCode::CdpError,
                format!("cannot send {method}: CDP connection is closed"),
            ));
        }

        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let mut request = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        if let Some(sid) = session_id {
            request["sessionId"] = Value::String(sid.to_string());
        }
        let payload = serde_json::to_string(&request).map_err(|e| {
            AppError::new(
                ErrorCode::CdpError,
                format!("failed to serialize CDP request {method}: {e}"),
            )
        })?;

        let (tx, rx) = oneshot::channel();
        {
            let mut map = self.inner.pending.lock().map_err(|_| {
                AppError::new(ErrorCode::CdpError, "CDP pending request map poisoned")
            })?;
            if self.is_closed() {
                return Err(AppError::new(
                    ErrorCode::CdpError,
                    format!("cannot send {method}: CDP connection is closed"),
                ));
            }
            map.insert(id, tx);
        }

        let mut guard = PendingGuard {
            pending: &self.inner.pending,
            id,
            active: true,
        };

        if self.inner.outbound_tx.send(payload).is_err() {
            return Err(AppError::new(
                ErrorCode::CdpError,
                format!("cannot send {method}: CDP connection is closed"),
            ));
        }

        let response = match tokio::time::timeout(timeout, rx).await {
            Ok(res) => {
                guard.active = false;
                res
            }
            Err(_) => {
                return Err(AppError::new(
                    ErrorCode::ConnectTimeout,
                    format!(
                        "timed out after {}ms awaiting CDP response for {method}",
                        timeout.as_millis()
                    ),
                ));
            }
        };

        match response {
            Ok(RawResponse::Ok(val)) => Ok(val),
            Ok(RawResponse::ProtocolError(err_payload)) => {
                let mut details = json!({
                    "cdp_code": err_payload.code,
                    "method": method,
                });
                if let Some(sid) = session_id {
                    details["session_id"] = Value::String(sid.to_string());
                }
                if let Some(data) = err_payload.data {
                    details["data"] = Value::String(data);
                }
                Err(AppError::new(
                    ErrorCode::CdpError,
                    format!(
                        "CDP error {} in {}: {}",
                        err_payload.code, method, err_payload.message
                    ),
                )
                .with_details(details))
            }
            Ok(RawResponse::Closed(reason)) => Err(AppError::new(
                ErrorCode::CdpError,
                format!("{reason} while awaiting {method}"),
            )),
            Err(_) => Err(AppError::new(
                ErrorCode::CdpError,
                format!("CDP response channel dropped while awaiting {method}"),
            )),
        }
    }

    /// Creates a new page target, explicitly serializing `newWindow`.
    pub async fn create_target(&self, url: &str, new_window: bool) -> Result<String, AppError> {
        self.create_target_with_options(url, new_window, false)
            .await
    }

    /// Creates a new page target with explicit `newWindow` and optional `background` placement.
    ///
    /// Never sends `background: true` alongside `newWindow: true` to avoid Chromium/macOS quirks.
    pub async fn create_target_with_options(
        &self,
        url: &str,
        new_window: bool,
        background: bool,
    ) -> Result<String, AppError> {
        let params = if background && !new_window {
            json!({ "url": url, "newWindow": false, "background": true })
        } else {
            json!({ "url": url, "newWindow": new_window })
        };
        let res = self.send(None, "Target.createTarget", params).await?;
        res.get("targetId")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::CdpError,
                    "Target.createTarget response missing targetId",
                )
            })
    }

    /// Closes a target by `targetId`.
    pub async fn close_target(&self, target_id: &str) -> Result<bool, AppError> {
        self.close_target_with_timeout(target_id, DEFAULT_CDP_COMMAND_TIMEOUT)
            .await
    }

    /// Closes a target by `targetId` bounded by `timeout`.
    pub async fn close_target_with_timeout(
        &self,
        target_id: &str,
        timeout: Duration,
    ) -> Result<bool, AppError> {
        let res = self
            .send_with_timeout(
                None,
                "Target.closeTarget",
                json!({ "targetId": target_id }),
                timeout,
            )
            .await?;
        Ok(res.get("success").and_then(Value::as_bool).unwrap_or(false))
    }

    /// Brings the target window/page to the foreground (`Page.bringToFront`).
    pub async fn page_bring_to_front(&self, session_id: &str) -> Result<(), AppError> {
        self.send_with_timeout(
            Some(session_id),
            "Page.bringToFront",
            json!({}),
            Duration::from_secs(3),
        )
        .await?;
        Ok(())
    }

    /// Activates (brings to foreground) a target tab by `targetId`.
    pub async fn activate_target(&self, target_id: &str) -> Result<(), AppError> {
        self.send(
            None,
            "Target.activateTarget",
            json!({ "targetId": target_id }),
        )
        .await?;
        Ok(())
    }

    /// Lists targets currently known to Chrome.
    pub async fn get_targets(&self) -> Result<Vec<TargetInfo>, AppError> {
        let res = self.send(None, "Target.getTargets", json!({})).await?;
        let raw_infos = res
            .get("targetInfos")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        serde_json::from_value(raw_infos).map_err(|e| {
            AppError::new(
                ErrorCode::CdpError,
                format!("failed to parse Target.getTargets response: {e}"),
            )
        })
    }

    /// Navigates the page session to `url`.
    pub async fn page_navigate(&self, session_id: &str, url: &str) -> Result<Value, AppError> {
        self.send(Some(session_id), "Page.navigate", json!({ "url": url }))
            .await
    }

    /// Reloads the page session.
    pub async fn page_reload(
        &self,
        session_id: &str,
        ignore_cache: bool,
    ) -> Result<Value, AppError> {
        self.send(
            Some(session_id),
            "Page.reload",
            json!({ "ignoreCache": ignore_cache }),
        )
        .await
    }

    /// Reads navigation history entries and active index without `Runtime`.
    pub async fn page_get_navigation_history(&self, session_id: &str) -> Result<Value, AppError> {
        self.send(Some(session_id), "Page.getNavigationHistory", json!({}))
            .await
    }

    /// Navigates to a history entry ID from `Page.getNavigationHistory`.
    pub async fn page_navigate_to_history_entry(
        &self,
        session_id: &str,
        entry_id: i64,
    ) -> Result<Value, AppError> {
        self.send(
            Some(session_id),
            "Page.navigateToHistoryEntry",
            json!({ "entryId": entry_id }),
        )
        .await
    }

    /// Returns the page frame tree.
    pub async fn page_get_frame_tree(&self, session_id: &str) -> Result<Value, AppError> {
        self.send(Some(session_id), "Page.getFrameTree", json!({}))
            .await
    }

    /// Returns layout metrics (CSS viewport dimensions and scroll offsets).
    pub async fn page_get_layout_metrics(&self, session_id: &str) -> Result<Value, AppError> {
        self.send(Some(session_id), "Page.getLayoutMetrics", json!({}))
            .await
    }

    /// Captures a screenshot and returns its base64-encoded image data.
    pub async fn page_capture_screenshot(
        &self,
        session_id: &str,
        format: &str,
        capture_beyond_viewport: bool,
    ) -> Result<String, AppError> {
        self.page_capture_screenshot_with_timeout(
            session_id,
            format,
            capture_beyond_viewport,
            DEFAULT_CDP_COMMAND_TIMEOUT,
        )
        .await
    }

    /// Captures a screenshot bounded by `timeout` and returns its base64-encoded image data.
    pub async fn page_capture_screenshot_with_timeout(
        &self,
        session_id: &str,
        format: &str,
        capture_beyond_viewport: bool,
        timeout: Duration,
    ) -> Result<String, AppError> {
        let fmt = if format.is_empty() { "png" } else { format };
        let res = self
            .send_with_timeout(
                Some(session_id),
                "Page.captureScreenshot",
                json!({
                    "format": fmt,
                    "captureBeyondViewport": capture_beyond_viewport,
                }),
                timeout,
            )
            .await?;
        res.get("data")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::CdpError,
                    "Page.captureScreenshot response missing data",
                )
            })
    }

    /// Fetches the full Accessibility tree for a session and optional frame/depth.
    pub async fn ax_get_full_tree(
        &self,
        session_id: &str,
        frame_id: Option<&str>,
        depth: Option<u32>,
    ) -> Result<Value, AppError> {
        let mut params = json!({});
        if let Some(fid) = frame_id {
            params["frameId"] = Value::String(fid.to_string());
        }
        if let Some(d) = depth {
            params["depth"] = Value::Number(d.into());
        }
        self.send(Some(session_id), "Accessibility.getFullAXTree", params)
            .await
    }

    /// Fetches the DOM box model for a `backendNodeId`.
    pub async fn dom_get_box_model(
        &self,
        session_id: &str,
        backend_node_id: i64,
    ) -> Result<Value, AppError> {
        self.send(
            Some(session_id),
            "DOM.getBoxModel",
            json!({ "backendNodeId": backend_node_id }),
        )
        .await
    }

    /// Fetches the owning `<iframe>` node for a child frame ID.
    pub async fn dom_get_frame_owner(
        &self,
        session_id: &str,
        frame_id: &str,
    ) -> Result<Value, AppError> {
        self.send(
            Some(session_id),
            "DOM.getFrameOwner",
            json!({ "frameId": frame_id }),
        )
        .await
    }

    /// Performs a hit-test lookup at frame-local integer coordinates `(x, y)`.
    pub async fn dom_get_node_for_location(
        &self,
        session_id: &str,
        x: i64,
        y: i64,
        include_user_agent_shadow_dom: bool,
    ) -> Result<Value, AppError> {
        self.send(
            Some(session_id),
            "DOM.getNodeForLocation",
            json!({
                "x": x,
                "y": y,
                "includeUserAgentShadowDOM": include_user_agent_shadow_dom,
            }),
        )
        .await
    }

    /// Describes a DOM node by `backendNodeId`.
    pub async fn dom_describe_node(
        &self,
        session_id: &str,
        backend_node_id: i64,
    ) -> Result<Value, AppError> {
        self.send(
            Some(session_id),
            "DOM.describeNode",
            json!({ "backendNodeId": backend_node_id }),
        )
        .await
    }

    /// Returns flattened `[name, value, ...]` attributes for a DOM `nodeId`.
    pub async fn dom_get_attributes(
        &self,
        session_id: &str,
        node_id: i64,
    ) -> Result<Vec<String>, AppError> {
        let res = self
            .send(
                Some(session_id),
                "DOM.getAttributes",
                json!({ "nodeId": node_id }),
            )
            .await?;
        let attrs = res
            .get("attributes")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        serde_json::from_value(attrs).map_err(|e| {
            AppError::new(
                ErrorCode::CdpError,
                format!("failed to parse DOM.getAttributes response: {e}"),
            )
        })
    }

    /// Scrolls the given `backendNodeId` into view only if it is not already visible.
    pub async fn dom_scroll_into_view_if_needed(
        &self,
        session_id: &str,
        backend_node_id: i64,
    ) -> Result<(), AppError> {
        self.send(
            Some(session_id),
            "DOM.scrollIntoViewIfNeeded",
            json!({ "backendNodeId": backend_node_id }),
        )
        .await?;
        Ok(())
    }

    /// Dispatches a mouse event via `Input.dispatchMouseEvent`.
    pub async fn input_dispatch_mouse_event(
        &self,
        session_id: &str,
        params: Value,
    ) -> Result<(), AppError> {
        self.input_dispatch_mouse_event_with_timeout(
            session_id,
            params,
            DEFAULT_CDP_COMMAND_TIMEOUT,
        )
        .await
    }

    /// Dispatches a mouse event via `Input.dispatchMouseEvent` bounded by `timeout`.
    pub async fn input_dispatch_mouse_event_with_timeout(
        &self,
        session_id: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<(), AppError> {
        self.send_with_timeout(
            Some(session_id),
            "Input.dispatchMouseEvent",
            params,
            timeout,
        )
        .await?;
        Ok(())
    }

    /// Dispatches a keyboard event via `Input.dispatchKeyEvent`.
    pub async fn input_dispatch_key_event(
        &self,
        session_id: &str,
        params: Value,
    ) -> Result<(), AppError> {
        self.send(Some(session_id), "Input.dispatchKeyEvent", params)
            .await?;
        Ok(())
    }

    /// Inserts Unicode text via `Input.insertText` without mutating clipboard or DOM.
    pub async fn input_insert_text(&self, session_id: &str, text: &str) -> Result<(), AppError> {
        self.send(
            Some(session_id),
            "Input.insertText",
            json!({ "text": text }),
        )
        .await?;
        Ok(())
    }

    /// Returns the Chrome `windowId` containing `target_id` (`Browser.getWindowForTarget`),
    /// or `Ok(None)` if the endpoint does not support the method (`-32601`) or omits `windowId`.
    pub async fn browser_get_window_for_target(
        &self,
        target_id: &str,
    ) -> Result<Option<i64>, AppError> {
        match self
            .send(
                None,
                "Browser.getWindowForTarget",
                json!({ "targetId": target_id }),
            )
            .await
        {
            Ok(val) => Ok(val.get("windowId").and_then(Value::as_i64)),
            Err(err) if is_method_not_found(&err) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Requests graceful browser shutdown (`Browser.close`).
    pub async fn browser_close(&self) -> Result<(), AppError> {
        self.browser_close_with_timeout(DEFAULT_CDP_COMMAND_TIMEOUT)
            .await
    }

    /// Requests graceful browser shutdown (`Browser.close`) bounded by `timeout`.
    pub async fn browser_close_with_timeout(&self, timeout: Duration) -> Result<(), AppError> {
        self.send_with_timeout(None, "Browser.close", json!({}), timeout)
            .await?;
        Ok(())
    }
}

fn handle_incoming_text(
    text: &str,
    pending: &Arc<Mutex<PendingMap>>,
    events_tx: &broadcast::Sender<CdpEvent>,
) {
    let Ok(msg) = serde_json::from_str::<Value>(text) else {
        return;
    };

    if let Some(id) = msg.get("id").and_then(Value::as_u64) {
        let waiter = pending.lock().ok().and_then(|mut map| map.remove(&id));
        if let Some(tx) = waiter {
            let response = if let Some(err_val) = msg.get("error") {
                let payload = serde_json::from_value::<CdpErrorPayload>(err_val.clone())
                    .unwrap_or_else(|_| CdpErrorPayload {
                        code: -32000,
                        message: err_val.to_string(),
                        data: None,
                    });
                RawResponse::ProtocolError(payload)
            } else {
                let result = msg
                    .get("result")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(Default::default()));
                RawResponse::Ok(result)
            };
            let _ = tx.send(response);
        }
        return;
    }

    if let Some(method) = msg.get("method").and_then(Value::as_str) {
        let event = CdpEvent {
            method: method.to_string(),
            session_id: msg
                .get("sessionId")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            params: msg
                .get("params")
                .cloned()
                .unwrap_or_else(|| Value::Object(Default::default())),
        };
        let _ = events_tx.send(event);
    }
}
