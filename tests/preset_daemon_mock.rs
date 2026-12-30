use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;

use manual_browser::config::{ConnectionMode, PacePreset, SessionId};
use manual_browser::daemon::ipc::{meta_path, read_meta};
use manual_browser::daemon::{DaemonCommand, DaemonStartOpts, IpcRequest, run_daemon, send_once};
use manual_browser::error::ErrorCode;
use manual_browser::preset::{
    PresetBinding, explore_journal_path, synthesize_draft_from_journal, validate_preset_toml,
};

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

fn write_preset_files(home: &Path, name: &str, toml_content: &str, guide_content: Option<&str>) {
    let dir = home.join("presets").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("preset.toml"), toml_content).unwrap();
    if let Some(guide) = guide_content {
        std::fs::write(dir.join("guide.md"), guide).unwrap();
    }
}

#[derive(Clone)]
struct MockTarget {
    target_id: String,
    url: String,
    title: String,
    history: Vec<(i64, String, String)>,
    history_index: usize,
    captcha_oopif: bool,
}

impl MockTarget {
    fn new(target_id: String, url: String, title: String) -> Self {
        Self {
            target_id,
            history: vec![(1, url.clone(), title.clone())],
            history_index: 0,
            url,
            title,
            captcha_oopif: false,
        }
    }
}

struct MockState {
    methods: Vec<(Option<String>, String, Value)>,
    targets: Vec<MockTarget>,
    session_to_target: HashMap<String, String>,
    next_owned_num: usize,
    next_history_id: i64,
    redirect_map: HashMap<String, String>,
    input_value: String,
    preview_label: String,
    captcha_url: String,
    captcha_text: String,
    occluded_bids: HashSet<i64>,
    focused_bid: Option<i64>,
    last_mouse_down: Option<(f64, f64)>,
    clicked_count: usize,
    pressed_keys: Vec<String>,
    frame_tree_error: Option<String>,
}

impl MockState {
    fn new() -> Self {
        Self {
            methods: Vec::new(),
            targets: vec![MockTarget::new(
                "personal-1".to_string(),
                "https://mail.example.com".to_string(),
                "Personal Mail".to_string(),
            )],
            session_to_target: HashMap::new(),
            next_owned_num: 1,
            next_history_id: 10,
            redirect_map: HashMap::new(),
            input_value: String::new(),
            preview_label: "Preview".to_string(),
            captcha_url: "https://challenges.cloudflare.com/turnstile".to_string(),
            captcha_text: "Verify you are human".to_string(),
            occluded_bids: HashSet::new(),
            focused_bid: None,
            last_mouse_down: None,
            clicked_count: 0,
            pressed_keys: Vec::new(),
            frame_tree_error: None,
        }
    }

    fn target_for_session_mut(&mut self, sid: Option<&str>) -> Option<&mut MockTarget> {
        let tid = sid.and_then(|s| self.session_to_target.get(s)).cloned()?;
        self.targets.iter_mut().find(|t| t.target_id == tid)
    }

