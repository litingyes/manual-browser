use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use manual_browser::cdp::{CdpClient, FrameSessionTree};
use manual_browser::config::PacePreset;
use manual_browser::error::ErrorCode;
use manual_browser::human::{CdpInputDriver, HumanEngine};
use manual_browser::snapshot::{
    SnapshotOpts, SnapshotStore, capture_snapshot, collect_focused_ax_node, collect_page_signals,
    resolve_and_guard_target,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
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
}

impl MockCdpServer {
    async fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedCall) -> Result<Value, (i64, String)> + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_url = format!("ws://{addr}/devtools/browser/mock");
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_clone = Arc::clone(&recorded);
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let Ok(ws_stream) = tokio_tungstenite::accept_async(stream).await else {
                return;
            };
            let (mut sink, mut source) = ws_stream.split();

            while let Some(Ok(msg)) = source.next().await {
                let Message::Text(text) = msg else {
                    continue;
                };
                let Ok(req) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                let id = req.get("id").and_then(Value::as_u64).unwrap_or(0);
                let call = RecordedCall {
                    session_id: req
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    method: req
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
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
                if sink
                    .send(Message::Text(resp.to_string().into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });

        Self { ws_url, recorded }
    }

    async fn calls(&self) -> Vec<RecordedCall> {
        self.recorded.lock().await.clone()
    }
}

fn make_tree_with_oopif() -> FrameSessionTree {
    let mut tree = FrameSessionTree::new("tab-1", "sess-main", "frame-main");
    tree.apply_event(&manual_browser::cdp::CdpEvent {
        method: "Target.attachedToTarget".to_string(),
        session_id: Some("sess-main".to_string()),
        params: json!({
            "sessionId": "sess-child",
            "targetInfo": {
                "targetId": "frame-child",
                "type": "iframe",
                "url": "https://checkout.example/embed"
            }
        }),
    });
    let _ = tree.take_pending_child_sessions();
    tree
}

fn layout_metrics_json() -> Value {
    json!({
        "cssVisualViewport": {
            "clientWidth": 1280.0,
            "clientHeight": 800.0,
            "pageX": 0.0,
            "pageY": 0.0,
            "scale": 1.0
        },
        "devicePixelRatio": 2.0
    })
}

fn nav_history_json(url: &str, title: &str) -> Value {
    json!({
        "currentIndex": 0,
        "entries": [{
            "id": 1,
            "url": url,
            "title": title
        }]
    })
}

#[tokio::test]
async fn test_oopif_snapshot_offset_and_clipping() {
    let server =
        MockCdpServer::start(
            |call| match (call.session_id.as_deref(), call.method.as_str()) {
                (Some("sess-main"), "Page.getNavigationHistory") => {
                    Ok(nav_history_json("https://shop.example/pay", "Checkout"))
                }
                (Some("sess-main"), "Page.getFrameTree") => Ok(json!({
                    "frameTree": {
                        "frame": { "id": "frame-main", "url": "https://shop.example/pay" },
                        "childFrames": []
                    }
                })),
                (Some("sess-main"), "Page.getLayoutMetrics") => Ok(layout_metrics_json()),
                (Some("sess-main"), "Accessibility.getFullAXTree") => Ok(json!({
                    "nodes": [
                        {
                            "nodeId": "m1",
                            "role": { "value": "RootWebArea" },
                            "name": { "value": "Checkout" },
                            "childIds": ["m2", "m3"]
                        },
                        {
                            "nodeId": "m2",
                            "role": { "value": "heading" },
                            "name": { "value": "Order Summary" },
                            "childIds": []
                        },
                        {
                            "nodeId": "m3",
                            "role": { "value": "Iframe" },
                            "name": { "value": "Payment Frame" },
                            "backendDOMNodeId": 500,
                            "childIds": []
                        }
                    ]
                })),
                (Some("sess-main"), "DOM.getFrameOwner") => {
                    let frame_id = call.params.get("frameId").and_then(Value::as_str);
                    if frame_id == Some("frame-child") {
                        Ok(json!({ "backendNodeId": 500 }))
                    } else {
                        Err((-32000, "unknown frame".to_string()))
                    }
                }
                (Some("sess-main"), "DOM.getBoxModel") => {
                    let bid = call.params.get("backendNodeId").and_then(Value::as_i64);
                    if bid == Some(500) {
                        Ok(json!({
                            "model": {
                                "content": [100.0, 200.0, 400.0, 200.0, 400.0, 500.0, 100.0, 500.0],
                                "border": [96.0, 196.0, 404.0, 196.0, 404.0, 504.0, 96.0, 504.0]
                            }
                        }))
                    } else {
                        Err((-32000, "node not found".to_string()))
                    }
                }
                (Some("sess-child"), "Accessibility.getFullAXTree") => Ok(json!({
                    "nodes": [
                        {
                            "nodeId": "c1",
                            "role": { "value": "RootWebArea" },
                            "name": { "value": "Embed" },
                            "childIds": ["c2", "c3"]
                        },
                        {
                            "nodeId": "c2",
                            "role": { "value": "button" },
                            "name": { "value": "Pay Now" },
                            "backendDOMNodeId": 42,
                            "childIds": []
                        },
                        {
                            "nodeId": "c3",
                            "role": { "value": "button" },
                            "name": { "value": "Clipped Off" },
                            "backendDOMNodeId": 43,
                            "childIds": []
                        }
                    ]
                })),
                (Some("sess-child"), "DOM.getBoxModel") => {
                    let bid = call.params.get("backendNodeId").and_then(Value::as_i64);
                    match bid {
                        Some(42) => Ok(json!({
                            "model": {
                                "content": [20.0, 30.0, 100.0, 30.0, 100.0, 60.0, 20.0, 60.0]
                            }
                        })),
                        Some(43) => Ok(json!({
                            "model": {
                                // Outside iframe 300x300 content area -> clipped out!
                                "content": [350.0, 350.0, 420.0, 350.0, 420.0, 380.0, 350.0, 380.0]
                            }
                        })),
                        _ => Err((-32000, "node not found".to_string())),
                    }
                }
                _ => Ok(json!({})),
            },
        )
        .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let tree = make_tree_with_oopif();
    let mut store = SnapshotStore::new();

    let res = capture_snapshot(
        &cdp,
        &tree,
        &mut store,
        SnapshotOpts {
            interactive_only: true,
            delta: false,
            max_depth: None,
        },
    )
    .await
    .unwrap();

    assert_eq!(res.url, "https://shop.example/pay");
    assert_eq!(res.title, "Checkout");
    assert_eq!(res.viewport, (1280.0, 800.0));
    assert!((res.dpr - 2.0).abs() < 1e-6);

    // Unified snapshot nests child button beneath [iframe ...].
    let iframe_pos = res.text.find("[iframe").expect("missing iframe header");
    let button_pos = res.text.find("Pay Now").expect("missing Pay Now button");
    assert!(
        button_pos > iframe_pos,
        "expected Pay Now nested after [iframe]:\n{}",
        res.text
    );
    let iframe_line = res.text[iframe_pos..].lines().next().unwrap();
    let iframe_indent = iframe_line.len() - iframe_line.trim_start().len();
    let button_line = res
        .text
        .lines()
        .find(|line| line.contains("Pay Now"))
        .unwrap();
    let button_indent = button_line.len() - button_line.trim_start().len();
    assert!(
        button_indent > iframe_indent
            || res
                .text
                .lines()
                .find(|l| l.contains("[iframe"))
                .unwrap()
                .starts_with("- [iframe"),
        "expected button indented beneath iframe:\n{}",
        res.text
    );

    let pay_entry = store
        .entries()
        .into_iter()
        .find(|e| e.name == "Pay Now")
        .expect("missing Pay Now ref entry");
    assert_eq!(pay_entry.key.session_id, "sess-child");
    assert_eq!(pay_entry.key.frame_id, "frame-child");
    assert_eq!(pay_entry.key.backend_dom_node_id, 42);
    let vb = pay_entry
        .viewport_box
        .expect("Pay Now viewport_box should exist");
    assert!((vb.x - 120.0).abs() < 1e-6);
    assert!((vb.y - 230.0).abs() < 1e-6);
    assert!((vb.width - 80.0).abs() < 1e-6);
    assert!((vb.height - 30.0).abs() < 1e-6);

    let clipped_entry = store
        .entries()
        .into_iter()
        .find(|e| e.name == "Clipped Off")
        .expect("missing Clipped Off ref entry");
    assert!(
        clipped_entry.viewport_box.is_none(),
        "button outside iframe bounds should be clipped to None"
    );

    let calls = server.calls().await;
    assert!(
        calls.iter().all(|c| !c.method.starts_with("Runtime.")),
        "found forbidden Runtime.* call: {calls:?}"
    );
}

