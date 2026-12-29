use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::cdp::transport::CdpClient;
use crate::cdp::types::{CdpEvent, is_method_not_found, is_session_gone_error};
use crate::error::{AppError, ErrorCode};

/// Represents an attached cross-origin iframe (OOPIF) session within a pinned tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameSession {
    pub session_id: String,
    pub frame_id: String,
    pub parent_session_id: String,
    pub url: String,
}

/// Tracks a pinned page target's flattened session ID, navigation generation, and OOPIF tree.
#[derive(Debug, Clone)]
pub struct FrameSessionTree {
    target_id: String,
    page_session_id: String,
    main_frame_id: String,
    target_gone: bool,
    main_nav_generation: u64,
    children: HashMap<String, FrameSession>,
    pending_child_sessions: Vec<String>,
}

impl FrameSessionTree {
    /// Creates a new session tree rooted at the given pinned tab and flattened page session.
    pub fn new(
        target_id: impl Into<String>,
        page_session_id: impl Into<String>,
        main_frame_id: impl Into<String>,
    ) -> Self {
        Self {
            target_id: target_id.into(),
            page_session_id: page_session_id.into(),
            main_frame_id: main_frame_id.into(),
            target_gone: false,
            main_nav_generation: 0,
            children: HashMap::new(),
            pending_child_sessions: Vec::new(),
        }
    }

    /// Returns the pinned page target ID.
    pub fn target_id(&self) -> &str {
        &self.target_id
    }

    /// Returns the flattened CDP session ID for the main page target.
    pub fn page_session_id(&self) -> &str {
        &self.page_session_id
    }

    /// Returns the current main frame ID.
    pub fn main_frame_id(&self) -> &str {
        &self.main_frame_id
    }

    /// Returns true if the pinned target was destroyed or its main session detached.
    pub fn is_target_gone(&self) -> bool {
        self.target_gone
    }

    /// Returns the number of observed main-frame navigations on `page_session_id`.
    pub fn main_nav_generation(&self) -> u64 {
        self.main_nav_generation
    }

    /// Returns all currently attached OOPIF child sessions ordered by `session_id`.
    pub fn child_sessions(&self) -> Vec<FrameSession> {
        let mut sessions: Vec<FrameSession> = self.children.values().cloned().collect();
        sessions.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        sessions
    }

    /// Returns true if `session_id` is the active main page session or an attached child OOPIF.
    pub fn has_session(&self, session_id: &str) -> bool {
        session_id == self.page_session_id || self.children.contains_key(session_id)
    }

    /// Drains newly attached child OOPIF session IDs awaiting domain initialization.
    pub fn take_pending_child_sessions(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_child_sessions)
    }

    /// Applies an incoming CDP event to keep OOPIF sessions, navigation generation, and target liveness in sync.
    pub fn apply_event(&mut self, event: &CdpEvent) {
        match event.method.as_str() {
            "Target.attachedToTarget" => self.handle_attached(event),
            "Target.detachedFromTarget" => self.handle_detached(event),
            "Target.targetDestroyed" => self.handle_destroyed(event),
            "Target.targetInfoChanged" => self.handle_target_info_changed(event),
            "Page.frameNavigated" => self.handle_frame_navigated(event),
            _ => {}
        }
    }

    fn handle_attached(&mut self, event: &CdpEvent) {
        let Some(parent_session_id) = event.session_id.as_deref() else {
            return;
        };
        if !self.has_session(parent_session_id) {
            return;
        }
        let Some(target_info) = event.params.get("targetInfo") else {
            return;
        };
        if target_info.get("type").and_then(Value::as_str) != Some("iframe") {
            return;
        }
        let Some(child_session_id) = event.params.get("sessionId").and_then(Value::as_str) else {
            return;
        };
        let Some(frame_id) = target_info.get("targetId").and_then(Value::as_str) else {
            return;
        };
        let url = target_info
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();

        let is_new = !self.children.contains_key(child_session_id);
        self.children.insert(
            child_session_id.to_string(),
            FrameSession {
                session_id: child_session_id.to_string(),
                frame_id: frame_id.to_string(),
                parent_session_id: parent_session_id.to_string(),
                url,
            },
        );
        if is_new
            && !self
                .pending_child_sessions
                .iter()
                .any(|s| s == child_session_id)
        {
            self.pending_child_sessions
                .push(child_session_id.to_string());
        }
    }

    fn handle_detached(&mut self, event: &CdpEvent) {
        let detached_session = event.params.get("sessionId").and_then(Value::as_str);
        let detached_target = event.params.get("targetId").and_then(Value::as_str);

        if detached_session == Some(self.page_session_id.as_str())
            || detached_target == Some(self.target_id.as_str())
        {
            self.mark_target_gone();
            return;
        }

        if let Some(sid) = detached_session {
            self.remove_session_subtree(sid);
        }
    }

    fn handle_destroyed(&mut self, event: &CdpEvent) {
        let Some(target_id) = event.params.get("targetId").and_then(Value::as_str) else {
            return;
        };
        if target_id == self.target_id {
            self.mark_target_gone();
            return;
        }

        let matching_session = self
            .children
            .values()
            .find(|c| c.frame_id == target_id)
            .map(|c| c.session_id.clone());
        if let Some(sid) = matching_session {
            self.remove_session_subtree(&sid);
        }
    }

    fn handle_target_info_changed(&mut self, event: &CdpEvent) {
        let Some(target_info) = event.params.get("targetInfo") else {
            return;
        };
        let Some(target_id) = target_info.get("targetId").and_then(Value::as_str) else {
            return;
        };
        let Some(url) = target_info.get("url").and_then(Value::as_str) else {
            return;
        };
        for child in self.children.values_mut() {
            if child.frame_id == target_id {
                child.url = url.to_string();
            }
        }
    }

    fn handle_frame_navigated(&mut self, event: &CdpEvent) {
        if event.session_id.as_deref() != Some(self.page_session_id.as_str()) {
            return;
        }
        let Some(frame) = event.params.get("frame") else {
            return;
        };
        let is_main = frame.get("parentId").is_none_or(Value::is_null);
        if is_main {
            self.main_nav_generation = self.main_nav_generation.saturating_add(1);
            if let Some(frame_id) = frame.get("id").and_then(Value::as_str) {
                self.main_frame_id = frame_id.to_string();
            }
        }
    }

    fn mark_target_gone(&mut self) {
        self.target_gone = true;
        self.children.clear();
        self.pending_child_sessions.clear();
    }

    fn remove_session_subtree(&mut self, root_session_id: &str) {
        if !self.children.contains_key(root_session_id) {
            self.pending_child_sessions
                .retain(|sid| sid != root_session_id);
            return;
        }

        let mut removed = HashSet::new();
        let mut queue = vec![root_session_id.to_string()];
        while let Some(current) = queue.pop() {
            if !removed.insert(current.clone()) {
                continue;
            }
            for child in self.children.values() {
                if child.parent_session_id == current && !removed.contains(&child.session_id) {
                    queue.push(child.session_id.clone());
                }
            }
        }

        self.children.retain(|sid, _| !removed.contains(sid));
        self.pending_child_sessions
            .retain(|sid| !removed.contains(sid));
    }
}

