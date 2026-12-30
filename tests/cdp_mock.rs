use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use manual_browser::cdp::{
    CdpClient, CdpEvent, FrameSessionTree, attach_and_init_page, drain_and_init_child_sessions,
    init_child_iframe_session,
};
use manual_browser::error::ErrorCode;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Clone)]
struct RecordedCall {
    session_id: Option<String>,
    method: String,
    params: Value,
}

struct MockCdpServer {
    ws_url: String,
    recorded: Arc<Mutex<Vec<RecordedCall>>>,
    event_tx: mpsc::UnboundedSender<Value>,
}

impl MockCdpServer {
    async fn start<F>(handshake_delay: Duration, handler: F) -> Self
    where
        F: Fn(&RecordedCall) -> Result<Value, (i64, String)> + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_url = format!("ws://{addr}/devtools/browser/mock");
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_clone = Arc::clone(&recorded);
        let (event_tx, mut event_rx) = mpsc::unbounded_channel::<Value>();
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            if !handshake_delay.is_zero() {
                tokio::time::sleep(handshake_delay).await;
            }
            let Ok(ws_stream) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            let (mut sink, mut source) = ws_stream.split();

            loop {
                tokio::select! {
                    maybe_event = event_rx.recv() => {
                        let Some(event) = maybe_event else {
                            break;
                        };
                        if sink.send(Message::Text(event.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    maybe_msg = source.next() => {
                        let Some(Ok(msg)) = maybe_msg else {
                            break;
                        };
                        let Message::Text(text) = msg else {
                            continue;
                        };
                        let Ok(req) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        let id = req.get("id").and_then(Value::as_u64).unwrap_or(0);
                        let call = RecordedCall {
                            session_id: req.get("sessionId").and_then(Value::as_str).map(ToString::to_string),
                            method: req.get("method").and_then(Value::as_str).unwrap_or_default().to_string(),
                            params: req.get("params").cloned().unwrap_or_else(|| json!({})),
                        };
                        recorded_clone.lock().await.push(call.clone());

                        let resp = match handler(&call) {
                            Ok(result) => json!({ "id": id, "result": result }),
                            Err((code, message)) => json!({
                                "id": id,
                                "error": { "code": code, "message": message }
                            }),
                        };
                        if sink.send(Message::Text(resp.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        Self {
            ws_url,
            recorded,
            event_tx,
        }
    }

    async fn calls(&self) -> Vec<RecordedCall> {
        self.recorded.lock().await.clone()
    }

    fn emit(&self, event: Value) {
        self.event_tx.send(event).unwrap();
    }
}

async fn recv_event(rx: &mut tokio::sync::broadcast::Receiver<CdpEvent>) -> CdpEvent {
    tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("timed out waiting for CDP event")
        .expect("CDP event channel closed")
}

#[tokio::test]
async fn test_forbidden_runtime_methods_blocked_before_wire() {
    let server = MockCdpServer::start(Duration::ZERO, |_call| Ok(json!({}))).await;
    let client = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();

    for method in [
        "Runtime.enable",
        "Runtime.evaluate",
        "Page.addScriptToEvaluateOnNewDocument",
        "Debugger.enable",
    ] {
        let err = client.send(None, method, json!({})).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::CdpError, "method={method}");
    }

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        server.calls().await.is_empty(),
        "forbidden methods must never reach the WebSocket"
    );
}

#[tokio::test]
async fn test_attach_init_ignores_unsupported_automation_override() {
    let server = MockCdpServer::start(Duration::ZERO, |call| match call.method.as_str() {
        "Target.attachToTarget" => Ok(json!({ "sessionId": "sess-page-1" })),
        "Page.getFrameTree" => Ok(json!({ "frameTree": { "frame": { "id": "frame-main-1" } } })),
        "Emulation.setAutomationOverride" => Err((-32601, "Method not found".to_string())),
        _ => Ok(json!({})),
    })
    .await;

    let client = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let tree = attach_and_init_page(&client, "target-1").await.unwrap();

    assert_eq!(tree.page_session_id(), "sess-page-1");
    assert!(!tree.is_target_gone());
    assert!(tree.has_session("sess-page-1"));
    assert_eq!(tree.main_nav_generation(), 0);

    let calls = server.calls().await;
    assert!(calls.iter().all(|c| !c.method.starts_with("Runtime.")
        && c.method != "Page.addScriptToEvaluateOnNewDocument"));
    assert!(calls.iter().any(|c| c.method == "Target.attachToTarget"
        && c.params.get("flatten") == Some(&json!(true))
        && c.params.get("targetId") == Some(&json!("target-1"))));
    for required in [
        "Page.enable",
        "DOM.enable",
        "Accessibility.enable",
        "Target.setAutoAttach",
    ] {
        assert!(
            calls
                .iter()
                .any(|c| c.method == required && c.session_id.as_deref() == Some("sess-page-1")),
            "missing {required} on page session"
        );
    }
    assert!(calls.iter().any(|c| c.method == "Target.setDiscoverTargets"
        && c.params.get("discover") == Some(&json!(true))));
    assert!(calls.iter().any(|c| c.method == "Target.setAutoAttach"
        && c.params.get("autoAttach") == Some(&json!(true))
        && c.params.get("waitForDebuggerOnStart") == Some(&json!(false))
        && c.params.get("flatten") == Some(&json!(true))));
    assert!(
        calls
            .iter()
            .any(|c| c.method == "Emulation.setAutomationOverride"
                && c.params.get("enabled") == Some(&json!(false)))
    );
}

#[tokio::test]
async fn test_oopif_auto_attach_and_detach_lifecycle() {
    let server = MockCdpServer::start(Duration::ZERO, |call| match call.method.as_str() {
        "Target.attachToTarget" => Ok(json!({ "sessionId": "sess-page" })),
        "Page.getFrameTree" => Ok(json!({ "frameTree": { "frame": { "id": "frame-main" } } })),
        "DOM.enable" if call.session_id.as_deref() == Some("sess-gone") => {
            Err((-32001, "Session with given id not found.".to_string()))
        }
        _ => Ok(json!({})),
    })
    .await;

    let client = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let mut events = client.subscribe_events();
    let mut tree = attach_and_init_page(&client, "target-main").await.unwrap();

    server.emit(json!({
        "sessionId": "sess-page",
        "method": "Target.attachedToTarget",
        "params": {
            "sessionId": "sess-iframe-1",
            "targetInfo": {
                "targetId": "frame-oopif-1",
                "type": "iframe",
                "url": "https://frame.example/embed"
            }
        }
    }));

    let ev = recv_event(&mut events).await;
    tree.apply_event(&ev);
    assert!(tree.has_session("sess-iframe-1"));
    assert_eq!(tree.child_sessions().len(), 1);
    assert_eq!(tree.child_sessions()[0].frame_id, "frame-oopif-1");
    assert_eq!(tree.child_sessions()[0].parent_session_id, "sess-page");
    assert_eq!(tree.child_sessions()[0].url, "https://frame.example/embed");

    drain_and_init_child_sessions(&client, &mut tree)
        .await
        .unwrap();

    let calls = server.calls().await;
    let iframe_calls: Vec<&RecordedCall> = calls
        .iter()
        .filter(|c| c.session_id.as_deref() == Some("sess-iframe-1"))
        .collect();
    let iframe_methods: Vec<&str> = iframe_calls.iter().map(|c| c.method.as_str()).collect();
    assert_eq!(
        iframe_methods,
        vec!["DOM.enable", "Accessibility.enable", "Target.setAutoAttach"]
    );
    assert!(calls.iter().all(|c| !c.method.starts_with("Runtime.")));

    // Also verify nested OOPIF and already-detached child drain resilience.
    server.emit(json!({
        "sessionId": "sess-iframe-1",
        "method": "Target.attachedToTarget",
        "params": {
            "sessionId": "sess-iframe-nested",
            "targetInfo": {
                "targetId": "frame-nested",
                "type": "iframe",
                "url": "https://nested.example/"
            }
        }
    }));
    server.emit(json!({
        "sessionId": "sess-page",
        "method": "Target.attachedToTarget",
        "params": {
            "sessionId": "sess-gone",
            "targetInfo": {
                "targetId": "frame-gone",
                "type": "iframe",
                "url": "https://gone.example/"
            }
        }
    }));
    tree.apply_event(&recv_event(&mut events).await);
    tree.apply_event(&recv_event(&mut events).await);
    assert!(tree.has_session("sess-iframe-nested"));
    drain_and_init_child_sessions(&client, &mut tree)
        .await
        .unwrap();

    // Direct helper test on a standalone child session ID.
    init_child_iframe_session(&client, "sess-iframe-direct")
        .await
        .unwrap();
    let direct_methods: Vec<String> = server
        .calls()
        .await
        .into_iter()
        .filter(|c| c.session_id.as_deref() == Some("sess-iframe-direct"))
        .map(|c| c.method)
        .collect();
    assert_eq!(
        direct_methods,
        vec!["DOM.enable", "Accessibility.enable", "Target.setAutoAttach"]
    );

    // Detaching parent iframe removes it and its nested child session.
    server.emit(json!({
        "sessionId": "sess-page",
        "method": "Target.detachedFromTarget",
        "params": {
            "sessionId": "sess-iframe-1",
            "targetId": "frame-oopif-1"
        }
    }));
    tree.apply_event(&recv_event(&mut events).await);
    assert!(!tree.has_session("sess-iframe-1"));
    assert!(!tree.has_session("sess-iframe-nested"));
    assert!(tree.child_sessions().is_empty());
}

#[tokio::test]
async fn test_pinned_target_destroyed_marks_tab_gone() {
    let server = MockCdpServer::start(Duration::ZERO, |_call| Ok(json!({}))).await;
    let client = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let mut events = client.subscribe_events();
    let mut tree = FrameSessionTree::new("target-pinned", "sess-pinned", "frame-pinned");

    // Unrelated target destruction does not mark pinned tab gone.
    server.emit(json!({
        "method": "Target.targetDestroyed",
        "params": { "targetId": "target-other" }
    }));
    tree.apply_event(&recv_event(&mut events).await);
    assert!(!tree.is_target_gone());

    // Pinned target destruction marks tab gone.
    server.emit(json!({
        "method": "Target.targetDestroyed",
        "params": { "targetId": "target-pinned" }
    }));
    tree.apply_event(&recv_event(&mut events).await);
    assert!(tree.is_target_gone());
}

#[tokio::test]
async fn test_main_nav_generation_increments_on_main_frame_only() {
    let mut tree = FrameSessionTree::new("target-1", "sess-page", "frame-main");
    assert_eq!(tree.main_nav_generation(), 0);

    // Subframe navigation (parentId present) must not increment.
    tree.apply_event(&CdpEvent {
        session_id: Some("sess-page".to_string()),
        method: "Page.frameNavigated".to_string(),
        params: json!({
            "frame": { "id": "frame-sub", "parentId": "frame-main", "url": "https://sub.example" }
        }),
    });
    assert_eq!(tree.main_nav_generation(), 0);

    // Child OOPIF session main frame navigation must not increment.
    tree.apply_event(&CdpEvent {
        session_id: Some("sess-page".to_string()),
        method: "Target.attachedToTarget".to_string(),
        params: json!({
            "sessionId": "sess-child",
            "targetInfo": { "targetId": "frame-child", "type": "iframe", "url": "https://child.example" }
        }),
    });
    tree.apply_event(&CdpEvent {
        session_id: Some("sess-child".to_string()),
        method: "Page.frameNavigated".to_string(),
        params: json!({
            "frame": { "id": "frame-child", "url": "https://child.example/next" }
        }),
    });
    assert_eq!(tree.main_nav_generation(), 0);

    // Main-frame navigation without parentId increments.
    tree.apply_event(&CdpEvent {
        session_id: Some("sess-page".to_string()),
        method: "Page.frameNavigated".to_string(),
        params: json!({
            "frame": { "id": "frame-main", "url": "https://example.com/a" }
        }),
    });
    assert_eq!(tree.main_nav_generation(), 1);

    // Main-frame navigation with explicit null parentId also increments.
    tree.apply_event(&CdpEvent {
        session_id: Some("sess-page".to_string()),
        method: "Page.frameNavigated".to_string(),
        params: json!({
            "frame": { "id": "frame-main", "parentId": null, "url": "https://example.com/b" }
        }),
    });
    assert_eq!(tree.main_nav_generation(), 2);
}

#[tokio::test]
async fn test_slow_connect_fires_consent_callback() {
    let server = MockCdpServer::start(Duration::from_millis(2200), |_call| Ok(json!({}))).await;
    let fired = Arc::new(AtomicUsize::new(0));
    let fired_cb = Arc::clone(&fired);

    let client = CdpClient::connect(
        &server.ws_url,
        Duration::from_secs(5),
        Some(Box::new(move || {
            fired_cb.fetch_add(1, Ordering::SeqCst);
        })),
    )
    .await
    .unwrap();

    assert_eq!(
        fired.load(Ordering::SeqCst),
        1,
        "on_slow_connect must fire exactly once when handshake exceeds 2s"
    );
    drop(client);

    // Fast connect must not fire callback.
    let fast_server = MockCdpServer::start(Duration::ZERO, |_call| Ok(json!({}))).await;
    let fast_fired = Arc::new(AtomicUsize::new(0));
    let fast_cb = Arc::clone(&fast_fired);
    let _fast_client = CdpClient::connect(
        &fast_server.ws_url,
        Duration::from_secs(5),
        Some(Box::new(move || {
            fast_cb.fetch_add(1, Ordering::SeqCst);
        })),
    )
    .await
    .unwrap();
    assert_eq!(fast_fired.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn test_typed_wrappers_and_create_target_new_window() {
    let server = MockCdpServer::start(Duration::ZERO, |call| match call.method.as_str() {
        "Target.createTarget" => Ok(json!({ "targetId": "new-target-1" })),
        "Target.closeTarget" => Ok(json!({ "success": true })),
        "Browser.getWindowForTarget" => {
            let tid = call
                .params
                .get("targetId")
                .and_then(Value::as_str)
                .unwrap_or("");
            match tid {
                "t1" => Ok(json!({ "windowId": 7, "bounds": { "windowState": "normal" } })),
                "missing-method" => Err((-32601, "Method not found".to_string())),
                _ => Err((-32000, "Browser window not found".to_string())),
            }
        }
        "Target.getTargets" => Ok(json!({
            "targetInfos": [{
                "targetId": "t1",
                "type": "page",
                "title": "Example",
                "url": "https://example.com",
                "attached": true
            }]
        })),
        "Page.captureScreenshot" => Ok(json!({ "data": "iVBORw0KGgo=" })),
        "DOM.getAttributes" => Ok(json!({ "attributes": ["id", "btn", "type", "submit"] })),
        _ => Ok(json!({})),
    })
    .await;

    let client = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();

    assert_eq!(
        client.create_target("about:blank", true).await.unwrap(),
        "new-target-1"
    );
    assert_eq!(
        client
            .create_target("https://example.com", false)
            .await
            .unwrap(),
        "new-target-1"
    );
    assert!(client.close_target("new-target-1").await.unwrap());
    let targets = client.get_targets().await.unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].target_id, "t1");
    assert_eq!(targets[0].target_type, "page");

    let sid = "sess-1";
    client
        .page_navigate(sid, "https://example.com")
        .await
        .unwrap();
    client.page_reload(sid, false).await.unwrap();
    client.page_get_navigation_history(sid).await.unwrap();
    client.page_navigate_to_history_entry(sid, 2).await.unwrap();
    client.page_get_frame_tree(sid).await.unwrap();
    client.page_get_layout_metrics(sid).await.unwrap();
    let png = client
        .page_capture_screenshot(sid, "png", false)
        .await
        .unwrap();
    assert_eq!(png, "iVBORw0KGgo=");
    client.ax_get_full_tree(sid, None, None).await.unwrap();
    client.dom_get_box_model(sid, 42).await.unwrap();
    client.dom_get_frame_owner(sid, "frame-1").await.unwrap();
    client
        .dom_get_node_for_location(sid, 10, 20, true)
        .await
        .unwrap();
    client.dom_describe_node(sid, 42).await.unwrap();
    let attrs = client.dom_get_attributes(sid, 7).await.unwrap();
    assert_eq!(attrs, vec!["id", "btn", "type", "submit"]);
    client
        .dom_scroll_into_view_if_needed(sid, 42)
        .await
        .unwrap();
    client
        .input_dispatch_mouse_event(sid, json!({ "type": "mouseMoved", "x": 10, "y": 20 }))
        .await
        .unwrap();
    client
        .input_dispatch_key_event(sid, json!({ "type": "keyDown", "key": "a" }))
        .await
        .unwrap();
    client.input_insert_text(sid, "你好").await.unwrap();
    client.browser_close().await.unwrap();

    assert_eq!(
        client
            .create_target_with_options("about:blank", false, true)
            .await
            .unwrap(),
        "new-target-1"
    );
    assert_eq!(
        client
            .create_target_with_options("about:blank", true, true)
            .await
            .unwrap(),
        "new-target-1"
    );
    assert_eq!(
        client.browser_get_window_for_target("t1").await.unwrap(),
        Some(7)
    );
    assert_eq!(
        client
            .browser_get_window_for_target("missing-method")
            .await
            .unwrap(),
        None
    );
    assert!(client.browser_get_window_for_target("gone").await.is_err());

    let calls = server.calls().await;
    assert_eq!(calls[0].method, "Target.createTarget");
    assert_eq!(calls[0].params.get("newWindow"), Some(&json!(true)));
    assert_eq!(calls[1].method, "Target.createTarget");
    assert_eq!(calls[1].params.get("newWindow"), Some(&json!(false)));
    assert!(calls.iter().all(|c| !c.method.starts_with("Runtime.")
        && c.method != "Page.addScriptToEvaluateOnNewDocument"));
    let bg_call = calls.iter().find(|c| {
        c.method == "Target.createTarget"
            && c.params.get("newWindow") == Some(&json!(false))
            && c.params.get("background") == Some(&json!(true))
    });
    assert!(
        bg_call.is_some(),
        "expected background: true when newWindow: false"
    );
    let new_win_bg_call = calls
        .iter()
        .rev()
        .find(|c| {
            c.method == "Target.createTarget" && c.params.get("newWindow") == Some(&json!(true))
        })
        .unwrap();
    assert!(
        new_win_bg_call.params.get("background").is_none(),
        "must never send background: true alongside newWindow: true: {new_win_bg_call:?}"
    );
}

#[tokio::test]
async fn test_concurrent_send_and_abrupt_server_close_never_hangs() {
    for iter in 0..25 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_url = format!("ws://{addr}/devtools/browser/race");
        let close_delay = Duration::from_micros((iter % 5) * 300);

        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let Ok(ws_stream) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            tokio::time::sleep(close_delay).await;
            drop(ws_stream);
        });

        let client = CdpClient::connect(&ws_url, Duration::from_secs(5), None)
            .await
            .unwrap();

        let mut handles = Vec::with_capacity(16);
        for _ in 0..16 {
            let c = client.clone();
            handles.push(tokio::spawn(async move {
                tokio::time::timeout(
                    Duration::from_secs(2),
                    c.send(None, "Target.getTargets", json!({})),
                )
                .await
                .expect("send hung across abrupt server close")
            }));
        }

        for handle in handles {
            let res = handle.await.unwrap();
            if let Err(err) = res {
                assert_eq!(err.code, ErrorCode::CdpError);
            }
        }

        let err = tokio::time::timeout(
            Duration::from_secs(2),
            client.send(None, "Target.getTargets", json!({})),
        )
        .await
        .expect("post-close send hung")
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::CdpError);
    }
}

#[tokio::test]
async fn test_send_with_timeout_cleans_pending_and_keeps_client_usable() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}/devtools/browser/timeout");

    tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let Ok(ws_stream) = tokio_tungstenite::accept_async(stream).await else {
            return;
        };
        let (mut sink, mut source) = ws_stream.split();
        let mut count = 0usize;
        while let Some(Ok(Message::Text(text))) = source.next().await {
            let Ok(req) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            count += 1;
            if count == 1 {
                // Intentionally ignore the first request to trigger send_with_timeout.
                continue;
            }
            let id = req.get("id").and_then(Value::as_u64).unwrap_or(0);
            let resp = json!({ "id": id, "result": { "ok": true } });
            if sink
                .send(Message::Text(resp.to_string().into()))
                .await
                .is_err()
            {
                break;
            }
        }
    });

    let client = CdpClient::connect(&ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();

    let start = std::time::Instant::now();
    let first = client
        .send_with_timeout(
            None,
            "Target.getTargets",
            json!({}),
            Duration::from_millis(120),
        )
        .await
        .unwrap_err();
    assert_eq!(first.code, ErrorCode::ConnectTimeout);
    assert!(start.elapsed() < Duration::from_secs(1));

    let second = client
        .send_with_timeout(None, "Target.getTargets", json!({}), Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(second, json!({ "ok": true }));
}

#[tokio::test]
async fn test_cdp_input_driver_recovers_stalled_wheel_via_bring_to_front() {
    use manual_browser::human::{CdpInputDriver, InputDriver};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}/devtools/browser/wake");
    let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded_srv = Arc::clone(&recorded);

    tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let Ok(ws_stream) = tokio_tungstenite::accept_async(stream).await else {
            return;
        };
        let (mut sink, mut source) = ws_stream.split();
        let mut brought_to_front = false;
        while let Some(Ok(Message::Text(text))) = source.next().await {
            let Ok(req) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let id = req.get("id").and_then(Value::as_u64).unwrap_or(0);
            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
            recorded_srv.lock().await.push(method.to_string());

            if method == "Input.dispatchMouseEvent" && !brought_to_front {
                // Simulate macOS minimized-window stall before Page.bringToFront.
                continue;
            }
            if method == "Page.bringToFront" {
                brought_to_front = true;
            }
            let resp = json!({ "id": id, "result": {} });
            if sink
                .send(Message::Text(resp.to_string().into()))
                .await
                .is_err()
            {
                break;
            }
        }
    });

    let client = CdpClient::connect(&ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let driver =
        CdpInputDriver::new(client, "sess-1").with_event_timeout(Duration::from_millis(120));

    driver.mouse_wheel(300.0, 300.0, 0.0, 150.0).await.unwrap();

    let methods = recorded.lock().await.clone();
    assert_eq!(
        methods,
        vec![
            "Input.dispatchMouseEvent",
            "Page.bringToFront",
            "Input.dispatchMouseEvent",
        ]
    );
}