#[tokio::test]
async fn test_guard_stale_ref_on_detached_oopif_or_missing_box() {
    let server =
        MockCdpServer::start(
            |call| match (call.session_id.as_deref(), call.method.as_str()) {
                (Some("sess-main"), "Page.getNavigationHistory") => {
                    Ok(nav_history_json("https://shop.example/pay", "Checkout"))
                }
                (Some("sess-main"), "Page.getFrameTree") => Ok(json!({
                    "frameTree": {
                        "frame": { "id": "frame-main", "url": "https://shop.example/pay" },
                        "childFrames": []
                    }
                })),
                (Some("sess-main"), "Page.getLayoutMetrics") => Ok(layout_metrics_json()),
                (Some("sess-main"), "Accessibility.getFullAXTree") => Ok(json!({
                    "nodes": [
                        {
                            "nodeId": "m1",
                            "role": { "value": "RootWebArea" },
                            "name": { "value": "Checkout" },
                            "childIds": ["m2", "m3"]
                        },
                        {
                            "nodeId": "m2",
                            "role": { "value": "button" },
                            "name": { "value": "Vanishing" },
                            "backendDOMNodeId": 99,
                            "childIds": []
                        },
                        {
                            "nodeId": "m3",
                            "role": { "value": "Iframe" },
                            "name": { "value": "Payment" },
                            "backendDOMNodeId": 500,
                            "childIds": []
                        }
                    ]
                })),
                (Some("sess-main"), "DOM.getFrameOwner") => Ok(json!({ "backendNodeId": 500 })),
                (Some("sess-main"), "DOM.getBoxModel") => {
                    let bid = call.params.get("backendNodeId").and_then(Value::as_i64);
                    if bid == Some(500) {
                        Ok(json!({
                            "model": {
                                "content": [100.0, 200.0, 400.0, 200.0, 400.0, 500.0, 100.0, 500.0]
                            }
                        }))
                    } else {
                        // Missing/empty box model for button 99
                        Ok(json!({ "model": {} }))
                    }
                }
                (Some("sess-child"), "Accessibility.getFullAXTree") => Ok(json!({
                    "nodes": [
                        {
                            "nodeId": "c1",
                            "role": { "value": "RootWebArea" },
                            "name": { "value": "Embed" },
                            "childIds": ["c2"]
                        },
                        {
                            "nodeId": "c2",
                            "role": { "value": "button" },
                            "name": { "value": "ChildBtn" },
                            "backendDOMNodeId": 42,
                            "childIds": []
                        }
                    ]
                })),
                (Some("sess-child"), "DOM.getBoxModel") => Ok(json!({
                    "model": {
                        "content": [20.0, 30.0, 100.0, 30.0, 100.0, 60.0, 20.0, 60.0]
                    }
                })),
                _ => Ok(json!({})),
            },
        )
        .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let mut tree = make_tree_with_oopif();
    let mut store = SnapshotStore::new();
    capture_snapshot(&cdp, &tree, &mut store, SnapshotOpts::default())
        .await
        .unwrap();

    let vanishing_ref = store
        .entries()
        .into_iter()
        .find(|e| e.name == "Vanishing")
        .unwrap()
        .ref_id
        .clone();
    let child_ref = store
        .entries()
        .into_iter()
        .find(|e| e.name == "ChildBtn")
        .unwrap()
        .ref_id
        .clone();

    let mut human = HumanEngine::new(PacePreset::Brisk, 42);
    let driver = CdpInputDriver::new(cdp.clone(), "sess-main");

    // Case 1: Empty DOM.getBoxModel -> StaleRef.
    let err = resolve_and_guard_target(&cdp, &tree, &store, &mut human, &driver, &vanishing_ref)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::StaleRef);

    // Case 2: Detached child OOPIF -> StaleRef.
    tree.apply_event(&manual_browser::cdp::CdpEvent {
        method: "Target.detachedFromTarget".to_string(),
        session_id: None,
        params: json!({ "sessionId": "sess-child", "targetId": "frame-child" }),
    });
    let err = resolve_and_guard_target(&cdp, &tree, &store, &mut human, &driver, &child_ref)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::StaleRef);
}