/// Attaches to `target_id` using a flattened session and initializes clean CDP domains.
///
/// Explicitly avoids `Runtime.enable`, `Page.addScriptToEvaluateOnNewDocument`, and
/// `Emulation.setFocusEmulationEnabled(true)`.
pub async fn attach_and_init_page(
    cdp: &CdpClient,
    target_id: &str,
) -> Result<FrameSessionTree, AppError> {
    let attach_res = cdp
        .send(
            None,
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
        )
        .await?;
    let page_session_id = attach_res
        .get("sessionId")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::CdpError,
                format!("Target.attachToTarget for {target_id} missing sessionId"),
            )
        })?;

    cdp.send(Some(&page_session_id), "Page.enable", json!({}))
        .await?;
    cdp.send(Some(&page_session_id), "DOM.enable", json!({}))
        .await?;
    cdp.send(Some(&page_session_id), "Accessibility.enable", json!({}))
        .await?;
    cdp.send(
        None,
        "Target.setDiscoverTargets",
        json!({ "discover": true }),
    )
    .await?;
    cdp.send(
        Some(&page_session_id),
        "Target.setAutoAttach",
        json!({
            "autoAttach": true,
            "waitForDebuggerOnStart": false,
            "flatten": true,
        }),
    )
    .await?;

    if let Err(err) = cdp
        .send(
            Some(&page_session_id),
            "Emulation.setAutomationOverride",
            json!({ "enabled": false }),
        )
        .await
    {
        if !is_method_not_found(&err) {
            return Err(err);
        }
    }

    let main_frame_id = match cdp.page_get_frame_tree(&page_session_id).await {
        Ok(res) => res
            .pointer("/frameTree/frame/id")
            .and_then(Value::as_str)
            .unwrap_or(target_id)
            .to_string(),
        Err(err) if is_method_not_found(&err) => target_id.to_string(),
        Err(err) => return Err(err),
    };

    Ok(FrameSessionTree::new(
        target_id,
        page_session_id,
        main_frame_id,
    ))
}

/// Initializes a newly attached OOPIF child iframe session without enabling `Runtime`.
pub async fn init_child_iframe_session(
    cdp: &CdpClient,
    child_session_id: &str,
) -> Result<(), AppError> {
    cdp.send(Some(child_session_id), "DOM.enable", json!({}))
        .await?;
    cdp.send(Some(child_session_id), "Accessibility.enable", json!({}))
        .await?;
    cdp.send(
        Some(child_session_id),
        "Target.setAutoAttach",
        json!({
            "autoAttach": true,
            "waitForDebuggerOnStart": false,
            "flatten": true,
        }),
    )
    .await?;
    Ok(())
}

/// Initializes every newly queued child OOPIF session, ignoring sessions that already detached.
pub async fn drain_and_init_child_sessions(
    cdp: &CdpClient,
    tree: &mut FrameSessionTree,
) -> Result<(), AppError> {
    let pending = tree.take_pending_child_sessions();
    for child_session_id in pending {
        if !tree.has_session(&child_session_id) {
            continue;
        }
        if let Err(err) = init_child_iframe_session(cdp, &child_session_id).await {
            if is_session_gone_error(&err) {
                tree.remove_session_subtree(&child_session_id);
                continue;
            }
            return Err(err);
        }
    }
    Ok(())
}