#[tokio::test]
async fn test_cdp_input_driver_wakes_at_most_once_per_instance() {
    use manual_browser::human::{CdpInputDriver, InputDriver};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}/devtools/browser/wake-once");
    let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded_srv = Arc::clone(&recorded);

    tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let Ok(ws_stream) = tokio_tungstenite::accept_async(stream).await else {
            return;
        };
        let (mut sink, mut source) = ws_stream.split();
        while let Some(Ok(Message::Text(text))) = source.next().await {
            let Ok(req) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let id = req.get("id").and_then(Value::as_u64).unwrap_or(0);
            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
            recorded_srv.lock().await.push(method.to_string());
            if method == "Input.dispatchMouseEvent" {
                // Keep stalling even after wake to verify we never call Page.bringToFront twice.
                continue;
            }
            let resp = json!({ "id": id, "result": {} });
            if sink
                .send(Message::Text(resp.to_string().into()))
                .await
                .is_err()
            {
                break;
            }
        }
    });

    let client = CdpClient::connect(&ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let driver =
        CdpInputDriver::new(client, "sess-1").with_event_timeout(Duration::from_millis(80));

    let err1 = driver.mouse_move(10.0, 20.0).await.unwrap_err();
    assert_eq!(err1.code, ErrorCode::ConnectTimeout);
    let err2 = driver
        .mouse_wheel(10.0, 20.0, 0.0, 100.0)
        .await
        .unwrap_err();
    assert_eq!(err2.code, ErrorCode::ConnectTimeout);

    let methods = recorded.lock().await.clone();
    let wake_count = methods
        .iter()
        .filter(|m| m.as_str() == "Page.bringToFront")
        .count();
    assert_eq!(
        wake_count, 1,
        "CdpInputDriver must call Page.bringToFront at most once per instance: {methods:?}"
    );
}