#[tokio::test]
async fn test_guard_two_stage_occlusion_outer_and_inner() {
    // Subcase A: Outer main session hit-test hits cookie banner div (777) instead of iframe owner (500).
    let outer_server =
        MockCdpServer::start(
            |call| match (call.session_id.as_deref(), call.method.as_str()) {
                (Some("sess-main"), "Page.getNavigationHistory") => {
                    Ok(nav_history_json("https://shop.example/pay", "Checkout"))
                }
                (Some("sess-main"), "Page.getFrameTree") => Ok(json!({
                    "frameTree": {
                        "frame": { "id": "frame-main", "url": "https://shop.example/pay" },
                        "childFrames": []
                    }
                })),
                (Some("sess-main"), "Page.getLayoutMetrics") => Ok(layout_metrics_json()),
                (Some("sess-main"), "Accessibility.getFullAXTree") => Ok(json!({
                    "nodes": [
                        {
                            "nodeId": "m1",
                            "role": { "value": "RootWebArea" },
                            "name": { "value": "Checkout" },
                            "childIds": ["m2"]
                        },
                        {
                            "nodeId": "m2",
                            "role": { "value": "Iframe" },
                            "name": { "value": "Pay" },
                            "backendDOMNodeId": 500,
                            "childIds": []
                        }
                    ]
                })),
                (Some("sess-main"), "DOM.getFrameOwner") => Ok(json!({ "backendNodeId": 500 })),
                (Some("sess-main"), "DOM.getBoxModel") => Ok(json!({
                    "model": { "content": [100.0, 200.0, 400.0, 200.0, 400.0, 500.0, 100.0, 500.0] }
                })),
                (Some("sess-main"), "DOM.getNodeForLocation") => {
                    Ok(json!({ "backendNodeId": 777 }))
                }
                (Some("sess-main"), "DOM.describeNode") => {
                    let bid = call.params.get("backendNodeId").and_then(Value::as_i64);
                    if bid == Some(777) {
                        Ok(json!({
                            "node": {
                                "nodeId": 77,
                                "backendNodeId": 777,
                                "nodeName": "DIV",
                                "localName": "div",
                                "attributes": ["id", "cookie-banner", "role", "dialog"]
                            }
                        }))
                    } else {
                        Ok(json!({
                            "node": {
                                "nodeId": 50,
                                "backendNodeId": 500,
                                "nodeName": "IFRAME",
                                "localName": "iframe",
                                "attributes": []
                            }
                        }))
                    }
                }
                (Some("sess-child"), "Accessibility.getFullAXTree") => Ok(json!({
                    "nodes": [
                        {
                            "nodeId": "c1",
                            "role": { "value": "RootWebArea" },
                            "name": { "value": "Embed" },
                            "childIds": ["c2"]
                        },
                        {
                            "nodeId": "c2",
                            "role": { "value": "button" },
                            "name": { "value": "Pay Now" },
                            "backendDOMNodeId": 42,
                            "childIds": []
                        }
                    ]
                })),
                (Some("sess-child"), "DOM.getBoxModel") => Ok(json!({
                    "model": { "content": [20.0, 30.0, 100.0, 30.0, 100.0, 60.0, 20.0, 60.0] }
                })),
                _ => Ok(json!({})),
            },
        )
        .await;

    let cdp = CdpClient::connect(&outer_server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let tree = make_tree_with_oopif();
    let mut store = SnapshotStore::new();
    capture_snapshot(&cdp, &tree, &mut store, SnapshotOpts::default())
        .await
        .unwrap();
    let btn_ref = store.entries()[0].ref_id.clone();
    let mut human = HumanEngine::new(PacePreset::Brisk, 7);
    let driver = CdpInputDriver::new(cdp.clone(), "sess-main");

    let err = resolve_and_guard_target(&cdp, &tree, &store, &mut human, &driver, &btn_ref)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Occluded);
    assert!(
        err.message.contains("cookie-banner") || err.message.contains("div"),
        "expected obstructing element info in message: {}",
        err.message
    );

    // Subcase B: Outer hit-test passes (500), inner child hit-test hits inner overlay (888) instead of button (42).
    let inner_server =
        MockCdpServer::start(
            |call| match (call.session_id.as_deref(), call.method.as_str()) {
                (Some("sess-main"), "Page.getNavigationHistory") => {
                    Ok(nav_history_json("https://shop.example/pay", "Checkout"))
                }
                (Some("sess-main"), "Page.getFrameTree") => Ok(json!({
                    "frameTree": {
                        "frame": { "id": "frame-main", "url": "https://shop.example/pay" },
                        "childFrames": []
                    }
                })),
                (Some("sess-main"), "Page.getLayoutMetrics") => Ok(layout_metrics_json()),
                (Some("sess-main"), "Accessibility.getFullAXTree") => Ok(json!({
                    "nodes": [
                        {
                            "nodeId": "m1",
                            "role": { "value": "RootWebArea" },
                            "name": { "value": "Checkout" },
                            "childIds": ["m2"]
                        },
                        {
                            "nodeId": "m2",
                            "role": { "value": "Iframe" },
                            "name": { "value": "Pay" },
                            "backendDOMNodeId": 500,
                            "childIds": []
                        }
                    ]
                })),
                (Some("sess-main"), "DOM.getFrameOwner") => Ok(json!({ "backendNodeId": 500 })),
                (Some("sess-main"), "DOM.getBoxModel") => Ok(json!({
                    "model": { "content": [100.0, 200.0, 400.0, 200.0, 400.0, 500.0, 100.0, 500.0] }
                })),
                (Some("sess-main"), "DOM.getNodeForLocation") => {
                    Ok(json!({ "backendNodeId": 500 }))
                }
                (Some("sess-child"), "Accessibility.getFullAXTree") => Ok(json!({
                    "nodes": [
                        {
                            "nodeId": "c1",
                            "role": { "value": "RootWebArea" },
                            "name": { "value": "Embed" },
                            "childIds": ["c2"]
                        },
                        {
                            "nodeId": "c2",
                            "role": { "value": "button" },
                            "name": { "value": "Pay Now" },
                            "backendDOMNodeId": 42,
                            "childIds": []
                        }
                    ]
                })),
                (Some("sess-child"), "DOM.getBoxModel") => Ok(json!({
                    "model": { "content": [20.0, 30.0, 100.0, 30.0, 100.0, 60.0, 20.0, 60.0] }
                })),
                (Some("sess-child"), "DOM.getNodeForLocation") => {
                    Ok(json!({ "backendNodeId": 888 }))
                }
                (Some("sess-child"), "DOM.describeNode") => {
                    let bid = call.params.get("backendNodeId").and_then(Value::as_i64);
                    if bid == Some(888) {
                        Ok(json!({
                            "node": {
                                "nodeId": 88,
                                "backendNodeId": 888,
                                "nodeName": "DIV",
                                "localName": "div",
                                "attributes": ["id", "inner-modal"]
                            }
                        }))
                    } else {
                        Ok(json!({
                            "node": {
                                "nodeId": 42,
                                "backendNodeId": 42,
                                "nodeName": "BUTTON",
                                "localName": "button",
                                "attributes": []
                            }
                        }))
                    }
                }
                _ => Ok(json!({})),
            },
        )
        .await;

    let cdp = CdpClient::connect(&inner_server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let tree = make_tree_with_oopif();
    let mut store = SnapshotStore::new();
    capture_snapshot(&cdp, &tree, &mut store, SnapshotOpts::default())
        .await
        .unwrap();
    let btn_ref = store.entries()[0].ref_id.clone();
    let mut human = HumanEngine::new(PacePreset::Brisk, 7);
    let driver = CdpInputDriver::new(cdp.clone(), "sess-main");

    let err = resolve_and_guard_target(&cdp, &tree, &store, &mut human, &driver, &btn_ref)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Occluded);
    assert!(
        err.message.contains("inner-modal") || err.message.contains("div"),
        "expected inner obstructing element info in message: {}",
        err.message
    );
}

