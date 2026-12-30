use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use png::ColorType;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;

use manual_browser::config::{ConnectionMode, PacePreset, SessionId};
use manual_browser::daemon::ipc::{meta_path, ready_path};
use manual_browser::daemon::{
    DaemonCommand, DaemonStartOpts, GetKind, IpcRequest, run_daemon, send_once,
    send_or_spawn_with_spawner,
};
use manual_browser::error::ErrorCode;

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct EnvGuard {
    prev_home: Option<std::ffi::OsString>,
    prev_instant: Option<std::ffi::OsString>,
    home_dir: PathBuf,
}

impl EnvGuard {
    fn new(prefix: &str, instant: bool) -> Self {
        let short_id = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let home_dir = PathBuf::from(format!("/tmp/mb-{prefix}-{short_id}"));
        std::fs::create_dir_all(&home_dir).unwrap();

        let prev_home = std::env::var_os("MANUAL_BROWSER_HOME");
        let prev_instant = std::env::var_os("MANUAL_BROWSER_DEBUG_INSTANT");
        unsafe {
            std::env::set_var("MANUAL_BROWSER_HOME", &home_dir);
            if instant {
                std::env::set_var("MANUAL_BROWSER_DEBUG_INSTANT", "1");
            } else {
                std::env::remove_var("MANUAL_BROWSER_DEBUG_INSTANT");
            }
        }
        Self {
            prev_home,
            prev_instant,
            home_dir,
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        unsafe {
            match &self.prev_home {
                Some(v) => std::env::set_var("MANUAL_BROWSER_HOME", v),
                None => std::env::remove_var("MANUAL_BROWSER_HOME"),
            }
            match &self.prev_instant {
                Some(v) => std::env::set_var("MANUAL_BROWSER_DEBUG_INSTANT", v),
                None => std::env::remove_var("MANUAL_BROWSER_DEBUG_INSTANT"),
            }
        }
        let _ = std::fs::remove_dir_all(&self.home_dir);
    }
}

#[derive(Debug, Clone)]
struct MockTarget {
    target_id: String,
    url: String,
    title: String,
    window_id: i64,
}

struct MockState {
    methods: Vec<(Option<String>, String, Value)>,
    targets: Vec<MockTarget>,
    next_owned_num: usize,
    next_window_id: i64,
    last_active_window_id: i64,
    stall_screenshot_until_wake: bool,
    nav_url: String,
    nav_title: String,
    input_value: String,
    clicked: bool,
    oopif_attached: bool,
    include_extra_button: bool,
    last_mouse_down: Option<(f64, f64)>,
    dead_sessions: HashSet<String>,
    attach_delay: Duration,
}

impl MockState {
    fn new() -> Self {
        Self {
            methods: Vec::new(),
            targets: vec![
                MockTarget {
                    target_id: "personal-1".to_string(),
                    url: "https://mail.example.com".to_string(),
                    title: "Personal Mail".to_string(),
                    window_id: 1,
                },
                MockTarget {
                    target_id: "personal-2".to_string(),
                    url: "https://bank.example.com".to_string(),
                    title: "Personal Bank".to_string(),
                    window_id: 1,
                },
            ],
            next_owned_num: 1,
            next_window_id: 2,
            last_active_window_id: 1,
            stall_screenshot_until_wake: false,
            nav_url: "about:blank".to_string(),
            nav_title: "Blank".to_string(),
            input_value: "initial".to_string(),
            clicked: false,
            oopif_attached: false,
            include_extra_button: false,
            last_mouse_down: None,
            dead_sessions: HashSet::new(),
            attach_delay: Duration::ZERO,
        }
    }
}

struct MockCdpServer {
    ws_url: String,
    state: Arc<Mutex<MockState>>,
    event_tx: broadcast::Sender<Value>,
}

impl MockCdpServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ws_url = format!("ws://127.0.0.1:{port}/devtools/browser/mock");
        let state = Arc::new(Mutex::new(MockState::new()));
        let (event_tx, _) = broadcast::channel::<Value>(64);

        let srv_state = Arc::clone(&state);
        let srv_tx = event_tx.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let ws_stream = match tokio_tungstenite::accept_async(stream).await {
                    Ok(ws) => ws,
                    Err(_) => continue,
                };
                let conn_state = Arc::clone(&srv_state);
                let mut conn_rx = srv_tx.subscribe();
                let conn_tx = srv_tx.clone();
                tokio::spawn(async move {
                    let (mut sink, mut source) = ws_stream.split();
                    loop {
                        tokio::select! {
                            ev = conn_rx.recv() => {
                                if let Ok(payload) = ev {
                                    if sink.send(Message::Text(payload.to_string().into())).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            msg = source.next() => {
                                let Some(Ok(Message::Text(text))) = msg else {
                                    break;
                                };
                                let Ok(req) = serde_json::from_str::<Value>(&text) else {
                                    continue;
                                };
                                let id = req.get("id").and_then(Value::as_u64).unwrap_or(0);
                                let session_id = req.get("sessionId").and_then(Value::as_str).map(ToString::to_string);
                                let method = req.get("method").and_then(Value::as_str).unwrap_or("").to_string();
                                let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

                                let stall_shot = {
                                    let mut st = conn_state.lock().unwrap();
                                    if method == "Page.captureScreenshot" && st.stall_screenshot_until_wake {
                                        st.methods.push((session_id.clone(), method.clone(), params.clone()));
                                        true
                                    } else {
                                        false
                                    }
                                };
                                if stall_shot {
                                    // Drop reply to simulate a stalled compositor on a hidden/occluded tab.
                                    continue;
                                }

                                let (resp_payload, extra_events) = handle_cdp_call(&conn_state, session_id.clone(), &method, &params);
                                if method == "Target.attachToTarget" {
                                    let delay = conn_state.lock().unwrap().attach_delay;
                                    if !delay.is_zero() {
                                        tokio::time::sleep(delay).await;
                                    }
                                }
                                let resp = match resp_payload {
                                    Ok(result) => json!({ "id": id, "result": result }),
                                    Err(err) => json!({ "id": id, "error": err }),
                                };
                                if sink.send(Message::Text(resp.to_string().into())).await.is_err() {
                                    break;
                                }
                                for ev in extra_events {
                                    let _ = conn_tx.send(ev);
                                }
                            }
                        }
                    }
                });
            }
        });

        Self {
            ws_url,
            state,
            event_tx,
        }
    }

    fn emit_event(&self, event: Value) {
        let _ = self.event_tx.send(event);
    }

    fn recorded_methods(&self) -> Vec<(Option<String>, String, Value)> {
        self.state.lock().unwrap().methods.clone()
    }
}

fn solid_white_png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, width, height);
        enc.set_color(ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        let rgba = vec![255u8; (width as usize) * (height as usize) * 4];
        writer.write_image_data(&rgba).unwrap();
    }
    out
}

fn decode_png_rgba(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let decoder = png::Decoder::new(Cursor::new(bytes));
    let mut reader = decoder.read_info().unwrap();
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).unwrap();
    (info.width, info.height, buf[..info.buffer_size()].to_vec())
}