    fn target_for_session(&self, sid: Option<&str>) -> Option<&MockTarget> {
        let tid = sid.and_then(|s| self.session_to_target.get(s))?;
        self.targets.iter().find(|t| t.target_id == *tid)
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
        let (event_tx, _) = broadcast::channel::<Value>(128);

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

                                let (resp_payload, extra_events) = handle_cdp_call(&conn_state, session_id, &method, &params);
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

fn assert_no_forbidden_cdp_calls(mock: &MockCdpServer) {
    let recorded = mock.recorded_methods();
    assert!(
        !recorded
            .iter()
            .any(|(_, m, _)| m.starts_with("Runtime.")
                || m == "Page.addScriptToEvaluateOnNewDocument"),
        "forbidden CDP method recorded: {recorded:?}"
    );
}

fn captcha_session_id_for_target(target_id: &str) -> String {
    format!("sess-captcha-{target_id}")
}

fn captcha_frame_id_for_target(target_id: &str) -> String {
    format!("frame-captcha-{target_id}")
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

    if method == "Page.getFrameTree" {
        if let Some(msg) = st.frame_tree_error.clone() {
            return (Err(json!({ "code": -32000, "message": msg })), events);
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
            st.targets
                .push(MockTarget::new(tid.clone(), url, "New Tab".to_string()));
            json!({ "targetId": tid })
        }
        "Target.closeTarget" => {
            let tid = params.get("targetId").and_then(Value::as_str).unwrap_or("");
            let before = st.targets.len();
            st.targets.retain(|t| t.target_id != tid);
            st.session_to_target.retain(|_, v| v != tid);
            json!({ "success": st.targets.len() < before })
        }
        "Target.attachToTarget" => {
            let tid = params
                .get("targetId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let sid = format!("sess-{tid}");
            st.session_to_target.insert(sid.clone(), tid);
            json!({ "sessionId": sid })
        }
        "Target.detachFromTarget" => {
            if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
                st.session_to_target.remove(sid);
            }
            json!({})
        }
        "Target.setAutoAttach" => {
            if let Some(sid) = session_id.clone() {
                let captcha_info = st.target_for_session(Some(&sid)).and_then(|t| {
                    t.captcha_oopif
                        .then(|| (t.target_id.clone(), st.captcha_url.clone()))
                });
                if let Some((tid, captcha_url)) = captcha_info {
                    events.push(json!({
                        "method": "Target.attachedToTarget",
                        "sessionId": sid,
                        "params": {
                            "sessionId": captcha_session_id_for_target(&tid),
                            "targetInfo": {
                                "targetId": captcha_frame_id_for_target(&tid),
                                "type": "iframe",
                                "url": captcha_url,
                            }
                        }
                    }));
                }
            }
            json!({})
        }
        "Target.setDiscoverTargets"
        | "Page.enable"
        | "DOM.enable"
        | "Accessibility.enable"
        | "Emulation.setAutomationOverride"
        | "Input.insertText"
        | "Browser.close" => json!({}),
        "Page.getFrameTree" => {
            let (url, child_frames) = if let Some(t) = st.target_for_session(session_id.as_deref())
            {
                let children = if t.captcha_oopif {
                    vec![json!({
                        "frame": {
                            "id": captcha_frame_id_for_target(&t.target_id),
                            "url": st.captcha_url,
                        },
                        "childFrames": []
                    })]
                } else {
                    vec![]
                };
                (t.url.clone(), children)
            } else {
                ("about:blank".to_string(), vec![])
            };
            json!({
                "frameTree": {
                    "frame": {
                        "id": "frame-main",
                        "url": url,
                    },
                    "childFrames": child_frames
                }
            })
        }
        "Page.getLayoutMetrics" => json!({
            "cssVisualViewport": {
                "clientWidth": 800.0,
                "clientHeight": 600.0,
            }
        }),
        "Page.getNavigationHistory" => {
            if let Some(t) = st.target_for_session(session_id.as_deref()) {
                let entries: Vec<Value> = t
                    .history
                    .iter()
                    .map(|(id, url, title)| json!({ "id": id, "url": url, "title": title }))
                    .collect();
                json!({
                    "currentIndex": t.history_index,
                    "entries": entries,
                })
            } else {
                json!({
                    "currentIndex": 0,
                    "entries": [{ "id": 1, "url": "about:blank", "title": "Blank" }]
                })
            }
        }
        "Page.navigate" => {
            let requested_url = params
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("about:blank")
                .to_string();
            let final_url = st
                .redirect_map
                .get(&requested_url)
                .cloned()
                .unwrap_or(requested_url);
            let hist_id = st.next_history_id;
            st.next_history_id += 1;
            let captcha_event = if let Some(t) = st.target_for_session_mut(session_id.as_deref()) {
                t.url = final_url.clone();
                t.title = "Mock App".to_string();
                if t.history_index + 1 < t.history.len() {
                    t.history.truncate(t.history_index + 1);
                }
                t.history
                    .push((hist_id, final_url.clone(), "Mock App".to_string()));
                t.history_index = t.history.len() - 1;
                t.captcha_oopif.then(|| t.target_id.clone())
            } else {
                None
            };
            if let Some(sid) = session_id.clone() {
                events.push(json!({
                    "method": "Page.frameNavigated",
                    "sessionId": sid,
                    "params": {
                        "frame": { "id": "frame-main", "url": final_url }
                    }
                }));
                if let Some(tid) = captcha_event {
                    events.push(json!({
                        "method": "Target.attachedToTarget",
                        "sessionId": sid,
                        "params": {
                            "sessionId": captcha_session_id_for_target(&tid),
                            "targetInfo": {
                                "targetId": captcha_frame_id_for_target(&tid),
                                "type": "iframe",
                                "url": st.captcha_url,
                            }
                        }
                    }));
                }
                events.push(json!({
                    "method": "Page.loadEventFired",
                    "sessionId": sid,
                    "params": { "timestamp": 1.0 }
                }));
            }
            json!({ "frameId": "frame-main", "loaderId": format!("loader-{hist_id}") })
        }
        "Page.navigateToHistoryEntry" => {
            let entry_id = params.get("entryId").and_then(Value::as_i64).unwrap_or(-1);
            let navigated = if let Some(t) = st.target_for_session_mut(session_id.as_deref()) {
                if let Some(idx) = t.history.iter().position(|(id, _, _)| *id == entry_id) {
                    t.history_index = idx;
                    let (_, url, title) = t.history[idx].clone();
                    t.url = url.clone();
                    t.title = title;
                    Some(url)
                } else {
                    None
                }
            } else {
                None
            };
            if let (Some(sid), Some(url)) = (session_id.clone(), navigated) {
                events.push(json!({
                    "method": "Page.frameNavigated",
                    "sessionId": sid,
                    "params": {
                        "frame": { "id": "frame-main", "url": url }
                    }
                }));
                events.push(json!({
                    "method": "Page.loadEventFired",
                    "sessionId": sid,
                    "params": { "timestamp": 2.0 }
                }));
            }
            json!({})
        }
        "Accessibility.getFullAXTree" => {
            let is_captcha_session = session_id
                .as_deref()
                .is_some_and(|s| s.starts_with("sess-captcha-"));
            if is_captcha_session {
                let tid = session_id
                    .as_deref()
                    .and_then(|s| s.strip_prefix("sess-captcha-"))
                    .unwrap_or("owned-1");
                json!({
                    "nodes": [
                        {
                            "nodeId": "c1",
                            "ignored": false,
                            "role": { "value": "RootWebArea" },
                            "childIds": ["c2"]
                        },
                        {
                            "nodeId": "c2",
                            "ignored": false,
                            "role": { "value": "StaticText" },
                            "name": { "value": st.captcha_text },
                            "frameId": captcha_frame_id_for_target(tid),
                            "childIds": []
                        }
                    ]
                })
            } else {
                let has_captcha = st
                    .target_for_session(session_id.as_deref())
                    .is_some_and(|t| t.captcha_oopif);
                let mut root_children =
                    vec!["h1", "in1", "btn_preview", "btn_generate", "btn_submit"];
                if has_captcha {
                    root_children.push("if_captcha");
                }
                let focused_prop = |bid: i64| -> Value {
                    if st.focused_bid == Some(bid) {
                        json!([{ "name": "focused", "value": { "value": true } }])
                    } else {
                        json!([])
                    }
                };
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
                        "name": { "value": "Workspace" },
                        "childIds": []
                    }),
                    json!({
                        "nodeId": "in1",
                        "ignored": false,
                        "role": { "value": "textbox" },
                        "name": { "value": "Password" },
                        "value": { "value": st.input_value },
                        "properties": focused_prop(101),
                        "backendDOMNodeId": 101,
                        "frameId": "frame-main",
                        "childIds": []
                    }),
                    json!({
                        "nodeId": "btn_preview",
                        "ignored": false,
                        "role": { "value": "button" },
                        "name": { "value": st.preview_label },
                        "properties": focused_prop(102),
                        "backendDOMNodeId": 102,
                        "frameId": "frame-main",
                        "childIds": []
                    }),
                    json!({
                        "nodeId": "btn_generate",
                        "ignored": false,
                        "role": { "value": "button" },
                        "name": { "value": "Generate" },
                        "properties": focused_prop(103),
                        "backendDOMNodeId": 103,
                        "frameId": "frame-main",
                        "childIds": []
                    }),
                    json!({
                        "nodeId": "btn_submit",
                        "ignored": false,
                        "role": { "value": "button" },
                        "name": { "value": "Submit" },
                        "properties": focused_prop(104),
                        "backendDOMNodeId": 104,
                        "frameId": "frame-main",
                        "childIds": []
                    }),
                ];
                if has_captcha {
                    nodes.push(json!({
                        "nodeId": "if_captcha",
                        "ignored": false,
                        "role": { "value": "iframe" },
                        "name": { "value": "Security Verification" },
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
                101 => (20.0, 140.0, 140.0, 30.0),
                102 => (180.0, 140.0, 90.0, 30.0),
                103 => (290.0, 140.0, 90.0, 30.0),
                104 => (400.0, 140.0, 80.0, 30.0),
                150 => (20.0, 220.0, 280.0, 100.0),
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
            let raw_bid = if (20..=160).contains(&x) && (140..=170).contains(&y) {
                101
            } else if (180..=270).contains(&x) && (140..=170).contains(&y) {
                102
            } else if (290..=380).contains(&x) && (140..=170).contains(&y) {
                103
            } else if (400..=480).contains(&x) && (140..=170).contains(&y) {
                104
            } else if (20..=300).contains(&x) && (220..=320).contains(&y) {
                150
            } else {
                999
            };
            let bid = if st.occluded_bids.contains(&raw_bid) {
                999
            } else {
                raw_bid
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
                        "password",
                        "id",
                        "pw-field",
                        "value",
                        st.input_value.as_str(),
                    ],
                ),
                102 => (1002, "button", vec!["id", "preview-btn"]),
                103 => (1003, "button", vec!["id", "generate-btn"]),
                104 => (1004, "button", vec!["id", "submit-btn"]),
                _ => (9000, "div", vec!["id", "overlay"]),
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
                    "password".to_string(),
                    "id".to_string(),
                    "pw-field".to_string(),
                    "value".to_string(),
                    st.input_value.clone(),
                ],
                1002 => vec!["id".to_string(), "preview-btn".to_string()],
                1003 => vec!["id".to_string(), "generate-btn".to_string()],
                1004 => vec!["id".to_string(), "submit-btn".to_string()],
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
                if (20.0..=160.0).contains(&x) && (140.0..=170.0).contains(&y) {
                    st.focused_bid = Some(101);
                } else if (180.0..=270.0).contains(&x) && (140.0..=170.0).contains(&y) {
                    st.focused_bid = Some(102);
                    st.clicked_count += 1;
                } else if (290.0..=380.0).contains(&x) && (140.0..=170.0).contains(&y) {
                    st.focused_bid = Some(103);
                    st.clicked_count += 1;
                } else if (400.0..=480.0).contains(&x) && (140.0..=170.0).contains(&y) {
                    st.focused_bid = Some(104);
                    st.clicked_count += 1;
                }
            }
            json!({})
        }
        "Input.dispatchKeyEvent" => {
            let ev_type = params.get("type").and_then(Value::as_str).unwrap_or("");
            let key = params.get("key").and_then(Value::as_str).unwrap_or("");
            let mods = params.get("modifiers").and_then(Value::as_i64).unwrap_or(0);
            if ev_type == "rawKeyDown" && !key.is_empty() {
                st.pressed_keys.push(key.to_string());
            }
            let focused_input = st
                .last_mouse_down
                .is_some_and(|(x, y)| (20.0..=160.0).contains(&x) && (140.0..=170.0).contains(&y));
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

fn start_opts(session: SessionId, ws_url: &str, preset: Option<&str>) -> DaemonStartOpts {
    DaemonStartOpts {
        session,
        connection_mode: ConnectionMode::Cdp(ws_url.to_string()),
        explicit_pace: None,
        seed: Some(42),
        chrome_path: None,
        connect_timeout_ms: 5000,
        idle_timeout_secs: 60,
        preset: preset.map(str::to_string),
        project_presets_dir: None,
        exploring: false,
    }
}

async fn wait_for_daemon_ready(home: &Path, session: &SessionId) {
    for _ in 0..100 {
        if send_once(
            home,
            session,
            &IpcRequest::new(DaemonCommand::Status),
            Duration::from_secs(2),
        )
        .await
        .is_ok()
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("daemon {} did not become ready in time", session.as_str());
}

fn extract_ref(snapshot_text: &str, label: &str) -> String {
    snapshot_text
        .lines()
        .find(|line| line.contains(label))
        .and_then(|line| {
            let start = line.rfind("[@e")?;
            let end = line[start..].find(']')? + start;
            Some(line[start + 1..end].to_string())
        })
        .unwrap_or_else(|| panic!("ref for {label:?} not found in snapshot:\n{snapshot_text}"))
}

#[tokio::test]
async fn test_auto_attach_open_guide_hint_and_2b_broken_preset_warning() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("p-auto", true);
    let mock = MockCdpServer::start().await;

    write_preset_files(
        &env.home_dir,
        "alpha-app",
        r#"
schema_version = 1
name = "alpha-app"
description = "Alpha app"
domains = ["alpha.example.com"]
default_pace = "careful"
"#,
        Some("# Alpha App Guide\n"),
    );
    write_preset_files(
        &env.home_dir,
        "broken-site",
        "schema_version = 99\nname = \"broken-site\"\nnot valid = [",
        None,
    );

    let session = SessionId::parse("auto-attach").unwrap();
    let handle = tokio::spawn(run_daemon(start_opts(session.clone(), &mock.ws_url, None)));
    wait_for_daemon_ready(&env.home_dir, &session).await;

    let open_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Open {
            url: "https://alpha.example.com/dashboard".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(open_resp.ok, "open failed: {:?}", open_resp.error);
    assert_eq!(open_resp.meta.preset.as_deref(), Some("alpha-app"));
    assert_eq!(open_resp.meta.preset_binding, Some(PresetBinding::Auto));
    assert_eq!(open_resp.meta.pace, PacePreset::Careful);
    assert_eq!(open_resp.meta.preset_guide_hint, Some(true));
    assert!(
        open_resp
            .meta
            .warnings
            .iter()
            .any(|w| w.preset == "broken-site"),
        "expected warning for unrelated broken preset, got {:?}",
        open_resp.meta.warnings
    );

    let status_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Status),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(status_resp.ok);
    assert_eq!(status_resp.meta.preset_guide_hint, None);

    let close_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);
    handle.await.unwrap().unwrap();

    // Add a second matching preset for alpha.example.com -> PresetAmbiguous.
    write_preset_files(
        &env.home_dir,
        "beta-app",
        r#"
schema_version = 1
name = "beta-app"
description = "Second matching app"
domains = ["alpha.example.com"]
"#,
        Some("# Beta App Guide\n"),
    );

    let session2 = SessionId::parse("auto-ambig").unwrap();
    let handle2 = tokio::spawn(run_daemon(start_opts(session2.clone(), &mock.ws_url, None)));
    wait_for_daemon_ready(&env.home_dir, &session2).await;

    let ambig_resp = send_once(
        &env.home_dir,
        &session2,
        &IpcRequest::new(DaemonCommand::Open {
            url: "https://alpha.example.com/dashboard".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!ambig_resp.ok);
    let err = ambig_resp.error.unwrap();
    assert_eq!(err.code, ErrorCode::PresetAmbiguous);
    assert_eq!(err.exit_code(), 2);

    let close_resp2 = send_once(
        &env.home_dir,
        &session2,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp2.ok);
    handle2.await.unwrap().unwrap();

    assert_no_forbidden_cdp_calls(&mock);
}

#[tokio::test]
async fn test_explicit_preset_mismatch_late_bind_and_pace_precedence() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("p-pace", true);
    let mock = MockCdpServer::start().await;

    write_preset_files(
        &env.home_dir,
        "gamma-app",
        r#"
schema_version = 1
name = "gamma-app"
domains = ["gamma.example.com"]
default_pace = "brisk"
"#,
        Some("# Gamma Guide\n"),
    );
    write_preset_files(
        &env.home_dir,
        "other-app",
        r#"
schema_version = 1
name = "other-app"
domains = ["other.example.com"]
"#,
        Some("# Other Guide\n"),
    );

    let session = SessionId::parse("late-bind").unwrap();
    let handle = tokio::spawn(run_daemon(start_opts(session.clone(), &mock.ws_url, None)));
    wait_for_daemon_ready(&env.home_dir, &session).await;

    // Late-bind explicit preset onto an unbound session.
    let mut bind_req = IpcRequest::new(DaemonCommand::Open {
        url: "https://gamma.example.com/studio".to_string(),
    });
    bind_req.preset = Some("gamma-app".to_string());
    let bind_resp = send_once(&env.home_dir, &session, &bind_req, Duration::from_secs(5))
        .await
        .unwrap();
    assert!(bind_resp.ok, "late bind failed: {:?}", bind_resp.error);
    assert_eq!(bind_resp.meta.preset.as_deref(), Some("gamma-app"));
    assert_eq!(bind_resp.meta.preset_binding, Some(PresetBinding::Explicit));
    assert_eq!(bind_resp.meta.preset_guide_hint, Some(true));
    assert_eq!(
        bind_resp.meta.pace,
        PacePreset::Brisk,
        "preset default_pace must apply before --explore/--pace"
    );

    // Explicit --preset mismatch rejects with SessionConfigMismatch (exit 2).
    let mut mismatch_req = IpcRequest::new(DaemonCommand::Status);
    mismatch_req.preset = Some("other-app".to_string());
    let mismatch_resp = send_once(
        &env.home_dir,
        &session,
        &mismatch_req,
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!mismatch_resp.ok);
    let err = mismatch_resp.error.unwrap();
    assert_eq!(err.code, ErrorCode::SessionConfigMismatch);
    assert_eq!(err.exit_code(), 2);

    // --explore overrides preset.default_pace (brisk) -> careful.
    let mut explore_req = IpcRequest::new(DaemonCommand::Status);
    explore_req.explore = true;
    let explore_resp = send_once(
        &env.home_dir,
        &session,
        &explore_req,
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(explore_resp.ok);
    assert_eq!(explore_resp.meta.exploring, Some(true));
    assert_eq!(
        explore_resp.meta.pace,
        PacePreset::Careful,
        "--explore must override preset default_pace=brisk with careful"
    );

    // Explicit --pace overrides both --explore (careful) and default_pace.
    let mut pace_req = IpcRequest::new(DaemonCommand::Status);
    pace_req.pace = Some(PacePreset::Natural);
    let pace_resp = send_once(&env.home_dir, &session, &pace_req, Duration::from_secs(5))
        .await
        .unwrap();
    assert!(pace_resp.ok);
    assert_eq!(pace_resp.meta.exploring, Some(true));
    assert_eq!(
        pace_resp.meta.pace,
        PacePreset::Natural,
        "explicit --pace must override --explore careful"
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
    handle.await.unwrap().unwrap();

    assert_no_forbidden_cdp_calls(&mock);
}

#[tokio::test]
async fn test_blocked_nav_tab_new_no_orphan_and_history_precheck() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("p-nav", true);
    let mock = MockCdpServer::start().await;

    write_preset_files(
        &env.home_dir,
        "scoped-app",
        r#"
schema_version = 1
name = "scoped-app"
domains = ["scoped.example.com"]

[access]
allow_domains = ["scoped.example.com"]
deny_urls = ["scoped.example.com/admin/delete*"]
"#,
        Some("# Scoped App\n"),
    );

    let session = SessionId::parse("nav-block").unwrap();
    let handle = tokio::spawn(run_daemon(start_opts(
        session.clone(),
        &mock.ws_url,
        Some("scoped-app"),
    )));
    wait_for_daemon_ready(&env.home_dir, &session).await;

    let ok_open = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Open {
            url: "https://scoped.example.com/home".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(ok_open.ok, "allowed open failed: {:?}", ok_open.error);

    let baseline_len = mock.recorded_methods().len();

    // 1. open outside allow_domains rejects BEFORE Page.navigate.
    let blocked_open = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Open {
            url: "https://evil.example.org/phish".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!blocked_open.ok);
    assert_eq!(blocked_open.error.unwrap().code, ErrorCode::PresetBlocked);

    // 2. tab new <blocked_url> rejects BEFORE Target.createTarget (zero orphan tabs).
    let blocked_tab = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::TabNew {
            url: Some("https://evil.example.org/orphan".to_string()),
            focus: false,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!blocked_tab.ok);
    assert_eq!(blocked_tab.error.unwrap().code, ErrorCode::PresetBlocked);

    let tabs_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::TabList),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(tabs_resp.ok);
    let owned_tabs = tabs_resp.data.unwrap()["tabs"].as_array().unwrap().clone();
    assert_eq!(
        owned_tabs.len(),
        1,
        "blocked tab new must leave no orphan tab"
    );

    let meta = read_meta(&env.home_dir, &session).unwrap();
    assert_eq!(meta.owned_targets.len(), 1);

    // 3. back to a denied history URL pre-rejects BEFORE Page.navigateToHistoryEntry.
    {
        let mut st = mock.state.lock().unwrap();
        let target = st
            .targets
            .iter_mut()
            .find(|t| t.target_id == "owned-1")
            .unwrap();
        target.history = vec![
            (
                100,
                "https://scoped.example.com/admin/delete?confirm=1".to_string(),
                "Delete".to_string(),
            ),
            (
                101,
                "https://scoped.example.com/home".to_string(),
                "Home".to_string(),
            ),
        ];
        target.history_index = 1;
        target.url = "https://scoped.example.com/home".to_string();
    }

    let blocked_back = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Back),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!blocked_back.ok);
    assert_eq!(blocked_back.error.unwrap().code, ErrorCode::PresetBlocked);

    let after = mock.recorded_methods()[baseline_len..].to_vec();
    assert!(
        !after.iter().any(|(_, m, _)| m == "Page.navigate"),
        "blocked open must not call Page.navigate: {after:?}"
    );
    assert!(
        !after.iter().any(|(_, m, _)| m == "Target.createTarget"),
        "blocked tab new must not call Target.createTarget: {after:?}"
    );
    assert!(
        !after
            .iter()
            .any(|(_, m, _)| m == "Page.navigateToHistoryEntry"),
        "blocked back must not call Page.navigateToHistoryEntry: {after:?}"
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
    handle.await.unwrap().unwrap();

    assert_no_forbidden_cdp_calls(&mock);
}

#[tokio::test]
async fn test_oopif_captcha_handoff_gates_tabs_wait_restart_and_verified_resume() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("p-handoff", true);
    let mock = MockCdpServer::start().await;

    write_preset_files(
        &env.home_dir,
        "gated-app",
        r#"
schema_version = 1
name = "gated-app"
domains = ["gated.example.com"]
default_pace = "careful"

[access]
allow_domains = ["gated.example.com", "challenges.cloudflare.com"]
handoff_urls = ["challenges.cloudflare.com/*"]
handoff_text_patterns = ["verify you are human"]
"#,
        Some("# Gated App\n"),
    );

    let session = SessionId::parse("handoff-e2e").unwrap();
    let opts = start_opts(session.clone(), &mock.ws_url, Some("gated-app"));
    let handle = tokio::spawn(run_daemon(opts.clone()));
    wait_for_daemon_ready(&env.home_dir, &session).await;

    let open1 = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Open {
            url: "https://gated.example.com/home".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(open1.ok, "open1 failed: {:?}", open1.error);

    let tab2 = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::TabNew {
            url: Some("https://gated.example.com/other".to_string()),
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

    let back_to_tab1 = send_once(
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
    assert!(back_to_tab1.ok);

    let snap_before = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Snapshot {
            interactive_only: true,
            delta: false,
            max_depth: None,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(snap_before.ok);
    let submit_ref = extract_ref(
        snap_before.data.unwrap()["text"].as_str().unwrap(),
        "Submit",
    );

    // Inject active OOPIF CAPTCHA iframe on owned-1 and wait until the daemon initializes it.
    let captcha_sid = captcha_session_id_for_target("owned-1");
    let attach_mark = mock.recorded_methods().len();
    {
        let mut st = mock.state.lock().unwrap();
        st.targets
            .iter_mut()
            .find(|t| t.target_id == "owned-1")
            .unwrap()
            .captcha_oopif = true;
    }
    mock.emit_event(json!({
        "method": "Target.attachedToTarget",
        "sessionId": "sess-owned-1",
        "params": {
            "sessionId": captcha_sid,
            "targetInfo": {
                "targetId": captcha_frame_id_for_target("owned-1"),
                "type": "iframe",
                "url": "https://challenges.cloudflare.com/turnstile",
            }
        }
    }));
    let attach_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let status_poll = send_once(
            &env.home_dir,
            &session,
            &IpcRequest::new(DaemonCommand::Status),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert!(
            status_poll.ok,
            "status poll during attach failed: {:?}",
            status_poll.error
        );
        let initialized = mock.recorded_methods()[attach_mark..]
            .iter()
            .any(|(sid, method, _)| {
                sid.as_deref() == Some(captcha_sid.as_str()) && method == "Accessibility.enable"
            });
        if initialized {
            break;
        }
        assert!(
            Instant::now() < attach_deadline,
            "daemon did not ingest Target.attachedToTarget and initialize {captcha_sid} within 2s"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // 1. wait --text aborts immediately with HandoffRequired.
    let t0 = Instant::now();
    let wait_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Wait {
            ms: None,
            text: Some("Never Appears".to_string()),
            timeout_ms: Some(5000),
        }),
        Duration::from_secs(6),
    )
    .await
    .unwrap();
    assert!(!wait_resp.ok);
    assert_eq!(wait_resp.error.unwrap().code, ErrorCode::HandoffRequired);
    assert!(
        t0.elapsed() < Duration::from_millis(1500),
        "wait --text must abort immediately on CAPTCHA, took {:?}",
        t0.elapsed()
    );

    // 2. tab use / tab close / click blocked while handoff_pending is active.
    let blocked_use = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::TabUse {
            target: tab2_id.clone(),
            focus: false,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!blocked_use.ok);
    assert_eq!(blocked_use.error.unwrap().code, ErrorCode::HandoffRequired);

    let blocked_close = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::TabClose {
            target_id: Some(tab2_id.clone()),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!blocked_close.ok);
    assert_eq!(
        blocked_close.error.unwrap().code,
        ErrorCode::HandoffRequired
    );

    let blocked_click = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Click {
            ref_id: submit_ref.clone(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!blocked_click.ok);
    assert_eq!(
        blocked_click.error.unwrap().code,
        ErrorCode::HandoffRequired
    );

    // 3. Blocked command with req.explore=true and req.pace=Some(Brisk) MUST NOT mutate state or create journal.
    let mut mutating_req = IpcRequest::new(DaemonCommand::Open {
        url: "https://gated.example.com/next".to_string(),
    });
    mutating_req.explore = true;
    mutating_req.pace = Some(PacePreset::Brisk);
    let mutating_resp = send_once(
        &env.home_dir,
        &session,
        &mutating_req,
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!mutating_resp.ok);
    assert_eq!(
        mutating_resp.error.unwrap().code,
        ErrorCode::HandoffRequired
    );
    assert_eq!(mutating_resp.meta.exploring, None);
    assert_eq!(mutating_resp.meta.pace, PacePreset::Careful);
    assert!(
        !explore_journal_path(&env.home_dir, &session).exists(),
        "blocked command during handoff must not create explore journal"
    );
    let meta_during = read_meta(&env.home_dir, &session).unwrap();
    assert!(!meta_during.exploring);
    assert_eq!(meta_during.pace, PacePreset::Careful);
    assert_eq!(meta_during.explicit_pace, None);

    // 4. snapshot still succeeds with handoff_required: true, and MUST NOT apply --explore / --pace.
    let mut snap_during_req = IpcRequest::new(DaemonCommand::Snapshot {
        interactive_only: true,
        delta: false,
        max_depth: None,
    });
    snap_during_req.explore = true;
    snap_during_req.pace = Some(PacePreset::Brisk);
    let snap_during = send_once(
        &env.home_dir,
        &session,
        &snap_during_req,
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(snap_during.ok, "snapshot must stay allowed during handoff");
    assert_eq!(snap_during.meta.handoff_required, Some(true));
    assert_eq!(snap_during.meta.exploring, None);
    assert_eq!(snap_during.meta.pace, PacePreset::Careful);
    assert!(
        !explore_journal_path(&env.home_dir, &session).exists(),
        "inspection command during handoff must not create explore journal"
    );
    let meta_after_snap = read_meta(&env.home_dir, &session).unwrap();
    assert!(!meta_after_snap.exploring);
    assert_eq!(meta_after_snap.pace, PacePreset::Careful);
    assert_eq!(meta_after_snap.explicit_pace, None);

    // 5. Persist handoff across Shutdown { retain_target: true } + daemon restart.
    let shut_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Shutdown {
            retain_target: true,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(shut_resp.ok);
    handle.await.unwrap().unwrap();

    let saved_meta = std::fs::read_to_string(meta_path(&env.home_dir, &session)).unwrap();
    let saved_val: Value = serde_json::from_str(&saved_meta).unwrap();
    assert!(
        saved_val["handoff_pending"].is_object(),
        "handoff_pending must persist in daemon.meta.json: {saved_val}"
    );

    let handle2 = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(&env.home_dir, &session).await;

    let status_after_restart = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Status),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(status_after_restart.ok);
    assert_eq!(status_after_restart.meta.handoff_required, Some(true));
    assert!(status_after_restart.data.unwrap()["handoff_pending"].is_object());

    // 6. Premature preset resume refused while OOPIF remains active.
    let premature_resume = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::PresetResume),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!premature_resume.ok);
    assert_eq!(
        premature_resume.error.unwrap().code,
        ErrorCode::HandoffRequired
    );

    // 7. Remove CAPTCHA OOPIF iframe and wait deterministically until daemon drains the detach event.
    {
        let mut st = mock.state.lock().unwrap();
        st.targets
            .iter_mut()
            .find(|t| t.target_id == "owned-1")
            .unwrap()
            .captcha_oopif = false;
    }
    mock.emit_event(json!({
        "method": "Target.detachedFromTarget",
        "sessionId": "sess-owned-1",
        "params": {
            "sessionId": captcha_sid,
        }
    }));
    let detach_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let snap_mark = mock.recorded_methods().len();
        let snap_poll = send_once(
            &env.home_dir,
            &session,
            &IpcRequest::new(DaemonCommand::Snapshot {
                interactive_only: true,
                delta: false,
                max_depth: None,
            }),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert!(
            snap_poll.ok,
            "snapshot poll during detach failed: {:?}",
            snap_poll.error
        );
        let queried_captcha = mock.recorded_methods()[snap_mark..]
            .iter()
            .any(|(sid, _, _)| sid.as_deref() == Some(captcha_sid.as_str()));
        if !queried_captcha {
            break;
        }
        assert!(
            Instant::now() < detach_deadline,
            "daemon did not drain Target.detachedFromTarget for {captcha_sid} within 2s"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let ok_resume = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::PresetResume),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(
        ok_resume.ok,
        "verified resume failed: {:?}",
        ok_resume.error
    );
    assert_eq!(ok_resume.data.unwrap()["resumed"], json!(true));
    assert_eq!(ok_resume.meta.handoff_required, None);

    let snap_after = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Snapshot {
            interactive_only: true,
            delta: false,
            max_depth: None,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(snap_after.ok);
    let submit_ref2 = extract_ref(snap_after.data.unwrap()["text"].as_str().unwrap(), "Submit");

    let click_after = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Click {
            ref_id: submit_ref2,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(
        click_after.ok,
        "click after resume failed: {:?}",
        click_after.error
    );

    // 8. Verify explicit_pace persists across Shutdown { retain_target: true } + restart,
    //    overriding preset default_pace ("careful") even when restart opts leave explicit_pace=None.
    let mut set_pace_req = IpcRequest::new(DaemonCommand::Status);
    set_pace_req.pace = Some(PacePreset::Brisk);
    let set_pace_resp = send_once(
        &env.home_dir,
        &session,
        &set_pace_req,
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(set_pace_resp.ok);
    assert_eq!(set_pace_resp.meta.pace, PacePreset::Brisk);
    assert_eq!(
        read_meta(&env.home_dir, &session).unwrap().explicit_pace,
        Some(PacePreset::Brisk)
    );

    let shut_resp2 = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Shutdown {
            retain_target: true,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(shut_resp2.ok);
    handle2.await.unwrap().unwrap();

    let saved_meta2 = read_meta(&env.home_dir, &session).unwrap();
    assert_eq!(saved_meta2.explicit_pace, Some(PacePreset::Brisk));
    assert_eq!(saved_meta2.pace, PacePreset::Brisk);

    let restart_opts = start_opts(session.clone(), &mock.ws_url, Some("gated-app"));
    assert_eq!(restart_opts.explicit_pace, None);
    let handle3 = tokio::spawn(run_daemon(restart_opts));
    wait_for_daemon_ready(&env.home_dir, &session).await;

    let status_after_pace_restart = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Status),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(status_after_pace_restart.ok);
    assert_eq!(
        status_after_pace_restart.meta.pace,
        PacePreset::Brisk,
        "persisted explicit_pace=brisk must override preset default_pace=careful after restart"
    );
    assert_eq!(
        status_after_pace_restart.data.unwrap()["explicit_pace"],
        json!("brisk")
    );
    assert_eq!(
        read_meta(&env.home_dir, &session).unwrap().explicit_pace,
        Some(PacePreset::Brisk)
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
    handle3.await.unwrap().unwrap();

    assert_no_forbidden_cdp_calls(&mock);
}

#[tokio::test]
async fn test_action_rule_live_ax_mutation_occluded_no_quota_burn_press_and_cross_session_ledger() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("p-rules", true);
    let mock = MockCdpServer::start().await;

    write_preset_files(
        &env.home_dir,
        "media-app",
        r#"
schema_version = 1
name = "media-app"
domains = ["media.example.com"]

[budget]
persist_windows = true

[[action_rules]]
id = "deny-confirm-delete"
commands = ["click", "dblclick"]
match_role = ["button"]
match_name_regex = "(?i)confirm delete"
mode = "deny"
message = "Confirm Delete is blocked"

[[action_rules]]
id = "cooldown-generate-click"
commands = ["click", "dblclick"]
match_role = ["button"]
match_name_regex = "(?i)^generate$"
mode = "cooldown"
min_interval_secs = 60
message = "Generate button on cooldown"

[[action_rules]]
id = "cooldown-generate-press"
commands = ["press"]
match_role = ["button"]
match_name_regex = "(?i)^generate$"
match_key = ["Enter"]
mode = "cooldown"
min_interval_secs = 60
message = "Generate Enter press on cooldown"
"#,
        Some("# Media App\n"),
    );

    let session1 = SessionId::parse("media-one").unwrap();
    let handle1 = tokio::spawn(run_daemon(start_opts(
        session1.clone(),
        &mock.ws_url,
        Some("media-app"),
    )));
    wait_for_daemon_ready(&env.home_dir, &session1).await;

    let open1 = send_once(
        &env.home_dir,
        &session1,
        &IpcRequest::new(DaemonCommand::Open {
            url: "https://media.example.com/studio".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(open1.ok);

    let snap1 = send_once(
        &env.home_dir,
        &session1,
        &IpcRequest::new(DaemonCommand::Snapshot {
            interactive_only: true,
            delta: false,
            max_depth: None,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(snap1.ok);
    let snap_text1 = snap1.data.unwrap()["text"].as_str().unwrap().to_string();
    let preview_ref = extract_ref(&snap_text1, "Preview");
    let generate_ref = extract_ref(&snap_text1, "Generate");

    // 1. Live AX label mutation "Preview" -> "Confirm Delete" triggers PresetBlocked (deny).
    mock.state.lock().unwrap().preview_label = "Confirm Delete".to_string();
    let denied_click = send_once(
        &env.home_dir,
        &session1,
        &IpcRequest::new(DaemonCommand::Click {
            ref_id: preview_ref,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!denied_click.ok);
    assert_eq!(denied_click.error.unwrap().code, ErrorCode::PresetBlocked);

    // 2. Occluded "Generate" returns Occluded WITHOUT burning cooldown quota.
    mock.state.lock().unwrap().occluded_bids.insert(103);
    let occluded_click = send_once(
        &env.home_dir,
        &session1,
        &IpcRequest::new(DaemonCommand::Click {
            ref_id: generate_ref.clone(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!occluded_click.ok);
    assert_eq!(occluded_click.error.unwrap().code, ErrorCode::Occluded);

    let status_after_occluded = send_once(
        &env.home_dir,
        &session1,
        &IpcRequest::new(DaemonCommand::PresetStatus),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(status_after_occluded.ok);
    assert!(
        status_after_occluded.data.unwrap()["usage"]["rule_last_ms"]
            .get("cooldown-generate-click")
            .is_none(),
        "occluded click must NOT burn min_interval_secs cooldown"
    );

    // 3. Un-occluded click succeeds, burns cooldown, and focuses "Generate".
    mock.state.lock().unwrap().occluded_bids.remove(&103);
    let ok_click = send_once(
        &env.home_dir,
        &session1,
        &IpcRequest::new(DaemonCommand::Click {
            ref_id: generate_ref,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(
        ok_click.ok,
        "un-occluded generate click failed: {:?}",
        ok_click.error
    );

    // 4. Second session on the same ConnectionMode hits PresetRateLimited (1A cross-session ledger).
    let session2 = SessionId::parse("media-two").unwrap();
    let handle2 = tokio::spawn(run_daemon(start_opts(
        session2.clone(),
        &mock.ws_url,
        Some("media-app"),
    )));
    wait_for_daemon_ready(&env.home_dir, &session2).await;

    let open2 = send_once(
        &env.home_dir,
        &session2,
        &IpcRequest::new(DaemonCommand::Open {
            url: "https://media.example.com/studio".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(open2.ok);

    let snap2 = send_once(
        &env.home_dir,
        &session2,
        &IpcRequest::new(DaemonCommand::Snapshot {
            interactive_only: true,
            delta: false,
            max_depth: None,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(snap2.ok);
    let generate_ref2 = extract_ref(snap2.data.unwrap()["text"].as_str().unwrap(), "Generate");

    let rate_limited_click = send_once(
        &env.home_dir,
        &session2,
        &IpcRequest::new(DaemonCommand::Click {
            ref_id: generate_ref2,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!rate_limited_click.ok);
    assert_eq!(
        rate_limited_click.error.unwrap().code,
        ErrorCode::PresetRateLimited
    );

    // 5. `press Enter` while focused on "Generate" triggers cooldown and blocks subsequent press.
    mock.state.lock().unwrap().focused_bid = Some(103);
    let first_press = send_once(
        &env.home_dir,
        &session1,
        &IpcRequest::new(DaemonCommand::Press {
            key: "Enter".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(
        first_press.ok,
        "first press Enter failed: {:?}",
        first_press.error
    );

    let second_press = send_once(
        &env.home_dir,
        &session2,
        &IpcRequest::new(DaemonCommand::Press {
            key: "Enter".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!second_press.ok);
    assert_eq!(
        second_press.error.unwrap().code,
        ErrorCode::PresetRateLimited
    );

    for (s, h) in [(session1, handle1), (session2, handle2)] {
        let close_resp = send_once(
            &env.home_dir,
            &s,
            &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert!(close_resp.ok);
        h.await.unwrap().unwrap();
    }

    assert_no_forbidden_cdp_calls(&mock);
}

#[tokio::test]
async fn test_explore_journal_to_draft_privacy_roundtrip() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("p-explore", true);
    let mock = MockCdpServer::start().await;

    let session = SessionId::parse("explore-priv").unwrap();
    let mut opts = start_opts(session.clone(), &mock.ws_url, None);
    opts.exploring = true;
    let handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(&env.home_dir, &session).await;

    let secret_pw = "SuperSecretPassword!999";
    let secret_query = "secret_query_tok";
    let secret_frag = "frag_secret";
    let uuid_seg = "550e8400-e29b-41d4-a716-446655440000";
    let num_seg = "987654";
    let raw_url = format!(
        "https://shop.example.com/items/{uuid_seg}/{num_seg}?token={secret_query}#{secret_frag}"
    );

    let open_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Open { url: raw_url }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(open_resp.ok, "explore open failed: {:?}", open_resp.error);
    assert_eq!(open_resp.meta.exploring, Some(true));
    assert_eq!(open_resp.meta.pace, PacePreset::Careful);

    let snap_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Snapshot {
            interactive_only: true,
            delta: false,
            max_depth: None,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(snap_resp.ok);
    let snap_text = snap_resp.data.unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string();
    let pw_ref = extract_ref(&snap_text, "Password");
    let submit_ref = extract_ref(&snap_text, "Submit");

    let fill_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Fill {
            ref_id: pw_ref,
            text: secret_pw.to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(fill_resp.ok, "explore fill failed: {:?}", fill_resp.error);

    let click_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Click { ref_id: submit_ref }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(
        click_resp.ok,
        "explore click failed: {:?}",
        click_resp.error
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
    handle.await.unwrap().unwrap();

    let journal_path = explore_journal_path(&env.home_dir, &session);
    assert!(journal_path.exists(), "explore journal should exist");

    let presets_root = env.home_dir.join("presets");
    let (files, summary) =
        synthesize_draft_from_journal("shop-draft", &journal_path, &presets_root, false).unwrap();
    assert!(summary.event_count >= 4);

    let raw_journal = std::fs::read_to_string(&journal_path).unwrap();
    let drafted_toml = std::fs::read_to_string(&files.toml_path).unwrap();
    let drafted_guide = std::fs::read_to_string(&files.guide_path).unwrap();

    let report = validate_preset_toml(&drafted_toml, "shop-draft", true);
    assert!(
        report.valid && report.errors.is_empty(),
        "drafted preset.toml failed validation: {report:?}\n{drafted_toml}"
    );
    assert!(drafted_toml.contains("shop.example.com"));
    assert!(drafted_guide.contains("/items/*/*"));

    for (label, content) in [
        ("journal", raw_journal.as_str()),
        ("preset.toml", drafted_toml.as_str()),
        ("guide.md", drafted_guide.as_str()),
    ] {
        for forbidden in [
            secret_pw,
            secret_query,
            secret_frag,
            "?token=",
            uuid_seg,
            num_seg,
        ] {
            assert!(
                !content.contains(forbidden),
                "{label} leaked forbidden token {forbidden:?}:\n{content}"
            );
        }
    }

    assert_no_forbidden_cdp_calls(&mock);
}

#[tokio::test]
async fn test_action_rule_handoff_target_id_provenance_and_fail_closed_signals() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("p-prov", true);
    let mock = MockCdpServer::start().await;

    write_preset_files(
        &env.home_dir,
        "prov-app",
        r#"
schema_version = 1
name = "prov-app"
domains = ["prov.example.com"]

[access]
allow_domains = ["prov.example.com"]
handoff_text_patterns = ["verify you are human"]

[[action_rules]]
id = "confirm-gen"
commands = ["click"]
match_role = ["button"]
match_name_regex = "(?i)^generate$"
mode = "handoff"
message = "Confirm generate manually"
"#,
        Some("# Provenance App\n"),
    );

    let session = SessionId::parse("prov-e2e").unwrap();
    let mut opts = start_opts(session.clone(), &mock.ws_url, Some("prov-app"));
    opts.exploring = true;
    let handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(&env.home_dir, &session).await;

    let open_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Open {
            url: "https://prov.example.com/studio".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(open_resp.ok, "open failed: {:?}", open_resp.error);

    let snap_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Snapshot {
            interactive_only: true,
            delta: false,
            max_depth: None,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(snap_resp.ok);
    let snap_text = snap_resp.data.unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string();
    let generate_ref = extract_ref(&snap_text, "Generate");
    let submit_ref = extract_ref(&snap_text, "Submit");

    // 1. Action-rule handoff must populate non-null target_id in error.details, daemon.meta.json, and PresetStatus.
    let handoff_click = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Click {
            ref_id: generate_ref,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!handoff_click.ok);
    let err = handoff_click.error.unwrap();
    assert_eq!(err.code, ErrorCode::HandoffRequired);
    assert_eq!(err.message, "Confirm generate manually");
    let details = err.details.unwrap();
    assert_eq!(details["trigger_kind"], "action");
    assert_eq!(details["rule_id"], "confirm-gen");
    assert_eq!(details["target_id"], "owned-1");

    let meta_after_action = read_meta(&env.home_dir, &session).unwrap();
    let original_handoff = meta_after_action
        .handoff_pending
        .expect("handoff_pending should be persisted");
    assert_eq!(original_handoff.target_id.as_deref(), Some("owned-1"));
    assert_eq!(original_handoff.rule_id.as_deref(), Some("confirm-gen"));

    let preset_status = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::PresetStatus),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(preset_status.ok);
    assert_eq!(
        preset_status.data.unwrap()["handoff_pending"]["target_id"],
        "owned-1"
    );

    // 2. Subsequent snapshot on a page containing a handoff text trigger must preserve Action provenance
    //    and must not re-record a second signal event.
    let captcha_sid = captcha_session_id_for_target("owned-1");
    let attach_mark = mock.recorded_methods().len();
    {
        let mut st = mock.state.lock().unwrap();
        st.targets
            .iter_mut()
            .find(|t| t.target_id == "owned-1")
            .unwrap()
            .captcha_oopif = true;
    }
    mock.emit_event(json!({
        "method": "Target.attachedToTarget",
        "sessionId": "sess-owned-1",
        "params": {
            "sessionId": captcha_sid,
            "targetInfo": {
                "targetId": captcha_frame_id_for_target("owned-1"),
                "type": "iframe",
                "url": "https://prov.example.com/verify-frame",
            }
        }
    }));
    let attach_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let status_poll = send_once(
            &env.home_dir,
            &session,
            &IpcRequest::new(DaemonCommand::Status),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert!(status_poll.ok);
        let initialized = mock.recorded_methods()[attach_mark..]
            .iter()
            .any(|(sid, method, _)| {
                sid.as_deref() == Some(captcha_sid.as_str()) && method == "Accessibility.enable"
            });
        if initialized {
            break;
        }
        assert!(
            Instant::now() < attach_deadline,
            "daemon did not initialize {captcha_sid} within 2s"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let snap_during = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Snapshot {
            interactive_only: true,
            delta: false,
            max_depth: None,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(snap_during.ok);
    assert_eq!(snap_during.meta.handoff_required, Some(true));

    let meta_after_snap = read_meta(&env.home_dir, &session).unwrap();
    assert_eq!(
        meta_after_snap.handoff_pending,
        Some(original_handoff.clone())
    );
    let journal_raw =
        std::fs::read_to_string(explore_journal_path(&env.home_dir, &session)).unwrap();
    let signal_lines = journal_raw
        .lines()
        .filter(|line| line.contains("\"handoff:"))
        .count();
    assert_eq!(
        signal_lines, 1,
        "snapshot during handoff must not append a duplicate signal:\n{journal_raw}"
    );

    // Clear the mock iframe and resume so we can verify fail-closed signal collection errors.
    {
        let mut st = mock.state.lock().unwrap();
        st.targets
            .iter_mut()
            .find(|t| t.target_id == "owned-1")
            .unwrap()
            .captcha_oopif = false;
    }
    mock.emit_event(json!({
        "method": "Target.detachedFromTarget",
        "sessionId": "sess-owned-1",
        "params": { "sessionId": captcha_sid }
    }));
    let detach_deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let snap_mark = mock.recorded_methods().len();
        let snap_poll = send_once(
            &env.home_dir,
            &session,
            &IpcRequest::new(DaemonCommand::Snapshot {
                interactive_only: true,
                delta: false,
                max_depth: None,
            }),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        assert!(snap_poll.ok);
        let queried = mock.recorded_methods()[snap_mark..]
            .iter()
            .any(|(sid, _, _)| sid.as_deref() == Some(captcha_sid.as_str()));
        if !queried {
            break;
        }
        assert!(
            Instant::now() < detach_deadline,
            "daemon did not detach {captcha_sid} within 2s"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let ok_resume = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::PresetResume),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(ok_resume.ok, "resume failed: {:?}", ok_resume.error);

    // 3. Non-session-gone Page.getFrameTree error must fail closed in pre-write and post-nav checks.
    mock.state.lock().unwrap().frame_tree_error =
        Some("mock internal frame tree error".to_string());

    let click_err = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Click { ref_id: submit_ref }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!click_err.ok, "pre-write handoff check must fail closed");
    assert_eq!(click_err.error.unwrap().code, ErrorCode::CdpError);
    assert_eq!(mock.state.lock().unwrap().clicked_count, 0);

    let open_err = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Open {
            url: "https://prov.example.com/next".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!open_err.ok, "post-nav handoff check must fail closed");
    assert_eq!(open_err.error.unwrap().code, ErrorCode::CdpError);

    mock.state.lock().unwrap().frame_tree_error = None;
    let close_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);
    handle.await.unwrap().unwrap();

    assert_no_forbidden_cdp_calls(&mock);
}

#[tokio::test]
async fn test_explore_capture_auto_enables_preserves_refs_and_tracks_delta() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("p-cap", true);
    let mock = MockCdpServer::start().await;

    let session = SessionId::parse("cap-e2e").unwrap();
    let opts = start_opts(session.clone(), &mock.ws_url, None);
    let handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(&env.home_dir, &session).await;

    let open_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Open {
            url: "https://cap.example.com/studio".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(open_resp.ok);

    let snap_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Snapshot {
            interactive_only: true,
            delta: false,
            max_depth: None,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(snap_resp.ok);
    let snap_text = snap_resp.data.unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string();
    let preview_ref = extract_ref(&snap_text, "Preview");

    let cap1 = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::ExploreCapture {
            note: Some("Initial view".to_string()),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(cap1.ok, "capture 1 failed: {:?}", cap1.error);
    let cap1_data = cap1.data.unwrap();
    assert_eq!(cap1_data["exploring"], true);
    assert_eq!(cap1_data["host"], "cap.example.com");
    assert_eq!(cap1_data["path_pattern"], "/studio");
    assert_eq!(cap1_data["note"], "Initial view");

    mock.state.lock().unwrap().preview_label = "Export Report".to_string();
    let cap2 = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::ExploreCapture {
            note: Some("After label change".to_string()),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(cap2.ok);
    let cap2_data = cap2.data.unwrap();
    let added = cap2_data["delta_added"].as_array().unwrap();
    let removed = cap2_data["delta_removed"].as_array().unwrap();
    assert!(
        added
            .iter()
            .any(|v| v.as_str().unwrap_or("").contains("Export Report")),
        "expected Export Report in delta_added: {added:?}"
    );
    assert!(
        removed
            .iter()
            .any(|v| v.as_str().unwrap_or("").contains("Preview")),
        "expected Preview in delta_removed: {removed:?}"
    );

    let click_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Click {
            ref_id: preview_ref,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(
        click_resp.ok,
        "ref click after capture failed: {:?}",
        click_resp.error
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
    handle.await.unwrap().unwrap();
    assert_no_forbidden_cdp_calls(&mock);
}

#[tokio::test]
async fn test_explore_capture_during_handoff_preserves_state_and_wait_events() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("p-hcw", true);
    let mock = MockCdpServer::start().await;

    write_preset_files(
        &env.home_dir,
        "hcw-app",
        r#"
schema_version = 1
name = "hcw-app"
domains = ["hcw.example.com"]
default_pace = "brisk"

[access]
allow_domains = ["hcw.example.com"]

[[action_rules]]
id = "confirm-gen"
commands = ["click"]
match_role = ["button"]
match_name_regex = "(?i)^generate$"
mode = "handoff"
"#,
        Some("# HCW\n"),
    );

    let session = SessionId::parse("hcw-e2e").unwrap();
    let opts = start_opts(session.clone(), &mock.ws_url, Some("hcw-app"));
    let handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(&env.home_dir, &session).await;

    let open_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Open {
            url: "https://hcw.example.com/app".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(open_resp.ok);

    let start_exp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::ExploreStart { fresh: true }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(start_exp.ok);

    let wait_ms = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Wait {
            ms: Some(15),
            text: None,
            timeout_ms: None,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(wait_ms.ok);

    let wait_ok = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Wait {
            ms: None,
            text: Some("Preview".to_string()),
            timeout_ms: Some(1_000),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(wait_ok.ok);

    let wait_to = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Wait {
            ms: None,
            text: Some("NeverAppearsXYZ".to_string()),
            timeout_ms: Some(120),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!wait_to.ok);

    let stop_exp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::ExploreStop),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(stop_exp.ok);

    let snap_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Snapshot {
            interactive_only: true,
            delta: false,
            max_depth: None,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    let gen_ref = extract_ref(
        snap_resp.data.unwrap()["text"].as_str().unwrap(),
        "Generate",
    );
    let handoff = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Click { ref_id: gen_ref }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!handoff.ok);
    assert_eq!(handoff.error.unwrap().code, ErrorCode::HandoffRequired);

    let meta_before = read_meta(&env.home_dir, &session).unwrap();
    assert!(!meta_before.exploring);
    assert_eq!(meta_before.pace, PacePreset::Brisk);

    let cap_handoff = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::ExploreCapture {
            note: Some("Captured on handoff".to_string()),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(
        cap_handoff.ok,
        "capture during handoff failed: {:?}",
        cap_handoff.error
    );
    assert_eq!(cap_handoff.data.unwrap()["exploring"], false);

    let meta_after = read_meta(&env.home_dir, &session).unwrap();
    assert!(
        !meta_after.exploring,
        "handoff capture must not flip exploring"
    );
    assert_eq!(
        meta_after.pace,
        PacePreset::Brisk,
        "handoff capture must not change pace"
    );

    let events = manual_browser::preset::read_explore_journal(&explore_journal_path(
        &env.home_dir,
        &session,
    ))
    .unwrap();
    assert!(events.iter().any(|e| matches!(
        e,
        manual_browser::preset::ExploreEvent::Wait {
            wait_ms: Some(15),
            matched: true,
            ..
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        manual_browser::preset::ExploreEvent::Wait {
            wait_text: Some(t),
            matched: true,
            ..
        } if t == "Preview"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        manual_browser::preset::ExploreEvent::Wait {
            wait_text: Some(t),
            matched: false,
            ..
        } if t == "NeverAppearsXYZ"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        manual_browser::preset::ExploreEvent::Capture {
            note: Some(n),
            ..
        } if n == "Captured on handoff"
    )));

    let close_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);
    handle.await.unwrap().unwrap();
    assert_no_forbidden_cdp_calls(&mock);
}

#[tokio::test]
async fn test_preset_verify_live_read_only_and_clean_cdp() {
    let _env_guard = ENV_LOCK.lock().await;
    let env = EnvGuard::new("p-vlive", true);
    let mock = MockCdpServer::start().await;

    write_preset_files(
        &env.home_dir,
        "bound-app",
        r#"
schema_version = 1
name = "bound-app"
domains = ["live.example.com"]
"#,
        Some("# Bound\n"),
    );
    write_preset_files(
        &env.home_dir,
        "audit-app",
        r#"
schema_version = 1
name = "audit-app"
domains = ["live.example.com"]

[[action_rules]]
id = "ok-gen"
match_role = ["button"]
match_name_regex = "(?i)^generate$"
mode = "handoff"

[[action_rules]]
id = "missing-btn"
match_role = ["button"]
match_name_regex = "(?i)^nonexistent$"
match_url_glob = "live.example.com/studio*"
mode = "deny"
"#,
        Some("# Audit\n"),
    );

    let session = SessionId::parse("vlive-e2e").unwrap();
    let opts = start_opts(session.clone(), &mock.ws_url, Some("bound-app"));
    let handle = tokio::spawn(run_daemon(opts));
    wait_for_daemon_ready(&env.home_dir, &session).await;

    let open_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Open {
            url: "https://live.example.com/studio".to_string(),
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(open_resp.ok);

    let method_count_before = mock.state.lock().unwrap().methods.len();
    let verify_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::PresetVerifyLive {
            name: "audit-app".to_string(),
            project_presets_dir: None,
        }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(
        verify_resp.ok,
        "verify live failed: {:?}",
        verify_resp.error
    );
    let data = verify_resp.data.unwrap();
    assert_eq!(data["preset"], "audit-app");
    assert_eq!(data["domain_match"], true);
    assert_eq!(data["allow_domains_ok"], true);
    let rules = data["action_rules"].as_array().unwrap();
    assert_eq!(rules[0]["status"], "rule_matched_ok");
    assert_eq!(rules[1]["status"], "rule_unmatched_on_route");

    let called_box_model = mock.state.lock().unwrap().methods[method_count_before..]
        .iter()
        .any(|(_, m, _)| m == "DOM.getBoxModel");
    assert!(
        !called_box_model,
        "verify live must not invoke DOM.getBoxModel"
    );

    let ps = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::PresetStatus),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert_eq!(ps.data.unwrap()["name"], "bound-app");

    let close_resp = send_once(
        &env.home_dir,
        &session,
        &IpcRequest::new(DaemonCommand::Close { keep_tab: false }),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(close_resp.ok);
    handle.await.unwrap().unwrap();
    assert_no_forbidden_cdp_calls(&mock);
}