#[tokio::test]
async fn test_guard_suppress_typos_for_password_and_email() {
    let server = MockCdpServer::start(|call| match call.method.as_str() {
        "Page.getNavigationHistory" => Ok(nav_history_json("https://example.com/login", "Login")),
        "Page.getFrameTree" => Ok(json!({
            "frameTree": {
                "frame": { "id": "frame-main", "url": "https://example.com/login" },
                "childFrames": []
            }
        })),
        "Page.getLayoutMetrics" => Ok(layout_metrics_json()),
        "Accessibility.getFullAXTree" => Ok(json!({
            "nodes": [
                {
                    "nodeId": "1",
                    "role": { "value": "RootWebArea" },
                    "name": { "value": "Login" },
                    "childIds": ["2", "3", "4"]
                },
                {
                    "nodeId": "2",
                    "role": { "value": "textbox" },
                    "name": { "value": "Password" },
                    "backendDOMNodeId": 10,
                    "childIds": []
                },
                {
                    "nodeId": "3",
                    "role": { "value": "textbox" },
                    "name": { "value": "Email" },
                    "backendDOMNodeId": 11,
                    "childIds": []
                },
                {
                    "nodeId": "4",
                    "role": { "value": "textbox" },
                    "name": { "value": "Username" },
                    "backendDOMNodeId": 12,
                    "childIds": []
                }
            ]
        })),
        "DOM.getBoxModel" => {
            let bid = call
                .params
                .get("backendNodeId")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let y = match bid {
                10 => 100.0,
                11 => 160.0,
                12 => 220.0,
                _ => 0.0,
            };
            Ok(json!({
                "model": { "content": [50.0, y, 250.0, y, 250.0, y + 36.0, 50.0, y + 36.0] }
            }))
        }
        "DOM.getNodeForLocation" => {
            let y = call.params.get("y").and_then(Value::as_i64).unwrap_or(0);
            let bid = if y < 150 {
                10
            } else if y < 210 {
                11
            } else {
                12
            };
            Ok(json!({ "backendNodeId": bid }))
        }
        "DOM.describeNode" => {
            let bid = call
                .params
                .get("backendNodeId")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let input_type = match bid {
                10 => "password",
                11 => "email",
                _ => "text",
            };
            Ok(json!({
                "node": {
                    "nodeId": bid,
                    "backendNodeId": bid,
                    "nodeName": "INPUT",
                    "localName": "input",
                    "attributes": ["type", input_type]
                }
            }))
        }
        _ => Ok(json!({})),
    })
    .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let tree = FrameSessionTree::new("tab-1", "sess-main", "frame-main");
    let mut store = SnapshotStore::new();
    capture_snapshot(&cdp, &tree, &mut store, SnapshotOpts::default())
        .await
        .unwrap();

    let pw_ref = store
        .entries()
        .into_iter()
        .find(|e| e.name == "Password")
        .unwrap()
        .ref_id
        .clone();
    let email_ref = store
        .entries()
        .into_iter()
        .find(|e| e.name == "Email")
        .unwrap()
        .ref_id
        .clone();
    let user_ref = store
        .entries()
        .into_iter()
        .find(|e| e.name == "Username")
        .unwrap()
        .ref_id
        .clone();

    let mut human = HumanEngine::new(PacePreset::Brisk, 1);
    let driver = CdpInputDriver::new(cdp.clone(), "sess-main");

    let pw = resolve_and_guard_target(&cdp, &tree, &store, &mut human, &driver, &pw_ref)
        .await
        .unwrap();
    assert!(pw.suppress_typos, "password field must suppress typos");

    let email = resolve_and_guard_target(&cdp, &tree, &store, &mut human, &driver, &email_ref)
        .await
        .unwrap();
    assert!(email.suppress_typos, "email field must suppress typos");

    let user = resolve_and_guard_target(&cdp, &tree, &store, &mut human, &driver, &user_ref)
        .await
        .unwrap();
    assert!(!user.suppress_typos, "text field should allow typos");
}

#[tokio::test]
async fn test_ignored_ax_wrapper_preserves_descendants() {
    let server = MockCdpServer::start(|call| match call.method.as_str() {
        "Page.getNavigationHistory" => Ok(nav_history_json("https://example.com/", "Ignored")),
        "Page.getFrameTree" => Ok(json!({
            "frameTree": {
                "frame": { "id": "frame-main", "url": "https://example.com/" },
                "childFrames": []
            }
        })),
        "Page.getLayoutMetrics" => Ok(layout_metrics_json()),
        "Accessibility.getFullAXTree" => Ok(json!({
            "nodes": [
                {
                    "nodeId": "1",
                    "role": { "value": "RootWebArea" },
                    "childIds": ["2"]
                },
                {
                    "nodeId": "2",
                    "ignored": true,
                    "role": { "value": "none" },
                    "name": { "value": "IGNORED_NAME_MUST_NOT_APPEAR" },
                    "childIds": ["3", "4"]
                },
                {
                    "nodeId": "3",
                    "role": { "value": "button" },
                    "name": { "value": "Hidden Wrapper Button" },
                    "backendDOMNodeId": 12,
                    "childIds": []
                },
                {
                    "nodeId": "4",
                    "role": { "value": "StaticText" },
                    "name": { "value": "visible copy" },
                    "childIds": []
                }
            ]
        })),
        "DOM.getBoxModel" => Ok(json!({
            "model": { "content": [20.0, 20.0, 120.0, 20.0, 120.0, 50.0, 20.0, 50.0] }
        })),
        _ => Ok(json!({})),
    })
    .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let tree = FrameSessionTree::new("tab-1", "sess-main", "frame-main");
    let mut store = SnapshotStore::new();
    let res = capture_snapshot(&cdp, &tree, &mut store, SnapshotOpts::default())
        .await
        .unwrap();

    assert!(!res.text.contains("IGNORED_NAME_MUST_NOT_APPEAR"));
    assert!(
        res.text.contains("button \"Hidden Wrapper Button\" [@e1]"),
        "button inside ignored wrapper must survive:\n{}",
        res.text
    );
    assert_eq!(store.entries().len(), 1);
    assert_eq!(res.readable_words, 2);
}