fn handle_cdp_call(
    state: &Arc<Mutex<MockState>>,
    session_id: Option<String>,
    method: &str,
    params: &Value,
) -> (Result<Value, Value>, Vec<Value>) {
    let mut st = state.lock().unwrap();
    st.methods
        .push((session_id.clone(), method.to_string(), params.clone()));
    let mut events = Vec::new();

    if let Some(ref sid) = session_id {
        if st.dead_sessions.contains(sid) {
            return (
                Err(json!({
                    "code": -32001,
                    "message": format!("Session with given id not found: {sid}"),
                })),
                events,
            );
        }
    }

    let result = match method {
        "Target.getTargets" => {
            let infos: Vec<Value> = st
                .targets
                .iter()
                .map(|t| {
                    json!({
                        "targetId": t.target_id,
                        "type": "page",
                        "title": t.title,
                        "url": t.url,
                        "attached": false,
                    })
                })
                .collect();
            json!({ "targetInfos": infos })
        }
        "Target.createTarget" => {
            let tid = format!("owned-{}", st.next_owned_num);
            st.next_owned_num += 1;
            let url = params
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("about:blank")
                .to_string();
            let new_window = params
                .get("newWindow")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let background = params
                .get("background")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let window_id = if new_window {
                let wid = st.next_window_id;
                st.next_window_id += 1;
                st.last_active_window_id = wid;
                wid
            } else {
                let wid = st.last_active_window_id;
                if !background {
                    st.last_active_window_id = wid;
                }
                wid
            };
            st.targets.push(MockTarget {
                target_id: tid.clone(),
                url,
                title: "New Tab".to_string(),
                window_id,
            });
            json!({ "targetId": tid })
        }
        "Target.activateTarget" => {
            let tid = params.get("targetId").and_then(Value::as_str).unwrap_or("");
            if let Some(target) = st.targets.iter().find(|t| t.target_id == tid) {
                st.last_active_window_id = target.window_id;
            }
            json!({})
        }
        "Page.bringToFront" => {
            st.stall_screenshot_until_wake = false;
            json!({})
        }
        "Browser.getWindowForTarget" => {
            let tid = params.get("targetId").and_then(Value::as_str).unwrap_or("");
            if let Some(target) = st.targets.iter().find(|t| t.target_id == tid) {
                json!({
                    "windowId": target.window_id,
                    "bounds": { "windowState": "normal" },
                })
            } else {
                return (
                    Err(json!({
                        "code": -32000,
                        "message": "Browser window not found",
                    })),
                    events,
                );
            }
        }
        "Target.closeTarget" => {
            let tid = params.get("targetId").and_then(Value::as_str).unwrap_or("");
            let before = st.targets.len();
            st.targets.retain(|t| t.target_id != tid);
            json!({ "success": st.targets.len() < before })
        }
        "Target.attachToTarget" => {
            let tid = params.get("targetId").and_then(Value::as_str).unwrap_or("");
            json!({ "sessionId": format!("sess-{tid}") })
        }
        "Target.detachFromTarget"
        | "Target.setDiscoverTargets"
        | "Target.setAutoAttach"
        | "Page.enable"
        | "DOM.enable"
        | "Accessibility.enable"
        | "Emulation.setAutomationOverride"
        | "Input.insertText" => json!({}),
        "Browser.close" => json!({}),
        "Page.getFrameTree" => json!({
            "frameTree": {
                "frame": {
                    "id": "frame-main",
                    "url": st.nav_url,
                },
                "childFrames": []
            }
        }),
        "Page.getLayoutMetrics" => {
            // Deliberately omit devicePixelRatio to verify Retina/HiDPI inference from PNG width.
            json!({
                "cssVisualViewport": {
                    "clientWidth": 400.0,
                    "clientHeight": 300.0,
                }
            })
        }
        "Page.getNavigationHistory" => json!({
            "currentIndex": 0,
            "entries": [{
                "id": 1,
                "url": st.nav_url,
                "title": st.nav_title,
            }]
        }),
        "Page.navigate" => {
            let url = params
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("about:blank")
                .to_string();
            st.nav_url = url.clone();
            st.nav_title = "Mock App".to_string();
            st.clicked = false;
            st.oopif_attached = true;
            if let Some(sid) = session_id.clone() {
                events.push(json!({
                    "method": "Page.frameNavigated",
                    "sessionId": sid,
                    "params": {
                        "frame": { "id": "frame-main", "url": url }
                    }
                }));
                events.push(json!({
                    "method": "Target.attachedToTarget",
                    "sessionId": sid,
                    "params": {
                        "sessionId": "sess-oopif-1",
                        "targetInfo": {
                            "targetId": "frame-oopif-1",
                            "type": "iframe",
                            "url": "https://widget.example.org/embed"
                        }
                    }
                }));
                events.push(json!({
                    "method": "Page.loadEventFired",
                    "sessionId": sid,
                    "params": { "timestamp": 1.0 }
                }));
            }
            json!({ "frameId": "frame-main", "loaderId": "loader-1" })
        }
        "Page.captureScreenshot" => {
            // 2x Retina screenshot for 400x300 CSS viewport -> effective_dpr = 2.0.
            let png_bytes = solid_white_png(800, 600);
            let encoded = base64::engine::general_purpose::STANDARD.encode(png_bytes);
            json!({ "data": encoded })
        }
        "Accessibility.getFullAXTree" => {
            if session_id.as_deref() == Some("sess-oopif-1") {
                json!({
                    "nodes": [
                        {
                            "nodeId": "o1",
                            "ignored": false,
                            "role": { "value": "RootWebArea" },
                            "childIds": ["o2"]
                        },
                        {
                            "nodeId": "o2",
                            "ignored": false,
                            "role": { "value": "button" },
                            "name": { "value": "Widget Action" },
                            "backendDOMNodeId": 201,
                            "frameId": "frame-oopif-1",
                            "childIds": []
                        }
                    ]
                })
            } else {
                let mut root_children = vec!["h1", "t1", "in1", "btn1"];
                if st.include_extra_button {
                    root_children.push("btn2");
                }
                if st.oopif_attached {
                    root_children.push("if1");
                }
                let mut nodes = vec![
                    json!({
                        "nodeId": "r1",
                        "ignored": false,
                        "role": { "value": "RootWebArea" },
                        "childIds": root_children
                    }),
                    json!({
                        "nodeId": "h1",
                        "ignored": false,
                        "role": { "value": "heading" },
                        "name": { "value": "Welcome" },
                        "childIds": []
                    }),
                    json!({
                        "nodeId": "t1",
                        "ignored": false,
                        "role": { "value": "StaticText" },
                        "name": { "value": if st.clicked { "Submitted OK" } else { "Please sign in" } },
                        "childIds": []
                    }),
                    json!({
                        "nodeId": "in1",
                        "ignored": false,
                        "role": { "value": "textbox" },
                        "name": { "value": "Email" },
                        "value": { "value": st.input_value },
                        "backendDOMNodeId": 101,
                        "frameId": "frame-main",
                        "childIds": []
                    }),
                    json!({
                        "nodeId": "btn1",
                        "ignored": false,
                        "role": { "value": "button" },
                        "name": { "value": "Submit" },
                        "backendDOMNodeId": 102,
                        "frameId": "frame-main",
                        "childIds": []
                    }),
                ];
                if st.include_extra_button {
                    nodes.push(json!({
                        "nodeId": "btn2",
                        "ignored": false,
                        "role": { "value": "button" },
                        "name": { "value": "Added Later" },
                        "backendDOMNodeId": 103,
                        "frameId": "frame-main",
                        "childIds": []
                    }));
                }
                if st.oopif_attached {
                    nodes.push(json!({
                        "nodeId": "if1",
                        "ignored": false,
                        "role": { "value": "iframe" },
                        "name": { "value": "Widget" },
                        "backendDOMNodeId": 150,
                        "frameId": "frame-main",
                        "childIds": []
                    }));
                }
                json!({ "nodes": nodes })
            }
        }
        "DOM.getFrameOwner" => json!({ "backendNodeId": 150 }),
        "DOM.getBoxModel" => {
            let bid = params
                .get("backendNodeId")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let (x, y, w, h) = match bid {
                101 => (20.0, 80.0, 120.0, 30.0),
                102 => (160.0, 80.0, 80.0, 30.0),
                103 => (260.0, 80.0, 80.0, 30.0),
                150 => (20.0, 150.0, 200.0, 100.0),
                201 => (10.0, 20.0, 90.0, 28.0),
                _ => (10.0, 10.0, 50.0, 20.0),
            };
            let quad = [x, y, x + w, y, x + w, y + h, x, y + h];
            json!({
                "model": {
                    "content": quad,
                    "border": quad,
                    "width": w,
                    "height": h
                }
            })
        }
        "DOM.getNodeForLocation" => {
            let x = params.get("x").and_then(Value::as_i64).unwrap_or(0);
            let y = params.get("y").and_then(Value::as_i64).unwrap_or(0);
            let bid = if session_id.as_deref() == Some("sess-oopif-1") {
                201
            } else if (20..=140).contains(&x) && (80..=110).contains(&y) {
                101
            } else if (160..=240).contains(&x) && (80..=110).contains(&y) {
                102
            } else if (20..=220).contains(&x) && (150..=250).contains(&y) {
                150
            } else {
                999
            };
            json!({ "backendNodeId": bid })
        }
        "DOM.describeNode" => {
            let bid = params
                .get("backendNodeId")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let (node_id, local_name, attrs) = match bid {
                101 => (
                    1001,
                    "input",
                    vec![
                        "type",
                        "email",
                        "data-testid",
                        "email-field",
                        "value",
                        st.input_value.as_str(),
                    ],
                ),
                102 => (
                    1002,
                    "button",
                    vec!["id", "submit-btn", "data-role", "primary"],
                ),
                201 => (
                    2001,
                    "button",
                    vec!["id", "oopif-btn", "data-frame", "widget"],
                ),
                _ => (9000, "div", vec!["id", "other"]),
            };
            json!({
                "node": {
                    "nodeId": node_id,
                    "backendNodeId": bid,
                    "localName": local_name,
                    "nodeName": local_name.to_ascii_uppercase(),
                    "attributes": attrs,
                }
            })
        }
        "DOM.getAttributes" => {
            let node_id = params.get("nodeId").and_then(Value::as_i64).unwrap_or(0);
            let attrs = match node_id {
                1001 => vec![
                    "type".to_string(),
                    "email".to_string(),
                    "data-testid".to_string(),
                    "email-field".to_string(),
                    "value".to_string(),
                    st.input_value.clone(),
                ],
                1002 => vec![
                    "id".to_string(),
                    "submit-btn".to_string(),
                    "data-role".to_string(),
                    "primary".to_string(),
                ],
                2001 => vec![
                    "id".to_string(),
                    "oopif-btn".to_string(),
                    "data-frame".to_string(),
                    "widget".to_string(),
                ],
                _ => vec![],
            };
            json!({ "attributes": attrs })
        }
        "Input.dispatchMouseEvent" => {
            let ev_type = params.get("type").and_then(Value::as_str).unwrap_or("");
            let x = params.get("x").and_then(Value::as_f64).unwrap_or(0.0);
            let y = params.get("y").and_then(Value::as_f64).unwrap_or(0.0);
            if ev_type == "mousePressed" {
                st.last_mouse_down = Some((x, y));
                if (20.0..=140.0).contains(&x) && (80.0..=110.0).contains(&y) {
                    // Focus input box (keep existing value until cleared).
                } else if (160.0..=240.0).contains(&x) && (80.0..=110.0).contains(&y) {
                    st.clicked = true;
                    st.include_extra_button = true;
                }
            }
            json!({})
        }
        "Input.dispatchKeyEvent" => {
            let ev_type = params.get("type").and_then(Value::as_str).unwrap_or("");
            let key = params.get("key").and_then(Value::as_str).unwrap_or("");
            let mods = params.get("modifiers").and_then(Value::as_i64).unwrap_or(0);
            let focused_input = st
                .last_mouse_down
                .is_some_and(|(x, y)| (20.0..=140.0).contains(&x) && (80.0..=110.0).contains(&y));
            if focused_input {
                if ev_type == "rawKeyDown" && key == "Backspace" {
                    st.input_value.pop();
                } else if ev_type == "rawKeyDown"
                    && key.eq_ignore_ascii_case("a")
                    && (mods & (2 | 4)) != 0
                {
                    st.input_value.clear();
                } else if ev_type == "char" {
                    if let Some(text) = params.get("text").and_then(Value::as_str) {
                        st.input_value.push_str(text);
                    }
                }
            }
            json!({})
        }
        _ => json!({}),
    };

    (Ok(result), events)
}