#[tokio::test]
async fn test_guard_scrollable_oopif_clipped_scrolls_into_view() {
    let scrolled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let scrolled_handler = Arc::clone(&scrolled);

    let server = MockCdpServer::start(move |call| match (call.session_id.as_deref(), call.method.as_str()) {
        (Some("sess-main"), "Page.getNavigationHistory") => {
            Ok(nav_history_json("https://shop.example/pay", "Checkout"))
        }
        (Some("sess-main"), "Page.getFrameTree") => Ok(json!({
            "frameTree": {
                "frame": { "id": "frame-main", "url": "https://shop.example/pay" },
                "childFrames": []
            }
        })),
        (Some("sess-main"), "Page.getLayoutMetrics") => Ok(layout_metrics_json()),
        (Some("sess-main"), "Accessibility.getFullAXTree") => Ok(json!({
            "nodes": [
                {
                    "nodeId": "m1",
                    "role": { "value": "RootWebArea" },
                    "childIds": ["m2"]
                },
                {
                    "nodeId": "m2",
                    "role": { "value": "Iframe" },
                    "backendDOMNodeId": 500,
                    "childIds": []
                }
            ]
        })),
        (Some("sess-main"), "DOM.getFrameOwner") => Ok(json!({ "backendNodeId": 500 })),
        (Some("sess-main"), "DOM.getBoxModel") => Ok(json!({
            "model": { "content": [100.0, 200.0, 400.0, 200.0, 400.0, 500.0, 100.0, 500.0] }
        })),
        (Some("sess-main"), "DOM.getNodeForLocation") => Ok(json!({ "backendNodeId": 500 })),
        (Some("sess-child"), "Accessibility.getFullAXTree") => Ok(json!({
            "nodes": [
                {
                    "nodeId": "c1",
                    "role": { "value": "RootWebArea" },
                    "childIds": ["c2"]
                },
                {
                    "nodeId": "c2",
                    "role": { "value": "button" },
                    "name": { "value": "Scroll Me" },
                    "backendDOMNodeId": 42,
                    "childIds": []
                }
            ]
        })),
        (Some("sess-child"), "DOM.scrollIntoViewIfNeeded") => {
            scrolled_handler.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(json!({}))
        }
        (Some("sess-child"), "DOM.getBoxModel") => {
            if scrolled_handler.load(std::sync::atomic::Ordering::SeqCst) {
                Ok(json!({
                    "model": { "content": [20.0, 40.0, 100.0, 40.0, 100.0, 70.0, 20.0, 70.0] }
                }))
            } else {
                // Initially clipped below the 300x300 iframe content box.
                Ok(json!({
                    "model": { "content": [20.0, 350.0, 100.0, 350.0, 100.0, 380.0, 20.0, 380.0] }
                }))
            }
        }
        (Some("sess-child"), "DOM.getNodeForLocation") => Ok(json!({ "backendNodeId": 42 })),
        (Some("sess-child"), "DOM.describeNode") => Ok(json!({
            "node": { "nodeId": 42, "backendNodeId": 42, "nodeName": "BUTTON", "localName": "button", "attributes": [] }
        })),
        _ => Ok(json!({})),
    })
    .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let tree = make_tree_with_oopif();
    let mut store = SnapshotStore::new();
    capture_snapshot(&cdp, &tree, &mut store, SnapshotOpts::default())
        .await
        .unwrap();

    let btn_ref = store.entries()[0].ref_id.clone();
    let mut human = HumanEngine::new(PacePreset::Brisk, 3);
    let driver = CdpInputDriver::new(cdp.clone(), "sess-main");

    let guarded = resolve_and_guard_target(&cdp, &tree, &store, &mut human, &driver, &btn_ref)
        .await
        .unwrap();
    assert!(scrolled.load(std::sync::atomic::Ordering::SeqCst));
    assert!((guarded.box_rect.x - 120.0).abs() < 1e-6);
    assert!((guarded.box_rect.y - 240.0).abs() < 1e-6);
    assert!((guarded.box_rect.width - 80.0).abs() < 1e-6);
    assert!((guarded.box_rect.height - 30.0).abs() < 1e-6);

    let calls = server.calls().await;
    assert!(calls.iter().any(|c| {
        c.session_id.as_deref() == Some("sess-child") && c.method == "DOM.scrollIntoViewIfNeeded"
    }));
}

#[tokio::test]
async fn test_guard_stale_ref_on_main_nav_generation_change() {
    let server = MockCdpServer::start(|call| match call.method.as_str() {
        "Page.getNavigationHistory" => Ok(nav_history_json("https://example.com/a", "A")),
        "Page.getFrameTree" => Ok(json!({
            "frameTree": {
                "frame": { "id": "frame-main", "url": "https://example.com/a" },
                "childFrames": []
            }
        })),
        "Page.getLayoutMetrics" => Ok(layout_metrics_json()),
        "Accessibility.getFullAXTree" => Ok(json!({
            "nodes": [
                { "nodeId": "1", "role": { "value": "RootWebArea" }, "childIds": ["2"] },
                { "nodeId": "2", "role": { "value": "button" }, "name": { "value": "Go" }, "backendDOMNodeId": 10, "childIds": [] }
            ]
        })),
        "DOM.getBoxModel" => Ok(json!({
            "model": { "content": [40.0, 220.0, 140.0, 220.0, 140.0, 260.0, 40.0, 260.0] }
        })),
        _ => Ok(json!({})),
    })
    .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let mut tree = FrameSessionTree::new("tab-1", "sess-main", "frame-main");
    let mut store = SnapshotStore::new();
    capture_snapshot(&cdp, &tree, &mut store, SnapshotOpts::default())
        .await
        .unwrap();
    let btn_ref = store.entries()[0].ref_id.clone();

    // Simulate cross-origin main-frame navigation in the same attached session.
    tree.apply_event(&manual_browser::cdp::CdpEvent {
        method: "Page.frameNavigated".to_string(),
        session_id: Some("sess-main".to_string()),
        params: json!({
            "frame": { "id": "frame-main-2", "url": "https://other.example/" }
        }),
    });
    assert_eq!(tree.main_nav_generation(), 1);

    let mut human = HumanEngine::new(PacePreset::Brisk, 5);
    let driver = CdpInputDriver::new(cdp.clone(), "sess-main");
    let err = resolve_and_guard_target(&cdp, &tree, &store, &mut human, &driver, &btn_ref)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::StaleRef);
}

#[tokio::test]
async fn test_guard_session_gone_in_descendant_check_returns_stale_ref() {
    let server = MockCdpServer::start(|call| match call.method.as_str() {
        "Page.getNavigationHistory" => Ok(nav_history_json("https://example.com/", "Home")),
        "Page.getFrameTree" => Ok(json!({
            "frameTree": {
                "frame": { "id": "frame-main", "url": "https://example.com/" },
                "childFrames": []
            }
        })),
        "Page.getLayoutMetrics" => Ok(layout_metrics_json()),
        "Accessibility.getFullAXTree" => Ok(json!({
            "nodes": [
                { "nodeId": "1", "role": { "value": "RootWebArea" }, "childIds": ["2"] },
                { "nodeId": "2", "role": { "value": "button" }, "name": { "value": "Submit" }, "backendDOMNodeId": 10, "childIds": [] }
            ]
        })),
        "DOM.getBoxModel" => Ok(json!({
            "model": { "content": [40.0, 220.0, 140.0, 220.0, 140.0, 260.0, 40.0, 260.0] }
        })),
        "DOM.getNodeForLocation" => Ok(json!({ "backendNodeId": 99 })),
        "DOM.describeNode" => Err((-32001, "Session with given id not found.".to_string())),
        _ => Ok(json!({})),
    })
    .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let tree = FrameSessionTree::new("tab-1", "sess-main", "frame-main");
    let mut store = SnapshotStore::new();
    capture_snapshot(&cdp, &tree, &mut store, SnapshotOpts::default())
        .await
        .unwrap();
    let btn_ref = store.entries()[0].ref_id.clone();

    let mut human = HumanEngine::new(PacePreset::Brisk, 11);
    let driver = CdpInputDriver::new(cdp.clone(), "sess-main");
    let err = resolve_and_guard_target(&cdp, &tree, &store, &mut human, &driver, &btn_ref)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::StaleRef);
}

#[tokio::test]
async fn test_literal_ref_placeholder_text_not_corrupted() {
    let server = MockCdpServer::start(|call| match call.method.as_str() {
        "Page.getNavigationHistory" => Ok(nav_history_json("https://example.com/", "Literal")),
        "Page.getFrameTree" => Ok(json!({
            "frameTree": {
                "frame": { "id": "frame-main", "url": "https://example.com/" },
                "childFrames": []
            }
        })),
        "Page.getLayoutMetrics" => Ok(layout_metrics_json()),
        "Accessibility.getFullAXTree" => Ok(json!({
            "nodes": [
                { "nodeId": "1", "role": { "value": "RootWebArea" }, "childIds": ["2", "3"] },
                { "nodeId": "2", "role": { "value": "button" }, "name": { "value": "Click {{REF:0}} now" }, "backendDOMNodeId": 10, "childIds": [] },
                { "nodeId": "3", "role": { "value": "button" }, "name": { "value": "Next" }, "backendDOMNodeId": 11, "childIds": [] }
            ]
        })),
        "DOM.getBoxModel" => Ok(json!({
            "model": { "content": [20.0, 20.0, 120.0, 20.0, 120.0, 50.0, 20.0, 50.0] }
        })),
        _ => Ok(json!({})),
    })
    .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let tree = FrameSessionTree::new("tab-1", "sess-main", "frame-main");
    let mut store = SnapshotStore::new();
    let res = capture_snapshot(&cdp, &tree, &mut store, SnapshotOpts::default())
        .await
        .unwrap();

    let lines: Vec<&str> = res.text.lines().collect();
    assert_eq!(lines[0], "- button \"Click {{REF:0}} now\" [@e1]");
    assert_eq!(lines[1], "- button \"Next\" [@e2]");
}

#[tokio::test]
async fn test_same_origin_subframe_spliced_in_dom_order() {
    let server = MockCdpServer::start(|call| match call.method.as_str() {
        "Page.getNavigationHistory" => Ok(nav_history_json("https://example.com/", "SameOrigin")),
        "Page.getFrameTree" => Ok(json!({
            "frameTree": {
                "frame": { "id": "frame-main", "url": "https://example.com/" },
                "childFrames": [{
                    "frame": { "id": "frame-same", "url": "https://example.com/inline" },
                    "childFrames": []
                }]
            }
        })),
        "Page.getLayoutMetrics" => Ok(layout_metrics_json()),
        "DOM.getFrameOwner" => {
            if call.params.get("frameId").and_then(Value::as_str) == Some("frame-same") {
                Ok(json!({ "backendNodeId": 300 }))
            } else {
                Err((-32000, "unknown frame".to_string()))
            }
        }
        "Accessibility.getFullAXTree" => {
            let fid = call.params.get("frameId").and_then(Value::as_str);
            if fid == Some("frame-same") {
                Ok(json!({
                    "nodes": [
                        { "nodeId": "s1", "role": { "value": "RootWebArea" }, "childIds": ["s2"] },
                        { "nodeId": "s2", "role": { "value": "button" }, "name": { "value": "Inner Button" }, "backendDOMNodeId": 401, "childIds": [] }
                    ]
                }))
            } else {
                Ok(json!({
                    "nodes": [
                        { "nodeId": "m1", "role": { "value": "RootWebArea" }, "frameId": "frame-main", "childIds": ["m2", "m3", "m4"] },
                        { "nodeId": "m2", "role": { "value": "heading" }, "name": { "value": "Top" }, "frameId": "frame-main", "childIds": [] },
                        // In real Chrome, the Iframe AX node carries the parent frameId, not child frameId.
                        { "nodeId": "m3", "role": { "value": "Iframe" }, "name": { "value": "InlineFrame" }, "frameId": "frame-main", "backendDOMNodeId": 300, "childIds": [] },
                        { "nodeId": "m4", "role": { "value": "button" }, "name": { "value": "Bottom" }, "frameId": "frame-main", "backendDOMNodeId": 301, "childIds": [] }
                    ]
                }))
            }
        }
        "DOM.getBoxModel" => Ok(json!({
            "model": { "content": [20.0, 20.0, 120.0, 20.0, 120.0, 50.0, 20.0, 50.0] }
        })),
        _ => Ok(json!({})),
    })
    .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let tree = FrameSessionTree::new("tab-1", "sess-main", "frame-main");
    let mut store = SnapshotStore::new();
    let res = capture_snapshot(&cdp, &tree, &mut store, SnapshotOpts::default())
        .await
        .unwrap();

    let top_pos = res.text.find("heading \"Top\"").expect("missing Top");
    let iframe_pos = res
        .text
        .find("[iframe frame=\"frame-same\"]")
        .expect("missing same-origin iframe");
    let inner_pos = res
        .text
        .find("button \"Inner Button\"")
        .expect("missing Inner Button");
    let bottom_pos = res.text.find("button \"Bottom\"").expect("missing Bottom");

    assert!(
        top_pos < iframe_pos && iframe_pos < inner_pos && inner_pos < bottom_pos,
        "expected same-origin iframe spliced inline in DOM order:\n{}",
        res.text
    );
}

#[tokio::test]
async fn test_same_origin_and_sibling_oopif_not_nested() {
    let server = MockCdpServer::start(|call| {
        match (call.session_id.as_deref(), call.method.as_str()) {
            (Some("sess-main"), "Page.getNavigationHistory") => {
                Ok(nav_history_json("https://example.com/", "Siblings"))
            }
            (Some("sess-main"), "Page.getFrameTree") => Ok(json!({
                "frameTree": {
                    "frame": { "id": "frame-main", "url": "https://example.com/" },
                    "childFrames": [{
                        "frame": { "id": "frame-same", "url": "https://example.com/same" },
                        "childFrames": []
                    }]
                }
            })),
            (Some("sess-main"), "Page.getLayoutMetrics") => Ok(layout_metrics_json()),
            (Some("sess-main"), "DOM.getFrameOwner") => {
                match call.params.get("frameId").and_then(Value::as_str) {
                    Some("frame-same") => Ok(json!({ "backendNodeId": 300 })),
                    Some("frame-child") => Ok(json!({ "backendNodeId": 500 })),
                    _ => Err((-32000, "unknown frame".to_string())),
                }
            }
            (Some("sess-main"), "Accessibility.getFullAXTree") => {
                if call.params.get("frameId").and_then(Value::as_str) == Some("frame-same") {
                    Ok(json!({
                        "nodes": [
                            { "nodeId": "s1", "role": { "value": "RootWebArea" }, "childIds": ["s2"] },
                            { "nodeId": "s2", "role": { "value": "button" }, "name": { "value": "Same Btn" }, "backendDOMNodeId": 401, "childIds": [] }
                        ]
                    }))
                } else {
                    Ok(json!({
                        "nodes": [
                            { "nodeId": "m1", "role": { "value": "RootWebArea" }, "frameId": "frame-main", "childIds": ["m2", "m3"] },
                            { "nodeId": "m2", "role": { "value": "Iframe" }, "frameId": "frame-main", "backendDOMNodeId": 300, "childIds": [] },
                            { "nodeId": "m3", "role": { "value": "Iframe" }, "frameId": "frame-main", "backendDOMNodeId": 500, "childIds": [] }
                        ]
                    }))
                }
            }
            (Some("sess-child"), "Accessibility.getFullAXTree") => Ok(json!({
                "nodes": [
                    { "nodeId": "c1", "role": { "value": "RootWebArea" }, "childIds": ["c2"] },
                    { "nodeId": "c2", "role": { "value": "button" }, "name": { "value": "OOPIF Btn" }, "backendDOMNodeId": 42, "childIds": [] }
                ]
            })),
            (_, "DOM.getBoxModel") => Ok(json!({
                "model": { "content": [20.0, 20.0, 220.0, 20.0, 220.0, 120.0, 20.0, 120.0] }
            })),
            _ => Ok(json!({})),
        }
    })
    .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let tree = make_tree_with_oopif();
    let mut store = SnapshotStore::new();
    let res = capture_snapshot(&cdp, &tree, &mut store, SnapshotOpts::default())
        .await
        .unwrap();

    let same_line = res
        .text
        .lines()
        .find(|l| l.contains("[iframe frame=\"frame-same\"]"))
        .expect("missing same-origin iframe line");
    let oopif_line = res
        .text
        .lines()
        .find(|l| l.contains("[iframe url=\"https://checkout.example/embed\"]"))
        .expect("missing OOPIF iframe line");

    assert!(
        same_line.starts_with("- [iframe"),
        "expected same-origin iframe at top level:\n{}",
        res.text
    );
    assert!(
        oopif_line.starts_with("- [iframe"),
        "expected sibling OOPIF at top level (not nested inside same-origin iframe):\n{}",
        res.text
    );
}