fn default_start_opts(session: SessionId, ws_url: &str, pace: PacePreset) -> DaemonStartOpts {
    DaemonStartOpts {
        session,
        connection_mode: ConnectionMode::Cdp(ws_url.to_string()),
        explicit_pace: Some(pace),
        seed: None,
        chrome_path: None,
        connect_timeout_ms: 5000,
        idle_timeout_secs: 60,
        preset: None,
        project_presets_dir: None,
        exploring: false,
    }
}

async fn wait_for_daemon_ready(home: &Path, session: &SessionId, req: IpcRequest) {
    for _ in 0..100 {
        if send_once(home, session, &req, Duration::from_secs(2))
            .await
            .is_ok()
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("daemon did not become ready in time");
}

#[tokio::test]
async fn test_daemon_full_command_roundtrip_zero_runtime() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("rt", true);
    let mock = MockCdpServer::start().await;
    let session = SessionId::parse("roundtrip").unwrap();
    let opts = default_start_opts(session.clone(), &mock.ws_url, PacePreset::Natural);

    let daemon_handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(
        &env.home_dir,
        &session,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    let send = |cmd: DaemonCommand| {
        let home = env.home_dir.clone();
        let session = session.clone();
        async move {
            send_once(
                &home,
                &session,
                &IpcRequest::new(cmd),
                Duration::from_secs(5),
            )
            .await
            .unwrap()
        }
    };

    let open_resp = send(DaemonCommand::Open {
        url: "https://example.com/login".to_string(),
    })
    .await;
    assert!(open_resp.ok, "open failed: {:?}", open_resp.error);

    let snap_resp = send(DaemonCommand::Snapshot {
        interactive_only: true,
        delta: false,
        max_depth: None,
    })
    .await;
    assert!(snap_resp.ok, "snapshot failed: {:?}", snap_resp.error);
    let snap_text = snap_resp.data.as_ref().unwrap()["text"].as_str().unwrap();
    assert!(
        snap_text.contains("Email"),
        "expected Email textbox: {snap_text}"
    );
    assert!(
        snap_text.contains("Submit"),
        "expected Submit button: {snap_text}"
    );
    assert!(
        snap_text.contains("Widget Action"),
        "expected OOPIF Widget Action button: {snap_text}"
    );

    let mut refs_by_name = HashMap::new();
    for line in snap_text.lines() {
        if let Some(start) = line.rfind("[@e") {
            let ref_id = line[start + 1..line.len() - 1].to_string();
            for label in ["Email", "Submit", "Widget Action"] {
                if line.contains(label) {
                    refs_by_name.insert(label.to_string(), ref_id.clone());
                }
            }
        }
    }
    let email_ref = refs_by_name["Email"].clone();
    let submit_ref = refs_by_name["Submit"].clone();
    let oopif_ref = refs_by_name["Widget Action"].clone();

    let fill_resp = send(DaemonCommand::Fill {
        ref_id: email_ref.clone(),
        text: "alice@example.com".to_string(),
    })
    .await;
    assert!(fill_resp.ok, "fill failed: {:?}", fill_resp.error);

    let click_resp = send(DaemonCommand::Click {
        ref_id: submit_ref.clone(),
    })
    .await;
    assert!(click_resp.ok, "click failed: {:?}", click_resp.error);

    let delta_resp = send(DaemonCommand::Snapshot {
        interactive_only: true,
        delta: true,
        max_depth: None,
    })
    .await;
    assert!(
        delta_resp.ok,
        "delta snapshot failed: {:?}",
        delta_resp.error
    );
    let delta_data = delta_resp.data.unwrap();
    assert_eq!(delta_data["is_delta"], json!(true));
    assert!(
        delta_data["text"].as_str().unwrap().contains("Added Later"),
        "delta should include newly added button: {delta_data}"
    );

    // Exercise all `get` kinds.
    let get_url = send(DaemonCommand::Get {
        kind: GetKind::Url,
        ref_id: None,
        attr: None,
    })
    .await;
    assert!(get_url.ok);
    assert_eq!(
        get_url.data.unwrap()["value"],
        json!("https://example.com/login")
    );

    let get_title = send(DaemonCommand::Get {
        kind: GetKind::Title,
        ref_id: None,
        attr: None,
    })
    .await;
    assert!(get_title.ok);
    assert_eq!(get_title.data.unwrap()["value"], json!("Mock App"));

    let get_text = send(DaemonCommand::Get {
        kind: GetKind::Text,
        ref_id: Some(submit_ref.clone()),
        attr: None,
    })
    .await;
    assert!(get_text.ok, "get text failed: {:?}", get_text.error);
    assert_eq!(get_text.data.unwrap()["value"], json!("Submit"));

    let get_value = send(DaemonCommand::Get {
        kind: GetKind::Value,
        ref_id: Some(email_ref.clone()),
        attr: None,
    })
    .await;
    assert!(get_value.ok, "get value failed: {:?}", get_value.error);
    assert_eq!(get_value.data.unwrap()["value"], json!("alice@example.com"));

    let get_attr = send(DaemonCommand::Get {
        kind: GetKind::Attr,
        ref_id: Some(email_ref.clone()),
        attr: Some("data-testid".to_string()),
    })
    .await;
    assert!(get_attr.ok, "get attr failed: {:?}", get_attr.error);
    assert_eq!(get_attr.data.unwrap()["value"], json!("email-field"));

    let get_box = send(DaemonCommand::Get {
        kind: GetKind::Box,
        ref_id: Some(oopif_ref.clone()),
        attr: None,
    })
    .await;
    assert!(get_box.ok, "get box failed: {:?}", get_box.error);
    let box_data = get_box.data.unwrap();
    // OOPIF owner content quad is at (20, 150) + child button (10, 20) => (30, 170).
    assert_eq!(box_data["x"], json!(30.0));
    assert_eq!(box_data["y"], json!(170.0));

    // Screenshot --annotate with omitted path saves under $MANUAL_BROWSER_HOME/screenshots/
    // and infers effective_dpr = 800 / 400 = 2.0 even though getLayoutMetrics omits devicePixelRatio.
    let shot_resp = send(DaemonCommand::Screenshot {
        path: None,
        full_page: false,
        annotate: true,
    })
    .await;
    assert!(shot_resp.ok, "screenshot failed: {:?}", shot_resp.error);
    let shot_data = shot_resp.data.unwrap();
    assert_eq!(shot_data["annotated"], json!(true));
    assert_eq!(shot_data["width"], json!(800));
    assert_eq!(shot_data["height"], json!(600));
    let shot_path = PathBuf::from(shot_data["path"].as_str().unwrap());
    assert!(
        shot_path.starts_with(env.home_dir.join("screenshots")),
        "screenshot must save under $MANUAL_BROWSER_HOME/screenshots/, got {shot_path:?}"
    );
    let annotated_bytes = std::fs::read(&shot_path).unwrap();
    let (w, h, rgba) = decode_png_rgba(&annotated_bytes);
    assert_eq!((w, h), (800, 600));
    // Email textbox border is CSS (20, 80) -> at DPR 2.0, physical (40, 160) must be painted!
    let idx_2x = ((160usize * w as usize) + 40usize) * 4;
    assert_ne!(
        &rgba[idx_2x..idx_2x + 4],
        &[255, 255, 255, 255],
        "expected Retina 2x annotation border painted at physical (40, 160)"
    );
    // CSS (20, 80) unscaled point should stay untouched white.
    let idx_1x = ((80usize * w as usize) + 20usize) * 4;
    assert_eq!(
        &rgba[idx_1x..idx_1x + 4],
        &[255, 255, 255, 255],
        "unscaled (20, 80) should remain untouched white"
    );

    let status_resp = send(DaemonCommand::Status).await;
    assert!(status_resp.ok);
    assert_eq!(status_resp.data.unwrap()["session"], json!("roundtrip"));

    let close_resp = send(DaemonCommand::Close { keep_tab: false }).await;
    assert!(close_resp.ok, "close failed: {:?}", close_resp.error);

    daemon_handle.await.unwrap().unwrap();

    // Verify hard CDP invariants.
    let recorded = mock.recorded_methods();
    assert!(
        !recorded
            .iter()
            .any(|(_, m, _)| m.starts_with("Runtime.")
                || m == "Page.addScriptToEvaluateOnNewDocument"),
        "forbidden CDP method recorded: {recorded:?}"
    );
    let create_call = recorded
        .iter()
        .find(|(_, m, _)| m == "Target.createTarget")
        .expect("expected Target.createTarget call");
    assert_eq!(
        create_call.2.get("newWindow"),
        Some(&json!(true)),
        "external attach must create targets with newWindow: true"
    );
    assert!(
        !recorded.iter().any(|(_, m, _)| m == "Browser.close"),
        "external attach must NEVER call Browser.close"
    );
}

#[tokio::test]
async fn test_daemon_owned_tabs_only_and_tab_gone() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("tabs", true);
    let mock = MockCdpServer::start().await;
    let session = SessionId::parse("tabstest").unwrap();
    let opts = default_start_opts(session.clone(), &mock.ws_url, PacePreset::Natural);

    let daemon_handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(
        &env.home_dir,
        &session,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    let send = |cmd: DaemonCommand| {
        let home = env.home_dir.clone();
        let session = session.clone();
        async move {
            send_once(
                &home,
                &session,
                &IpcRequest::new(cmd),
                Duration::from_secs(5),
            )
            .await
            .unwrap()
        }
    };

    let list_resp = send(DaemonCommand::TabList).await;
    assert!(list_resp.ok);
    let tabs = list_resp.data.unwrap()["tabs"].as_array().unwrap().clone();
    assert_eq!(tabs.len(), 1, "must return ONLY owned tab, got {tabs:?}");
    let owned_id = tabs[0]["target_id"].as_str().unwrap().to_string();
    assert_eq!(owned_id, "owned-1");

    // Personal tab ID must be rejected with TabNotOwned.
    let hijack_resp = send(DaemonCommand::TabUse {
        target: "personal-1".to_string(),
        focus: false,
    })
    .await;
    assert!(!hijack_resp.ok);
    assert_eq!(hijack_resp.error.unwrap().code, ErrorCode::TabNotOwned);

    // Emit Target.targetDestroyed for the pinned owned tab.
    mock.emit_event(json!({
        "method": "Target.targetDestroyed",
        "params": { "targetId": owned_id }
    }));
    tokio::time::sleep(Duration::from_millis(40)).await;

    let gone_resp = send(DaemonCommand::Snapshot {
        interactive_only: true,
        delta: false,
        max_depth: None,
    })
    .await;
    assert!(!gone_resp.ok);
    assert_eq!(gone_resp.error.unwrap().code, ErrorCode::TabGone);

    // Recovery via TabNew must work cleanly.
    let new_tab = send(DaemonCommand::TabNew {
        url: Some("https://example.com/recovered".to_string()),
        focus: false,
    })
    .await;
    assert!(new_tab.ok, "tab new recovery failed: {:?}", new_tab.error);
    let recovered_id = new_tab.data.unwrap()["target_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(recovered_id, "owned-2");

    let snap_after = send(DaemonCommand::Snapshot {
        interactive_only: true,
        delta: false,
        max_depth: None,
    })
    .await;
    assert!(
        snap_after.ok,
        "snapshot after recovery failed: {:?}",
        snap_after.error
    );

    let close_resp = send(DaemonCommand::Close { keep_tab: false }).await;
    assert!(close_resp.ok);
    daemon_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn test_daemon_sticky_pace_and_config_mismatch() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("sticky", true);
    let mock = MockCdpServer::start().await;
    let session = SessionId::parse("sticky").unwrap();
    let mut opts = default_start_opts(session.clone(), &mock.ws_url, PacePreset::Natural);
    opts.seed = Some(777);

    let daemon_handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(
        &env.home_dir,
        &session,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    // Open with explicit Careful pace updates session pace.
    let mut open_req = IpcRequest::new(DaemonCommand::Open {
        url: "https://example.com".to_string(),
    });
    open_req.pace = Some(PacePreset::Careful);
    let open_resp = send_once(&env.home_dir, &session, &open_req, Duration::from_secs(5))
        .await
        .unwrap();
    assert!(open_resp.ok);
    assert_eq!(open_resp.meta.pace, PacePreset::Careful);

    // Subsequent request with pace: None keeps Careful.
    let status_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Status),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(status_resp.ok);
    assert_eq!(status_resp.meta.pace, PacePreset::Careful);

    // Conflicting connection_mode returns SessionConfigMismatch (exit code 2).
    let mut mode_req = IpcRequest::new(DaemonCommand::Status);
    mode_req.connection_mode = Some(ConnectionMode::Isolated);
    let mode_resp = send_once(&env.home_dir, &session, &mode_req, Duration::from_secs(5))
        .await
        .unwrap();
    assert!(!mode_resp.ok);
    let mode_err = mode_resp.error.unwrap();
    assert_eq!(mode_err.code, ErrorCode::SessionConfigMismatch);
    assert_eq!(mode_err.exit_code(), 2);

    // Conflicting seed returns SessionConfigMismatch (exit code 2).
    let mut seed_req = IpcRequest::new(DaemonCommand::Status);
    seed_req.seed = Some(999);
    let seed_resp = send_once(&env.home_dir, &session, &seed_req, Duration::from_secs(5))
        .await
        .unwrap();
    assert!(!seed_resp.ok);
    let seed_err = seed_resp.error.unwrap();
    assert_eq!(seed_err.code, ErrorCode::SessionConfigMismatch);
    assert_eq!(seed_err.exit_code(), 2);

    let close_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);
    daemon_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn test_concurrent_cold_start_single_daemon_lock() {
    let _env_guard = ENV_LOCK.lock().await;
    let _env = EnvGuard::new("lock", true);
    let mock = MockCdpServer::start().await;
    let session = SessionId::parse("concurrent").unwrap();
    let opts = default_start_opts(session.clone(), &mock.ws_url, PacePreset::Natural);

    let spawn_count = Arc::new(AtomicUsize::new(0));
    let handles_slot: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>> =
        Arc::new(Mutex::new(Vec::new()));

    let mut callers = Vec::new();
    for _ in 0..4 {
        let session = session.clone();
        let opts = opts.clone();
        let spawn_count = Arc::clone(&spawn_count);
        let handles_slot = Arc::clone(&handles_slot);
        callers.push(tokio::spawn(async move {
            let spawner = move |start_opts: DaemonStartOpts| {
                spawn_count.fetch_add(1, Ordering::SeqCst);
                let handles_slot = Arc::clone(&handles_slot);
                async move {
                    let h = tokio::spawn(async move {
                        let _ = run_daemon(start_opts).await;
                    });
                    handles_slot.lock().unwrap().push(h);
                    Ok(())
                }
            };
            send_or_spawn_with_spawner(
                &session,
                &opts,
                IpcRequest::new(DaemonCommand::Status),
                Duration::from_secs(10),
                spawner,
            )
            .await
            .unwrap()
        }));
    }

    let mut pids = Vec::new();
    for c in callers {
        let resp = c.await.unwrap();
        assert!(resp.ok, "concurrent caller failed: {:?}", resp.error);
        pids.push(resp.data.unwrap()["pid"].as_u64().unwrap());
    }

    assert_eq!(
        spawn_count.load(Ordering::SeqCst),
        1,
        "only ONE daemon must be spawned under concurrent cold start"
    );
    assert!(
        pids.windows(2).all(|w| w[0] == w[1]),
        "all 4 requests must hit the same daemon PID: {pids:?}"
    );

    let close_resp = send_once(
        &_env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);

    let spawned_handles: Vec<_> = handles_slot.lock().unwrap().drain(..).collect();
    for h in spawned_handles {
        h.await.unwrap();
    }
}

#[tokio::test]
async fn test_busy_live_daemon_does_not_respawn_or_clobber_meta() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("busy", true);
    let mock = MockCdpServer::start().await;
    let session = SessionId::parse("busydaemon").unwrap();
    let opts = default_start_opts(session.clone(), &mock.ws_url, PacePreset::Natural);

    let daemon_handle = tokio::spawn(run_daemon(opts.clone()));
    wait_for_daemon_ready(
        &env.home_dir,
        &session,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    let meta_before = std::fs::read_to_string(meta_path(&env.home_dir, &session)).unwrap();

    // Occupy the live daemon's runtime mutex for >2s (longer than old double-check timeout).
    let slow_home = env.home_dir.clone();
    let slow_session = session.clone();
    let slow_task = tokio::spawn(async move {
        send_once(
            &slow_home,
            &slow_session,
            &IpcRequest::new(DaemonCommand::Wait {
                ms: Some(2_300),
                text: None,
                timeout_ms: None,
            }),
            Duration::from_secs(6),
        )
        .await
        .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(100)).await;

    let spawn_count = Arc::new(AtomicUsize::new(0));
    let spawn_ref = Arc::clone(&spawn_count);
    let second_res = send_or_spawn_with_spawner(
        &session,
        &opts,
        IpcRequest::new(DaemonCommand::Status),
        Duration::from_millis(300),
        move |_opts| {
            spawn_ref.fetch_add(1, Ordering::SeqCst);
            async { Ok(()) }
        },
    )
    .await;
    assert!(
        second_res.is_err(),
        "second request against busy daemon must time out instead of spawning"
    );
    assert_eq!(
        spawn_count.load(Ordering::SeqCst),
        0,
        "busy live daemon must never trigger duplicate spawn"
    );

    // Calling run_daemon directly against the busy live daemon must fail before touching Chrome/meta.
    let dup_err = run_daemon(opts.clone()).await.unwrap_err();
    assert_eq!(dup_err.code, ErrorCode::DaemonError);

    let meta_after = std::fs::read_to_string(meta_path(&env.home_dir, &session)).unwrap();
    assert_eq!(
        meta_before, meta_after,
        "daemon.meta.json must not be clobbered or deleted by duplicate contender"
    );
    let create_count = mock
        .recorded_methods()
        .iter()
        .filter(|(_, m, _)| m == "Target.createTarget")
        .count();
    assert_eq!(
        create_count, 1,
        "duplicate daemon must not create an extra Chrome window"
    );

    let slow_resp = slow_task.await.unwrap();
    assert!(slow_resp.ok, "slow command failed: {:?}", slow_resp.error);

    let close_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);
    daemon_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn test_detached_main_session_maps_to_tab_gone_and_recovery_works() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("gone", true);
    let mock = MockCdpServer::start().await;
    let session = SessionId::parse("gonerecover").unwrap();
    let opts = default_start_opts(session.clone(), &mock.ws_url, PacePreset::Natural);

    let daemon_handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(
        &env.home_dir,
        &session,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    let send = |cmd: DaemonCommand| {
        let home = env.home_dir.clone();
        let session = session.clone();
        async move {
            send_once(
                &home,
                &session,
                &IpcRequest::new(cmd),
                Duration::from_secs(5),
            )
            .await
            .unwrap()
        }
    };

    assert!(
        send(DaemonCommand::Open {
            url: "https://example.com".to_string(),
        })
        .await
        .ok
    );
    let snap = send(DaemonCommand::Snapshot {
        interactive_only: true,
        delta: false,
        max_depth: None,
    })
    .await;
    assert!(snap.ok);
    let email_ref = snap.data.unwrap()["text"]
        .as_str()
        .unwrap()
        .lines()
        .find(|l| l.contains("Email"))
        .and_then(|l| l.rfind("[@e").map(|i| l[i + 1..l.len() - 1].to_string()))
        .unwrap();

    // Mark main session dead WITHOUT emitting Target.targetDestroyed.
    mock.state
        .lock()
        .unwrap()
        .dead_sessions
        .insert("sess-owned-1".to_string());

    let box_resp = send(DaemonCommand::Get {
        kind: GetKind::Box,
        ref_id: Some(email_ref),
        attr: None,
    })
    .await;
    assert!(!box_resp.ok);
    assert_eq!(box_resp.error.unwrap().code, ErrorCode::TabGone);

    // Recovery/status commands must still succeed.
    assert!(send(DaemonCommand::TabList).await.ok);
    assert!(send(DaemonCommand::Status).await.ok);
    let tab2 = send(DaemonCommand::TabNew {
        url: Some("https://example.com/2".to_string()),
        focus: false,
    })
    .await;
    assert!(tab2.ok, "tab new failed: {:?}", tab2.error);
    let snap2 = send(DaemonCommand::Snapshot {
        interactive_only: true,
        delta: false,
        max_depth: None,
    })
    .await;
    assert!(snap2.ok);
    let email_ref2 = snap2.data.unwrap()["text"]
        .as_str()
        .unwrap()
        .lines()
        .find(|l| l.contains("Email"))
        .and_then(|l| l.rfind("[@e").map(|i| l[i + 1..l.len() - 1].to_string()))
        .unwrap();

    mock.state
        .lock()
        .unwrap()
        .dead_sessions
        .insert("sess-owned-2".to_string());
    let attr_resp = send(DaemonCommand::Get {
        kind: GetKind::Attr,
        ref_id: Some(email_ref2),
        attr: Some("data-testid".to_string()),
    })
    .await;
    assert!(!attr_resp.ok);
    assert_eq!(attr_resp.error.unwrap().code, ErrorCode::TabGone);

    let tab3 = send(DaemonCommand::TabNew {
        url: None,
        focus: false,
    })
    .await;
    assert!(tab3.ok);
    mock.state
        .lock()
        .unwrap()
        .dead_sessions
        .insert("sess-owned-3".to_string());
    let press_resp = send(DaemonCommand::Press {
        key: "Enter".to_string(),
    })
    .await;
    assert!(!press_resp.ok);
    assert_eq!(press_resp.error.unwrap().code, ErrorCode::TabGone);

    let close_resp = send(DaemonCommand::Close { keep_tab: false }).await;
    assert!(close_resp.ok);
    daemon_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn test_tab_new_detaches_previous_page_session() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("detach", true);
    let mock = MockCdpServer::start().await;
    let session = SessionId::parse("tabdetach").unwrap();
    let opts = default_start_opts(session.clone(), &mock.ws_url, PacePreset::Natural);

    let daemon_handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(
        &env.home_dir,
        &session,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    let new_tab = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::TabNew {
            url: None,
            focus: false,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(new_tab.ok, "tab new failed: {:?}", new_tab.error);

    let close_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);
    daemon_handle.await.unwrap().unwrap();

    let detached = mock.recorded_methods().into_iter().any(|(_, m, params)| {
        m == "Target.detachFromTarget" && params.get("sessionId") == Some(&json!("sess-owned-1"))
    });
    assert!(
        detached,
        "cmd_tab_new must emit Target.detachFromTarget for previous live page session"
    );
}

#[tokio::test]
async fn test_cold_start_waits_for_ready_marker_beyond_request_timeout() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("ready", true);
    let mock = MockCdpServer::start().await;
    mock.state.lock().unwrap().attach_delay = Duration::from_millis(800);

    let session = SessionId::parse("slowstartup").unwrap();
    let opts = default_start_opts(session.clone(), &mock.ws_url, PacePreset::Natural);

    let handles_slot: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>> =
        Arc::new(Mutex::new(Vec::new()));
    let spawner_handles = Arc::clone(&handles_slot);
    let spawner = move |start_opts: DaemonStartOpts| {
        let slot = Arc::clone(&spawner_handles);
        async move {
            let h = tokio::spawn(async move {
                let _ = run_daemon(start_opts).await;
            });
            slot.lock().unwrap().push(h);
            Ok(())
        }
    };

    // Caller request timeout (300ms) is shorter than attach_delay (800ms),
    // while connect_timeout_ms (5000ms) comfortably covers cold start.
    let resp = send_or_spawn_with_spawner(
        &session,
        &opts,
        IpcRequest::new(DaemonCommand::Status),
        Duration::from_millis(300),
        spawner,
    )
    .await
    .expect("send_or_spawn must wait for daemon.ready before applying request timeout");
    assert!(resp.ok, "status failed: {:?}", resp.error);
    assert!(
        ready_path(&env.home_dir, &session).exists(),
        "daemon.ready must exist while daemon is serving"
    );

    let close_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);

    let spawned_handles: Vec<_> = handles_slot.lock().unwrap().drain(..).collect();
    for h in spawned_handles {
        h.await.unwrap();
    }
    assert!(
        !ready_path(&env.home_dir, &session).exists(),
        "daemon.ready must be removed on clean daemon exit"
    );
}

#[tokio::test]
async fn test_navigation_settles_fast_on_same_doc_and_bfcache() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("navfast", false);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let ws_url = format!("ws://127.0.0.1:{port}/devtools/browser/navfast");

    let (event_tx, _) = broadcast::channel::<Value>(64);
    let srv_tx = event_tx.clone();
    tokio::spawn(async move {
        let current_url = Arc::new(Mutex::new("about:blank".to_string()));
        while let Ok((stream, _)) = listener.accept().await {
            let Ok(ws_stream) = tokio_tungstenite::accept_async(stream).await else {
                continue;
            };
            let mut conn_rx = srv_tx.subscribe();
            let conn_tx = srv_tx.clone();
            let url_state = Arc::clone(&current_url);
            tokio::spawn(async move {
                let (mut sink, mut source) = ws_stream.split();
                loop {
                    tokio::select! {
                        ev = conn_rx.recv() => {
                            if let Ok(payload) = ev {
                                if sink.send(Message::Text(payload.to_string().into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                        msg = source.next() => {
                            let Some(Ok(Message::Text(text))) = msg else { break; };
                            let Ok(req) = serde_json::from_str::<Value>(&text) else { continue; };
                            let id = req.get("id").and_then(Value::as_u64).unwrap_or(0);
                            let sid = req.get("sessionId").and_then(Value::as_str).map(ToString::to_string);
                            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                            let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

                            let (result, events) = match method {
                                "Target.getTargets" => (json!({ "targetInfos": [] }), vec![]),
                                "Target.createTarget" => (json!({ "targetId": "t-nav" }), vec![]),
                                "Target.attachToTarget" => (json!({ "sessionId": "s-nav" }), vec![]),
                                "Page.getFrameTree" => (json!({
                                    "frameTree": { "frame": { "id": "f-main", "url": *url_state.lock().unwrap() }, "childFrames": [] }
                                }), vec![]),
                                "Page.getNavigationHistory" => (json!({
                                    "currentIndex": 1,
                                    "entries": [
                                        { "id": 1, "url": "https://example.com/1", "title": "One" },
                                        { "id": 2, "url": *url_state.lock().unwrap(), "title": "Two" },
                                    ]
                                }), vec![]),
                                "Page.navigate" => {
                                    let url = params["url"].as_str().unwrap_or("").to_string();
                                    *url_state.lock().unwrap() = url.clone();
                                    let evs = sid.as_ref().map(|s| vec![json!({
                                        "method": "Page.navigatedWithinDocument",
                                        "sessionId": s,
                                        "params": { "frameId": "f-main", "url": url }
                                    })]).unwrap_or_default();
                                    // Omit loaderId like real Chrome same-document navigation.
                                    (json!({ "frameId": "f-main" }), evs)
                                }
                                "Page.navigateToHistoryEntry" => {
                                    *url_state.lock().unwrap() = "https://example.com/1".to_string();
                                    let evs = sid.as_ref().map(|s| vec![json!({
                                        "method": "Page.frameNavigated",
                                        "sessionId": s,
                                        "params": {
                                            "frame": { "id": "f-main", "url": "https://example.com/1" },
                                            "type": "BackForwardCacheRestore"
                                        }
                                    })]).unwrap_or_default();
                                    (json!({}), evs)
                                }
                                "Accessibility.getFullAXTree" => (json!({ "nodes": [] }), vec![]),
                                _ => (json!({}), vec![]),
                            };
                            let resp = json!({ "id": id, "result": result });
                            if sink.send(Message::Text(resp.to_string().into())).await.is_err() {
                                break;
                            }
                            for ev in events {
                                let _ = conn_tx.send(ev);
                            }
                        }
                    }
                }
            });
        }
    });

    let session = SessionId::parse("navfast").unwrap();
    let opts = default_start_opts(session.clone(), &ws_url, PacePreset::Brisk);
    let daemon_handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(
        &env.home_dir,
        &session,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    let t0 = std::time::Instant::now();
    let open_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Open {
            url: "https://example.com/1#sec".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(open_resp.ok, "open #hash failed: {:?}", open_resp.error);
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "same-document open should settle quickly, took {:?}",
        t0.elapsed()
    );

    let t1 = std::time::Instant::now();
    let back_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Back),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(back_resp.ok, "bfcache back failed: {:?}", back_resp.error);
    assert!(
        t1.elapsed() < Duration::from_secs(2),
        "bfcache back should settle quickly, took {:?}",
        t1.elapsed()
    );

    let close_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);
    daemon_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn test_screenshot_annotate_presnapshot_and_scrolled_wide_full_page() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("annotwide", true);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let ws_url = format!("ws://127.0.0.1:{port}/devtools/browser/annotwide");

    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let Ok(ws_stream) = tokio_tungstenite::accept_async(stream).await else {
                continue;
            };
            tokio::spawn(async move {
                let (mut sink, mut source) = ws_stream.split();
                while let Some(Ok(Message::Text(text))) = source.next().await {
                    let Ok(req) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    let id = req.get("id").and_then(Value::as_u64).unwrap_or(0);
                    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

                    let result = match method {
                        "Target.getTargets" => json!({ "targetInfos": [] }),
                        "Target.createTarget" => json!({ "targetId": "t-wide" }),
                        "Target.attachToTarget" => json!({ "sessionId": "s-wide" }),
                        "Page.getFrameTree" => json!({
                            "frameTree": { "frame": { "id": "f-main", "url": "https://example.com/wide" }, "childFrames": [] }
                        }),
                        "Page.getNavigationHistory" => json!({
                            "currentIndex": 0,
                            "entries": [{ "id": 1, "url": "https://example.com/wide", "title": "Wide" }]
                        }),
                        // Scrolled down 100px, wide page 800 CSS px inside 400 CSS px viewport.
                        "Page.getLayoutMetrics" => json!({
                            "cssVisualViewport": {
                                "clientWidth": 400.0,
                                "clientHeight": 300.0,
                                "pageX": 0.0,
                                "pageY": 100.0
                            },
                            "cssContentSize": { "width": 800.0, "height": 600.0 }
                        }),
                        "Accessibility.getFullAXTree" => json!({
                            "nodes": [
                                { "nodeId": "r1", "role": { "value": "RootWebArea" }, "childIds": ["b1"] },
                                { "nodeId": "b1", "role": { "value": "button" }, "name": { "value": "Top" }, "backendDOMNodeId": 10, "frameId": "f-main", "childIds": [] }
                            ]
                        }),
                        // Viewport-relative y = -50 (scrolled down 100px, so document y = +50!).
                        "DOM.getBoxModel" => json!({
                            "model": {
                                "content": [20.0, -50.0, 120.0, -50.0, 120.0, -10.0, 20.0, -10.0],
                                "border": [20.0, -50.0, 120.0, -50.0, 120.0, -10.0, 20.0, -10.0]
                            }
                        }),
                        "Page.captureScreenshot" => {
                            let full = params
                                .get("captureBeyondViewport")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            // 2x Retina: full page is 1600x1200 (800*2 x 600*2); viewport is 800x600.
                            let png = if full {
                                solid_white_png(1600, 1200)
                            } else {
                                solid_white_png(800, 600)
                            };
                            json!({ "data": base64::engine::general_purpose::STANDARD.encode(png) })
                        }
                        _ => json!({}),
                    };
                    if sink
                        .send(Message::Text(
                            json!({ "id": id, "result": result }).to_string().into(),
                        ))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
    });

    let session = SessionId::parse("annotwide").unwrap();
    let opts = default_start_opts(session.clone(), &ws_url, PacePreset::Brisk);
    let daemon_handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(
        &env.home_dir,
        &session,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    // Deliberately call `screenshot --full-page --annotate` BEFORE any `snapshot`.
    let shot_path = env.home_dir.join("wide-full-annot.png");
    let shot_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Screenshot {
            path: Some(shot_path.clone()),
            full_page: true,
            annotate: true,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(shot_resp.ok, "screenshot failed: {:?}", shot_resp.error);

    let (w, h, rgba) = decode_png_rgba(&std::fs::read(&shot_path).unwrap());
    assert_eq!((w, h), (1600, 1200));
    // Expected document rect: x=20, y=(-50 + 100)=50; at DPR = 1600/800 = 2.0 => physical (40, 100).
    let idx = ((100usize * w as usize) + 40usize) * 4;
    assert_ne!(
        &rgba[idx..idx + 4],
        &[255, 255, 255, 255],
        "expected full-page annotation border painted at physical (40, 100)"
    );

    let close_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);
    daemon_handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn test_dedicated_window_reuse_on_tab_new_zero_focus_steal() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("winreuse", true);
    let mock = MockCdpServer::start().await;
    let session = SessionId::parse("winreuse").unwrap();
    let opts = default_start_opts(session.clone(), &mock.ws_url, PacePreset::Natural);

    let daemon_handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(
        &env.home_dir,
        &session,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    let tab2 = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::TabNew {
            url: None,
            focus: false,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(tab2.ok, "tab new failed: {:?}", tab2.error);
    let tab2_id = tab2.data.unwrap()["target_id"]
        .as_str()
        .unwrap()
        .to_string();

    let status = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Status),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert_eq!(status.data.unwrap()["window_id"], json!(2));

    let targets_in_win2: Vec<String> = mock
        .state
        .lock()
        .unwrap()
        .targets
        .iter()
        .filter(|t| t.window_id == 2)
        .map(|t| t.target_id.clone())
        .collect();
    assert!(targets_in_win2.contains(&"owned-1".to_string()));
    assert!(targets_in_win2.contains(&tab2_id));

    let close_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);
    daemon_handle.await.unwrap().unwrap();

    let recorded = mock.recorded_methods();
    let creates: Vec<&Value> = recorded
        .iter()
        .filter(|(_, m, _)| m == "Target.createTarget")
        .map(|(_, _, p)| p)
        .collect();
    assert_eq!(creates.len(), 2, "expected 2 creates: {creates:?}");
    assert_eq!(creates[0].get("newWindow"), Some(&json!(true)));
    assert!(creates[0].get("background").is_none());
    assert_eq!(creates[1].get("newWindow"), Some(&json!(false)));
    assert_eq!(creates[1].get("background"), Some(&json!(true)));
    assert!(
        !recorded
            .iter()
            .any(|(_, m, _)| m == "Target.activateTarget" || m == "Page.bringToFront"),
        "dedicated window reuse must not steal focus when window 2 is active: {recorded:?}"
    );
}

#[tokio::test]
async fn test_tab_new_protects_personal_window_and_retries_in_dedicated_window() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("winprotect", true);
    let mock = MockCdpServer::start().await;
    let session = SessionId::parse("winprotect").unwrap();
    let opts = default_start_opts(session.clone(), &mock.ws_url, PacePreset::Natural);

    let daemon_handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(
        &env.home_dir,
        &session,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    // Simulate user clicking back into personal Chrome window 1.
    mock.state.lock().unwrap().last_active_window_id = 1;

    let tab2 = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::TabNew {
            url: None,
            focus: false,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(tab2.ok, "tab new failed: {:?}", tab2.error);
    let tab2_id = tab2.data.unwrap()["target_id"]
        .as_str()
        .unwrap()
        .to_string();

    let st_targets = mock.state.lock().unwrap().targets.clone();
    let personal_win_targets: Vec<String> = st_targets
        .iter()
        .filter(|t| t.window_id == 1)
        .map(|t| t.target_id.clone())
        .collect();
    assert_eq!(
        personal_win_targets,
        vec!["personal-1".to_string(), "personal-2".to_string()],
        "personal window 1 must have zero leftover manual-browser tabs"
    );
    assert!(
        st_targets
            .iter()
            .any(|t| t.target_id == tab2_id && t.window_id == 2),
        "retried tab must land in dedicated window 2: {st_targets:?}"
    );

    let close_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);
    daemon_handle.await.unwrap().unwrap();

    let recorded = mock.recorded_methods();
    assert!(
        recorded.iter().any(|(_, m, p)| {
            m == "Target.closeTarget" && p.get("targetId") == Some(&json!("owned-2"))
        }),
        "stray tab in personal window must be closed: {recorded:?}"
    );
    let activate_count = recorded
        .iter()
        .filter(|(_, m, p)| {
            m == "Target.activateTarget" && p.get("targetId") == Some(&json!("owned-1"))
        })
        .count();
    assert_eq!(
        activate_count, 1,
        "must activate dedicated window anchor once to redirect Chrome: {recorded:?}"
    );
}

#[tokio::test]
async fn test_cross_session_dedicated_window_sharing_and_keep_tab_reuse() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("winshare", true);
    let mock = MockCdpServer::start().await;

    let session_a = SessionId::parse("sess-a").unwrap();
    let opts_a = default_start_opts(session_a.clone(), &mock.ws_url, PacePreset::Natural);
    let daemon_a = tokio::spawn(run_daemon(opts_a));
    wait_for_daemon_ready(
        &env.home_dir,
        &session_a,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    let session_b = SessionId::parse("sess-b").unwrap();
    let opts_b = default_start_opts(session_b.clone(), &mock.ws_url, PacePreset::Natural);
    let daemon_b = tokio::spawn(run_daemon(opts_b));
    wait_for_daemon_ready(
        &env.home_dir,
        &session_b,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    // Session B must share window 2 while keeping strict owned_targets isolation.
    let list_a = send_once(
        &env.home_dir,
        &session_a,
        &IpcRequest::new(DaemonCommand::TabList),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    let list_b = send_once(
        &env.home_dir,
        &session_b,
        &IpcRequest::new(DaemonCommand::TabList),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert_eq!(list_a.data.unwrap()["tabs"].as_array().unwrap().len(), 1);
    assert_eq!(list_b.data.unwrap()["tabs"].as_array().unwrap().len(), 1);

    let hijack = send_once(
        &env.home_dir,
        &session_b,
        &IpcRequest::new(DaemonCommand::TabUse {
            target: "owned-1".to_string(),
            focus: false,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!hijack.ok);
    assert_eq!(hijack.error.unwrap().code, ErrorCode::TabNotOwned);

    // Close session A with --keep-tab so window 2 stays alive via registry.
    let close_a = send_once(
        &env.home_dir,
        &session_a,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: true }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_a.ok);
    daemon_a.await.unwrap().unwrap();

    let close_b = send_once(
        &env.home_dir,
        &session_b,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_b.ok);
    daemon_b.await.unwrap().unwrap();

    // Start session C after session A exited with --keep-tab: must still reuse window 2!
    let session_c = SessionId::parse("sess-c").unwrap();
    let opts_c = default_start_opts(session_c.clone(), &mock.ws_url, PacePreset::Natural);
    let daemon_c = tokio::spawn(run_daemon(opts_c));
    wait_for_daemon_ready(
        &env.home_dir,
        &session_c,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    let status_c = send_once(
        &env.home_dir,
        &session_c,
        &IpcRequest::new(DaemonCommand::Status),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert_eq!(status_c.data.unwrap()["window_id"], json!(2));

    let close_c = send_once(
        &env.home_dir,
        &session_c,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_c.ok);
    daemon_c.await.unwrap().unwrap();

    let new_win_count = mock
        .recorded_methods()
        .iter()
        .filter(|(_, m, p)| m == "Target.createTarget" && p.get("newWindow") == Some(&json!(true)))
        .count();
    assert_eq!(
        new_win_count, 1,
        "all sessions and --keep-tab restarts must share a single dedicated window"
    );
}

#[tokio::test]
async fn test_tab_use_focus_opt_in() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("tabfocus", true);
    let mock = MockCdpServer::start().await;
    let session = SessionId::parse("tabfocus").unwrap();
    let opts = default_start_opts(session.clone(), &mock.ws_url, PacePreset::Natural);

    let daemon_handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(
        &env.home_dir,
        &session,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    let tab2 = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::TabNew {
            url: None,
            focus: false,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(tab2.ok);

    let use_bg = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::TabUse {
            target: "owned-1".to_string(),
            focus: false,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(use_bg.ok);
    assert!(
        !mock
            .recorded_methods()
            .iter()
            .any(|(_, m, _)| m == "Target.activateTarget"),
        "tab use without --focus must not call Target.activateTarget"
    );

    let use_fg = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::TabUse {
            target: "owned-1".to_string(),
            focus: true,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(use_fg.ok);

    let close_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);
    daemon_handle.await.unwrap().unwrap();

    let recorded = mock.recorded_methods();
    let activates: Vec<&Value> = recorded
        .iter()
        .filter(|(_, m, _)| m == "Target.activateTarget")
        .map(|(_, _, p)| p)
        .collect();
    assert_eq!(activates.len(), 1);
    assert_eq!(activates[0].get("targetId"), Some(&json!("owned-1")));
}

#[tokio::test]
async fn test_screenshot_silent_first_and_stall_recovery_once() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("shotwake", true);
    let mock = MockCdpServer::start().await;
    let session = SessionId::parse("shotwake").unwrap();
    let opts = default_start_opts(session.clone(), &mock.ws_url, PacePreset::Natural);

    let daemon_handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(
        &env.home_dir,
        &session,
        IpcRequest::new(DaemonCommand::Status),
    )
    .await;

    // 1. Awake tab: screenshot must succeed with ZERO activateTarget / bringToFront calls.
    let awake_shot = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Screenshot {
            path: Some(env.home_dir.join("awake.png")),
            full_page: false,
            annotate: false,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(
        awake_shot.ok,
        "awake screenshot failed: {:?}",
        awake_shot.error
    );
    assert!(
        !mock
            .recorded_methods()
            .iter()
            .any(|(_, m, _)| m == "Target.activateTarget" || m == "Page.bringToFront"),
        "awake screenshot must not steal focus"
    );

    // 2. Stalled tab with short timeout: probe times out, wakes ONCE via Page.bringToFront, retries and succeeds.
    mock.state.lock().unwrap().stall_screenshot_until_wake = true;
    let mark = mock.recorded_methods().len();
    let mut req = IpcRequest::new(DaemonCommand::Screenshot {
        path: Some(env.home_dir.join("woken.png")),
        full_page: false,
        annotate: false,
    });
    req.timeout_ms = Some(600);
    let woken_shot = send_once(&env.home_dir, &session, &req, Duration::from_secs(5))
        .await
        .unwrap();
    assert!(
        woken_shot.ok,
        "stalled screenshot failed to wake: {:?}",
        woken_shot.error
    );

    let after: Vec<String> = mock.recorded_methods()[mark..]
        .iter()
        .map(|(_, m, _)| m.clone())
        .collect();
    assert_eq!(
        after
            .iter()
            .filter(|m| m.as_str() == "Page.bringToFront")
            .count(),
        1,
        "stalled screenshot must call Page.bringToFront exactly once: {after:?}"
    );
    assert_eq!(
        after
            .iter()
            .filter(|m| m.as_str() == "Page.captureScreenshot")
            .count(),
        2,
        "stalled screenshot must probe once then retry once: {after:?}"
    );

    let close_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);
    daemon_handle.await.unwrap().unwrap();
}