#[tokio::test]
async fn test_guard_hit_test_adds_per_session_scroll_offsets() {
    let server = MockCdpServer::start(|call| {
        match (call.session_id.as_deref(), call.method.as_str()) {
            (Some("sess-main"), "Page.getNavigationHistory") => {
                Ok(nav_history_json("https://shop.example/scroll", "Scrolled"))
            }
            (Some("sess-main"), "Page.getFrameTree") => Ok(json!({
                "frameTree": {
                    "frame": { "id": "frame-main", "url": "https://shop.example/scroll" },
                    "childFrames": []
                }
            })),
            (Some("sess-main"), "Page.getLayoutMetrics") => Ok(json!({
                "cssVisualViewport": {
                    "clientWidth": 1200.0,
                    "clientHeight": 800.0,
                    "pageX": 0.0,
                    "pageY": 688.0,
                    "scale": 1.0
                },
                "devicePixelRatio": 1.0
            })),
            (Some("sess-child"), "Page.getLayoutMetrics") => Ok(json!({
                "cssVisualViewport": {
                    "clientWidth": 1200.0,
                    "clientHeight": 800.0,
                    "pageX": 0.0,
                    "pageY": 177.0,
                    "scale": 1.0
                },
                "devicePixelRatio": 1.0
            })),
            (Some("sess-main"), "Accessibility.getFullAXTree") => Ok(json!({
                "nodes": [
                    { "nodeId": "m1", "role": { "value": "RootWebArea" }, "childIds": ["m2"] },
                    { "nodeId": "m2", "role": { "value": "Iframe" }, "backendDOMNodeId": 500, "childIds": [] }
                ]
            })),
            (Some("sess-child"), "Accessibility.getFullAXTree") => Ok(json!({
                "nodes": [
                    { "nodeId": "c1", "role": { "value": "RootWebArea" }, "childIds": ["c2"] },
                    { "nodeId": "c2", "role": { "value": "button" }, "name": { "value": "Deep Btn" }, "backendDOMNodeId": 42, "childIds": [] }
                ]
            })),
            (Some("sess-main"), "DOM.getFrameOwner") => Ok(json!({ "backendNodeId": 500 })),
            (Some("sess-main"), "DOM.getBoxModel") => Ok(json!({
                "model": { "content": [100.0, 200.0, 500.0, 200.0, 500.0, 500.0, 100.0, 500.0] }
            })),
            (Some("sess-child"), "DOM.getBoxModel") => Ok(json!({
                "model": { "content": [20.0, 80.0, 120.0, 80.0, 120.0, 120.0, 20.0, 120.0] }
            })),
            (Some("sess-main"), "DOM.getNodeForLocation") => {
                let y = call.params.get("y").and_then(Value::as_i64).unwrap_or(0);
                // Viewport y in [280, 320] + main pageY 688 => doc y in [968, 1008].
                if (968..=1008).contains(&y) {
                    Ok(json!({ "backendNodeId": 500 }))
                } else {
                    Err((-32000, "No node found at given location".to_string()))
                }
            }
            (Some("sess-child"), "DOM.getNodeForLocation") => {
                let y = call.params.get("y").and_then(Value::as_i64).unwrap_or(0);
                // Local viewport y in [80, 120] + child pageY 177 => child doc y in [257, 297].
                if (257..=297).contains(&y) {
                    Ok(json!({ "backendNodeId": 42 }))
                } else {
                    Err((-32000, "No node found at given location".to_string()))
                }
            }
            (Some("sess-child"), "DOM.describeNode") => Ok(json!({
                "node": { "nodeId": 42, "backendNodeId": 42, "nodeName": "BUTTON", "localName": "button", "attributes": [] }
            })),
            _ => Ok(json!({})),
        }
    })
    .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let tree = make_tree_with_oopif();
    let mut store = SnapshotStore::new();
    capture_snapshot(&cdp, &tree, &mut store, SnapshotOpts::default())
        .await
        .unwrap();
    let btn_ref = store.entries()[0].ref_id.clone();

    let mut human = HumanEngine::new(PacePreset::Brisk, 7);
    let driver = CdpInputDriver::new(cdp.clone(), "sess-main");
    let guarded = resolve_and_guard_target(&cdp, &tree, &store, &mut human, &driver, &btn_ref)
        .await
        .unwrap();

    // Returned target_point must remain viewport-relative (for Input.dispatchMouseEvent).
    assert!(
        (120.0..=220.0).contains(&guarded.target_point.0),
        "unexpected x={}",
        guarded.target_point.0
    );
    assert!(
        (280.0..=320.0).contains(&guarded.target_point.1),
        "unexpected y={}",
        guarded.target_point.1
    );
}

#[tokio::test]
async fn test_collect_page_signals_cross_frame_and_detached_oopif() {
    let server = MockCdpServer::start(|call| {
        assert!(
            !call.method.starts_with("Runtime."),
            "clean CDP invariant violated: {}",
            call.method
        );
        match (call.session_id.as_deref(), call.method.as_str()) {
            (Some("sess-main"), "Page.getFrameTree") => Ok(json!({
                "frameTree": {
                    "frame": { "id": "frame-main", "url": "https://app.example/home" },
                    "childFrames": [
                        {
                            "frame": { "id": "frame-same-origin", "url": "https://app.example/embed" },
                            "childFrames": []
                        },
                        {
                            "frame": { "id": "frame-child", "url": "https://pay.example/frame" },
                            "childFrames": []
                        }
                    ]
                }
            })),
            (Some("sess-main"), "Accessibility.getFullAXTree") => {
                let fid = call.params.get("frameId").and_then(Value::as_str);
                match fid {
                    None => Ok(json!({
                        "nodes": [
                            { "nodeId": "m1", "role": { "value": "heading" }, "name": { "value": "Main Dashboard" } },
                            { "nodeId": "m2", "ignored": true, "role": { "value": "StaticText" }, "name": { "value": "Ignored" } }
                        ]
                    })),
                    Some("frame-same-origin") => Ok(json!({
                        "nodes": [
                            { "nodeId": "s1", "role": { "value": "StaticText" }, "name": { "value": "Same Origin Notice" } }
                        ]
                    })),
                    _ => Ok(json!({ "nodes": [] })),
                }
            }
            (Some("sess-child"), "Accessibility.getFullAXTree") => Ok(json!({
                "nodes": [
                    { "nodeId": "c1", "role": { "value": "alertdialog" }, "name": { "value": "Verify you are human" } },
                    { "nodeId": "c2", "role": { "value": "checkbox" }, "name": { "value": "I am not a robot" } }
                ]
            })),
            (Some("sess-detached"), "Accessibility.getFullAXTree") => {
                Err((-32001, "Session with given id not found.".to_string()))
            }
            _ => Ok(json!({})),
        }
    })
    .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let mut tree = make_tree_with_oopif();
    tree.apply_event(&manual_browser::cdp::CdpEvent {
        method: "Target.attachedToTarget".to_string(),
        session_id: Some("sess-main".to_string()),
        params: json!({
            "sessionId": "sess-detached",
            "targetInfo": {
                "targetId": "frame-detached",
                "type": "iframe",
                "url": "https://detached.example/widget"
            }
        }),
    });

    let signals = collect_page_signals(&cdp, &tree).await.unwrap();
    assert!(
        signals
            .urls
            .contains(&"https://app.example/home".to_string())
    );
    assert!(
        signals
            .urls
            .contains(&"https://app.example/embed".to_string())
    );
    assert!(
        signals
            .urls
            .contains(&"https://checkout.example/embed".to_string())
    );
    assert!(
        signals
            .urls
            .contains(&"https://pay.example/frame".to_string())
    );
    assert!(
        signals
            .urls
            .contains(&"https://detached.example/widget".to_string())
    );
    assert_eq!(
        signals.ax_texts,
        vec![
            "Main Dashboard",
            "Same Origin Notice",
            "Verify you are human",
            "I am not a robot",
        ]
    );
}

#[tokio::test]
async fn test_collect_page_signals_main_session_gone_propagates() {
    let server =
        MockCdpServer::start(
            |call| match (call.session_id.as_deref(), call.method.as_str()) {
                (Some("sess-main"), "Page.getFrameTree") => {
                    Err((-32001, "Session with given id not found.".to_string()))
                }
                (Some("sess-main"), "Accessibility.getFullAXTree") => Ok(json!({ "nodes": [] })),
                _ => Ok(json!({})),
            },
        )
        .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let tree = FrameSessionTree::new("tab-1", "sess-main", "frame-main");
    let err = collect_page_signals(&cdp, &tree).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::CdpError);
}

#[tokio::test]
async fn test_collect_focused_ax_node_cross_frame_and_main_session_gone() {
    let server = MockCdpServer::start(|call| {
        assert!(
            !call.method.starts_with("Runtime."),
            "clean CDP invariant violated: {}",
            call.method
        );
        match (call.session_id.as_deref(), call.method.as_str()) {
            (Some("sess-main"), "Page.getFrameTree") => Ok(json!({
                "frameTree": {
                    "frame": { "id": "frame-main", "url": "https://app.example/home" },
                    "childFrames": []
                }
            })),
            (Some("sess-main"), "Accessibility.getFullAXTree") => Ok(json!({
                "nodes": [
                    {
                        "nodeId": "m1",
                        "role": { "value": "button" },
                        "name": { "value": "Unfocused" },
                        "properties": [{ "name": "focused", "value": { "value": false } }]
                    }
                ]
            })),
            (Some("sess-detached"), "Accessibility.getFullAXTree") => {
                Err((-32001, "Session with given id not found.".to_string()))
            }
            (Some("sess-child"), "Accessibility.getFullAXTree") => Ok(json!({
                "nodes": [
                    {
                        "nodeId": "c1",
                        "role": { "value": "textbox" },
                        "name": { "value": "Prompt" },
                        "properties": [{ "name": "focused", "value": { "value": true } }]
                    }
                ]
            })),
            _ => Ok(json!({})),
        }
    })
    .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let mut tree = make_tree_with_oopif();
    tree.apply_event(&manual_browser::cdp::CdpEvent {
        method: "Target.attachedToTarget".to_string(),
        session_id: Some("sess-main".to_string()),
        params: json!({
            "sessionId": "sess-detached",
            "targetInfo": {
                "targetId": "frame-detached",
                "type": "iframe",
                "url": "https://detached.example/widget"
            }
        }),
    });

    let focused = collect_focused_ax_node(&cdp, &tree).await.unwrap();
    assert_eq!(focused, Some(("textbox".to_string(), "Prompt".to_string())));

    // Now verify main-session-gone error propagates.
    let gone_server =
        MockCdpServer::start(|_call| Err((-32001, "Session with given id not found.".to_string())))
            .await;
    let gone_cdp = CdpClient::connect(&gone_server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let gone_tree = FrameSessionTree::new("tab-1", "sess-main", "frame-main");
    let err = collect_focused_ax_node(&gone_cdp, &gone_tree)
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::CdpError);
}

#[tokio::test]
async fn test_capture_snapshot_populates_observed_signals() {
    let server = MockCdpServer::start(|call| {
        assert!(
            !call.method.starts_with("Runtime."),
            "clean CDP invariant violated: {}",
            call.method
        );
        match (call.session_id.as_deref(), call.method.as_str()) {
            (Some("sess-main"), "Page.getNavigationHistory") => {
                Ok(nav_history_json("https://shop.example/pay", "Checkout"))
            }
            (Some("sess-main"), "Page.getFrameTree") => Ok(json!({
                "frameTree": {
                    "frame": { "id": "frame-main", "url": "https://shop.example/pay" },
                    "childFrames": [{
                        "frame": { "id": "frame-sub", "url": "https://shop.example/terms" },
                        "childFrames": []
                    }]
                }
            })),
            (Some("sess-main"), "Page.getLayoutMetrics") => Ok(layout_metrics_json()),
            (Some("sess-main"), "Accessibility.getFullAXTree") => {
                match call.params.get("frameId").and_then(Value::as_str) {
                    None => Ok(json!({
                        "nodes": [
                            { "nodeId": "m1", "role": { "value": "RootWebArea" }, "name": { "value": "Checkout" }, "childIds": ["m2"] },
                            { "nodeId": "m2", "role": { "value": "heading" }, "name": { "value": "Order Summary" } }
                        ]
                    })),
                    Some("frame-sub") => Ok(json!({
                        "nodes": [
                            { "nodeId": "s1", "role": { "value": "StaticText" }, "name": { "value": "Terms apply" } }
                        ]
                    })),
                    _ => Ok(json!({ "nodes": [] })),
                }
            }
            (Some("sess-main"), "DOM.getFrameOwner") => Ok(json!({ "backendNodeId": 500 })),
            (Some("sess-main"), "DOM.getBoxModel") => Ok(json!({
                "model": { "content": [0.0, 0.0, 400.0, 0.0, 400.0, 300.0, 0.0, 300.0] }
            })),
            (Some("sess-child"), "Accessibility.getFullAXTree") => Ok(json!({
                "nodes": [
                    { "nodeId": "c1", "role": { "value": "dialog" }, "name": { "value": "Sign in to pay" } }
                ]
            })),
            _ => Ok(json!({})),
        }
    })
    .await;

    let cdp = CdpClient::connect(&server.ws_url, Duration::from_secs(5), None)
        .await
        .unwrap();
    let tree = make_tree_with_oopif();
    let mut store = SnapshotStore::new();
    let res = capture_snapshot(&cdp, &tree, &mut store, SnapshotOpts::default())
        .await
        .unwrap();

    assert!(
        res.observed_urls
            .contains(&"https://shop.example/pay".to_string())
    );
    assert!(
        res.observed_urls
            .contains(&"https://shop.example/terms".to_string())
    );
    assert!(
        res.observed_urls
            .contains(&"https://checkout.example/embed".to_string())
    );
    assert_eq!(
        res.observed_ax_texts,
        vec!["Order Summary", "Terms apply", "Sign in to pay"]
    );
}
