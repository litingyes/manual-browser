use std::collections::{HashMap, HashSet};

use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cdp::{
    CdpClient, FrameSession, FrameSessionTree, is_method_not_found, is_session_gone_error,
};
use crate::error::{AppError, ErrorCode};
use crate::human::Rect;
use crate::preset::{ExploreLandmark, LiveAxElement, MAX_CAPTURE_LANDMARKS};

const BOX_MODEL_CONCURRENCY: usize = 16;

const INTERACTIVE_ROLES: &[&str] = &[
    "button",
    "link",
    "textbox",
    "searchbox",
    "combobox",
    "checkbox",
    "radio",
    "switch",
    "tab",
    "menuitem",
    "menuitemradio",
    "menuitemcheckbox",
    "option",
    "slider",
    "spinbutton",
];

const CONTEXT_ROLES: &[&str] = &[
    "heading",
    "navigation",
    "main",
    "form",
    "dialog",
    "alertdialog",
    "region",
    "banner",
    "contentinfo",
    "complementary",
    "iframe",
];

/// Stable cross-frame identity for an interactive element inside a document generation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RefKey {
    pub session_id: String,
    pub frame_id: String,
    pub backend_dom_node_id: i64,
}

/// Snapshot entry stored per active `@eN` ref.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RefEntry {
    pub ref_id: String,
    pub key: RefKey,
    pub role: String,
    pub name: String,
    pub value: Option<String>,
    pub viewport_box: Option<Rect>,
    pub input_type: Option<String>,
}

/// Per-session store preserving stable `@eN` assignments and previous snapshot text for `--delta`.
#[derive(Debug, Default)]
pub struct SnapshotStore {
    next_ref_num: u64,
    key_to_ref: HashMap<RefKey, String>,
    entries: HashMap<String, RefEntry>,
    entry_order: Vec<String>,
    last_text: Option<String>,
    last_nav_generation: u64,
}

impl SnapshotStore {
    /// Creates an empty snapshot store starting ref allocation at `@e1`.
    pub fn new() -> Self {
        Self {
            next_ref_num: 1,
            key_to_ref: HashMap::new(),
            entries: HashMap::new(),
            entry_order: Vec::new(),
            last_text: None,
            last_nav_generation: 0,
        }
    }

    /// Clears all refs, previous snapshot text, and resets `@eN` numbering to `@e1`.
    pub fn reset_on_navigation(&mut self) {
        self.next_ref_num = 1;
        self.key_to_ref.clear();
        self.entries.clear();
        self.entry_order.clear();
        self.last_text = None;
    }

    /// Returns the last main-frame navigation generation observed by this store.
    pub fn last_nav_generation(&self) -> u64 {
        self.last_nav_generation
    }

    /// Records the latest main-frame navigation generation.
    pub fn set_last_nav_generation(&mut self, generation: u64) {
        self.last_nav_generation = generation;
    }

    /// Looks up an active ref entry by `@eN`.
    pub fn get(&self, ref_id: &str) -> Option<&RefEntry> {
        self.entries.get(ref_id)
    }

    /// Returns active ref entries in document traversal order.
    pub fn entries(&self) -> Vec<&RefEntry> {
        self.entry_order
            .iter()
            .filter_map(|id| self.entries.get(id))
            .collect()
    }

    /// Returns the most recently stored full snapshot text (used for `--delta` diffs).
    pub fn last_text(&self) -> Option<&str> {
        self.last_text.as_deref()
    }

    /// Stores the latest full snapshot text for future `--delta` diffs.
    pub fn set_last_text(&mut self, text: String) {
        self.last_text = Some(text);
    }

    /// Reconciles the active ref map against `candidates`, retiring removed refs without recycling IDs.
    pub(crate) fn commit_entries(&mut self, candidates: Vec<RefEntryDraft>) -> Vec<RefEntry> {
        let mut new_key_to_ref = HashMap::with_capacity(candidates.len());
        let mut new_entries = HashMap::with_capacity(candidates.len());
        let mut new_order = Vec::with_capacity(candidates.len());
        let mut result = Vec::with_capacity(candidates.len());

        for draft in candidates {
            let ref_id = if let Some(existing) = self.key_to_ref.get(&draft.key) {
                existing.clone()
            } else {
                let id = format!("@e{}", self.next_ref_num);
                self.next_ref_num = self.next_ref_num.saturating_add(1);
                id
            };
            new_key_to_ref.insert(draft.key.clone(), ref_id.clone());
            let entry = RefEntry {
                ref_id: ref_id.clone(),
                key: draft.key,
                role: draft.role,
                name: draft.name,
                value: draft.value,
                viewport_box: draft.viewport_box,
                input_type: draft.input_type,
            };
            new_order.push(ref_id.clone());
            new_entries.insert(ref_id, entry.clone());
            result.push(entry);
        }

        self.key_to_ref = new_key_to_ref;
        self.entries = new_entries;
        self.entry_order = new_order;
        result
    }
}

/// Options controlling snapshot formatting and diffing.
#[derive(Debug, Clone, Default)]
pub struct SnapshotOpts {
    pub interactive_only: bool,
    pub delta: bool,
    pub max_depth: Option<usize>,
}

/// Cross-frame URLs and accessibility texts collected for site-preset handoff detection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageSignals {
    pub urls: Vec<String>,
    pub ax_texts: Vec<String>,
}

/// Pure-CDP, read-only page snapshot used by `explore capture` and `preset verify --live`.
///
/// Never calls `DOM.getBoxModel`, never reads form input `value`, and never mutates `SnapshotStore`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveAuditSnapshot {
    pub main_url: String,
    pub subframe_urls: Vec<String>,
    pub main_ax_texts: Vec<String>,
    pub subframe_ax_texts: Vec<String>,
    pub interactive_elements: Vec<LiveAxElement>,
    pub landmarks: Vec<ExploreLandmark>,
    pub ref_count: usize,
}

/// Result returned by [`capture_snapshot`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotResult {
    pub url: String,
    pub title: String,
    pub viewport: (f64, f64),
    pub dpr: f64,
    pub readable_words: usize,
    pub text: String,
    pub is_delta: bool,
    pub ref_count: usize,
    #[serde(skip)]
    pub observed_urls: Vec<String>,
    #[serde(skip)]
    pub observed_ax_texts: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct FrameOwnerHop {
    pub parent_session_id: String,
    pub owner_backend_node_id: i64,
    pub parent_offset_x: f64,
    pub parent_offset_y: f64,
}

#[derive(Debug, Clone)]
pub(crate) struct FrameTransform {
    pub offset_x: f64,
    pub offset_y: f64,
    /// Intersection of ancestor iframe content boxes in top-level CSS viewport coords.
    pub iframe_clip: Option<Rect>,
    /// Ancestor iframe hops ordered outermost (main session) to innermost (immediate parent).
    pub owner_chain: Vec<FrameOwnerHop>,
}

#[derive(Debug, Clone)]
pub(crate) struct RefEntryDraft {
    pub key: RefKey,
    pub role: String,
    pub name: String,
    pub value: Option<String>,
    pub viewport_box: Option<Rect>,
    pub input_type: Option<String>,
}

#[derive(Debug, Clone)]
struct AxNode {
    node_id: String,
    ignored: bool,
    role: String,
    name: String,
    value: Option<String>,
    input_type: Option<String>,
    backend_dom_node_id: Option<i64>,
    frame_id: Option<String>,
    child_ids: Vec<String>,
    parent_id: Option<String>,
}

#[derive(Debug, Clone)]
struct SessionAxTree {
    session_id: String,
    default_frame_id: String,
    is_session_root: bool,
    nodes: HashMap<String, AxNode>,
    root_ids: Vec<String>,
    /// Extra same-origin child frame trees keyed by owner `frame_id`.
    same_origin_children: HashMap<String, SessionAxTree>,
}

#[derive(Debug, Clone)]
struct PreparedChildOopif {
    session: FrameSession,
    owner_backend_node_id: Option<i64>,
    transform: FrameTransform,
    ax_tree: SessionAxTree,
}

/// Counts readable words across Latin tokens and CJK ideographs/kana/hangul.
///
/// Latin words are counted by whitespace-delimited tokens containing an alphanumeric character;
/// CJK characters are converted at `ceil(cjk_chars / 1.8)` words.
pub fn count_readable_words(text: &str) -> usize {
    let mut latin_words = 0usize;
    let mut cjk_chars = 0usize;
    let mut in_latin_token = false;
    let mut token_has_alnum = false;

    for ch in text.chars() {
        if is_cjk_char(ch) {
            if in_latin_token && token_has_alnum {
                latin_words += 1;
            }
            in_latin_token = false;
            token_has_alnum = false;
            cjk_chars += 1;
        } else if ch.is_whitespace() {
            if in_latin_token && token_has_alnum {
                latin_words += 1;
            }
            in_latin_token = false;
            token_has_alnum = false;
        } else {
            in_latin_token = true;
            if ch.is_alphanumeric() {
                token_has_alnum = true;
            }
        }
    }

    if in_latin_token && token_has_alnum {
        latin_words += 1;
    }

    // Exact integer ceil(cjk_chars / 1.8) = ceil(cjk_chars * 5 / 9).
    let cjk_words = if cjk_chars == 0 {
        0
    } else {
        (cjk_chars * 5).div_ceil(9)
    };

    latin_words + cjk_words
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3040..=0x309F // Hiragana
            | 0x30A0..=0x30FF // Katakana
            | 0x3400..=0x4DBF // CJK Unified Ideographs Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
            | 0xF900..=0xFAFF // CJK Compatibility Ideographs
            | 0x20000..=0x2EBEF // CJK Unified Ideographs Extensions B-F
    )
}

/// Captures a unified accessibility snapshot across the main frame, same-origin subframes,
/// and attached cross-origin OOPIF sessions using zero `Runtime.*` CDP calls.
pub async fn capture_snapshot(
    cdp: &CdpClient,
    frame_tree: &FrameSessionTree,
    store: &mut SnapshotStore,
    opts: SnapshotOpts,
) -> Result<SnapshotResult, AppError> {
    ensure_target_alive(frame_tree)?;

    let current_gen = frame_tree.main_nav_generation();
    if current_gen != store.last_nav_generation() {
        store.reset_on_navigation();
        store.set_last_nav_generation(current_gen);
    }

    let main_sid = frame_tree.page_session_id();
    let main_frame_id = frame_tree.main_frame_id();

    let (metrics, frame_tree_val, nav_history_res) = tokio::join!(
        cdp.page_get_layout_metrics(main_sid),
        cdp.page_get_frame_tree(main_sid),
        cdp.page_get_navigation_history(main_sid),
    );
    let metrics = metrics?;
    let frame_tree_val = frame_tree_val?;
    let (viewport, dpr) = parse_layout_metrics(&metrics);
    let (url, title) = parse_url_and_title(nav_history_res, &frame_tree_val)?;

    let main_ax_raw = cdp.ax_get_full_tree(main_sid, None, None).await?;
    let mut main_ax = parse_session_ax_tree(main_sid, main_frame_id, true, &main_ax_raw);

    let oopif_sessions = frame_tree.child_sessions();
    let observed_urls = collect_observed_urls(Some(&url), Some(&frame_tree_val), &oopif_sessions);
    let mut observed_ax_texts = extract_handoff_texts_from_ax(&main_ax_raw);
    let oopif_frame_ids: HashSet<String> =
        oopif_sessions.iter().map(|s| s.frame_id.clone()).collect();

    // Fetch AX trees for same-origin child frames not already covered by attached OOPIFs.
    let mut same_origin_ids = Vec::new();
    collect_same_origin_frames(
        &frame_tree_val,
        main_frame_id,
        &oopif_frame_ids,
        &mut same_origin_ids,
    );
    let mut same_origin_children: HashMap<String, SessionAxTree> = HashMap::new();
    let mut same_origin_by_owner: HashMap<(String, i64), String> = HashMap::new();
    for child_fid in same_origin_ids {
        if has_nodes_for_frame(&main_ax, &child_fid) {
            continue;
        }
        if let Ok(raw) = cdp.ax_get_full_tree(main_sid, Some(&child_fid), None).await {
            let child_tree = parse_session_ax_tree(main_sid, &child_fid, false, &raw);
            if !child_tree.nodes.is_empty() {
                observed_ax_texts.extend(extract_handoff_texts_from_ax(&raw));
                if let Ok(owner_res) = cdp.dom_get_frame_owner(main_sid, &child_fid).await {
                    if let Some(owner_bid) = owner_res.get("backendNodeId").and_then(Value::as_i64)
                    {
                        same_origin_by_owner
                            .insert((main_sid.to_string(), owner_bid), child_fid.clone());
                    }
                }
                same_origin_children.insert(child_fid, child_tree);
            }
        }
    }
    main_ax.same_origin_children = same_origin_children.clone();

    // Resolve OOPIF transforms and fetch each attached child OOPIF AX tree.
    let mut prepared_oopifs: Vec<PreparedChildOopif> = Vec::with_capacity(oopif_sessions.len());
    for session in oopif_sessions {
        let Ok(transform) = resolve_frame_transform(cdp, frame_tree, &session.session_id).await
        else {
            continue;
        };
        let owner_backend_node_id = transform
            .owner_chain
            .last()
            .map(|h| h.owner_backend_node_id);
        let Ok(ax_raw) = cdp.ax_get_full_tree(&session.session_id, None, None).await else {
            continue;
        };
        observed_ax_texts.extend(extract_handoff_texts_from_ax(&ax_raw));
        let ax_tree = parse_session_ax_tree(&session.session_id, &session.frame_id, true, &ax_raw);
        prepared_oopifs.push(PreparedChildOopif {
            session,
            owner_backend_node_id,
            transform,
            ax_tree,
        });
    }

    // Group OOPIFs by parent session and resolve owner matching.
    let mut oopifs_by_parent_owner: HashMap<(String, i64), usize> = HashMap::new();
    let mut oopifs_by_parent: HashMap<String, Vec<usize>> = HashMap::new();
    let mut transforms_by_session: HashMap<String, FrameTransform> = HashMap::new();
    transforms_by_session.insert(
        main_sid.to_string(),
        FrameTransform {
            offset_x: 0.0,
            offset_y: 0.0,
            iframe_clip: None,
            owner_chain: Vec::new(),
        },
    );

    for (idx, child) in prepared_oopifs.iter().enumerate() {
        transforms_by_session.insert(child.session.session_id.clone(), child.transform.clone());
        oopifs_by_parent
            .entry(child.session.parent_session_id.clone())
            .or_default()
            .push(idx);
        if let Some(owner_bid) = child.owner_backend_node_id {
            oopifs_by_parent_owner
                .insert((child.session.parent_session_id.clone(), owner_bid), idx);
        }
    }

    // Collect interactive nodes (for box model batching) + readable text words in unified document order.
    let mut visited_oopifs: HashSet<usize> = HashSet::new();
    let mut visiting_nodes: HashSet<(String, String, String)> = HashSet::new();
    let mut drafts: Vec<RefEntryDraft> = Vec::new();
    let mut key_to_draft_idx: HashMap<RefKey, usize> = HashMap::new();
    let mut ref_slots: Vec<(usize, usize)> = Vec::new();
    let mut readable_text = String::new();
    let mut lines: Vec<String> = Vec::new();

    let ctx = BuildContext {
        interactive_only: opts.interactive_only,
        max_depth: opts.max_depth,
        prepared_oopifs: &prepared_oopifs,
        oopifs_by_parent_owner: &oopifs_by_parent_owner,
        oopifs_by_parent: &oopifs_by_parent,
        same_origin_children: &same_origin_children,
        same_origin_by_owner: &same_origin_by_owner,
    };

    let mut visited_same_origin: HashSet<String> = HashSet::new();
    render_session_tree(
        &ctx,
        &main_ax,
        0,
        &mut visited_oopifs,
        &mut visited_same_origin,
        &mut visiting_nodes,
        &mut drafts,
        &mut key_to_draft_idx,
        &mut ref_slots,
        &mut readable_text,
        &mut lines,
    );

    // Batch `DOM.getBoxModel` lookups before committing stable ref IDs.
    // Materialize owned task inputs so the future remains unconditionally `Send` across `.await`.
    let box_tasks: Vec<(usize, String, i64, Option<FrameTransform>)> = drafts
        .iter()
        .enumerate()
        .map(|(idx, draft)| {
            let sid = draft.key.session_id.clone();
            let bid = draft.key.backend_dom_node_id;
            let transform = transforms_by_session.get(&sid).cloned();
            (idx, sid, bid, transform)
        })
        .collect();
    let box_results = stream::iter(box_tasks)
        .map(|(idx, sid, bid, transform)| {
            let cdp = cdp.clone();
            async move {
                let res = cdp.dom_get_box_model(&sid, bid).await.ok();
                let rect = res
                    .as_ref()
                    .and_then(|val| extract_quad_rect(val, true))
                    .and_then(|local_rect| match transform {
                        Some(tr) => translate_and_clip(local_rect, &tr),
                        None => Some(local_rect),
                    });
                (idx, rect)
            }
        })
        .buffer_unordered(BOX_MODEL_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;

    for (idx, rect) in box_results {
        if let Some(draft) = drafts.get_mut(idx) {
            draft.viewport_box = rect;
        }
    }

    let committed = store.commit_entries(drafts);
    // Append final `@eN` suffixes directly in O(refs) without scanning element text.
    for (line_idx, draft_idx) in ref_slots {
        if let (Some(line), Some(entry)) = (lines.get_mut(line_idx), committed.get(draft_idx)) {
            line.push_str(&format!(" [{}]", entry.ref_id));
        }
    }

    let full_text = lines.join("\n");
    let readable_words = count_readable_words(&readable_text);
    let (text, is_delta) = if opts.delta {
        if let Some(prev) = store.last_text() {
            (diff_lines(prev, &full_text), true)
        } else {
            (full_text.clone(), false)
        }
    } else {
        (full_text.clone(), false)
    };
    store.set_last_text(full_text);

    Ok(SnapshotResult {
        url,
        title,
        viewport,
        dpr,
        readable_words,
        text,
        is_delta,
        ref_count: committed.len(),
        observed_urls,
        observed_ax_texts,
    })
}

fn ensure_target_alive(frame_tree: &FrameSessionTree) -> Result<(), AppError> {
    if frame_tree.is_target_gone() {
        return Err(AppError::new(
            ErrorCode::TabGone,
            format!("pinned tab {} is gone", frame_tree.target_id()),
        )
        .with_hint("Run `manual-browser tab new` or switch to another owned tab."));
    }
    Ok(())
}

/// Extracts trimmed, non-empty accessible names from non-ignored AX nodes whose role
/// is relevant to handoff detection (`StaticText`, `alert`, `alertdialog`, `dialog`,
/// `heading`, `checkbox`).
pub fn extract_handoff_texts_from_ax(raw: &Value) -> Vec<String> {
    let Some(nodes) = raw.get("nodes").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in nodes {
        if item
            .get("ignored")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let Some(role) = ax_value_string(item.get("role")) else {
            continue;
        };
        let role_lower = role.to_ascii_lowercase();
        if !matches!(
            role_lower.as_str(),
            "statictext" | "alert" | "alertdialog" | "dialog" | "heading" | "checkbox"
        ) {
            continue;
        }
        if let Some(name) = ax_value_string(item.get("name")) {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

/// Finds the first non-ignored AX node whose boolean `focused` property is `true`,
/// returning `(role, name)`.
pub fn find_focused_ax_role_name(raw: &Value) -> Option<(String, String)> {
    let nodes = raw.get("nodes").and_then(Value::as_array)?;
    for item in nodes {
        if item
            .get("ignored")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let is_focused = item
            .get("properties")
            .and_then(Value::as_array)
            .is_some_and(|props| {
                props.iter().any(|prop| {
                    let is_focused_prop = prop
                        .get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|n| n.eq_ignore_ascii_case("focused"));
                    let is_true = prop
                        .get("value")
                        .and_then(|v| v.get("value"))
                        .and_then(Value::as_bool)
                        == Some(true);
                    is_focused_prop && is_true
                })
            });
        if is_focused {
            let role = ax_value_string(item.get("role")).unwrap_or_default();
            let name = ax_value_string(item.get("name"))
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            return Some((role, name));
        }
    }
    None
}

/// Collects main + cross-frame URLs and handoff-relevant AX text nodes across the main
/// frame, same-origin subframes, and attached child OOPIF sessions using zero `Runtime.*` calls.
pub async fn collect_page_signals(
    cdp: &CdpClient,
    frame_tree: &FrameSessionTree,
) -> Result<PageSignals, AppError> {
    ensure_target_alive(frame_tree)?;
    let main_sid = frame_tree.page_session_id();
    let main_frame_id = frame_tree.main_frame_id();

    let (frame_tree_res, main_ax_res) = tokio::join!(
        cdp.page_get_frame_tree(main_sid),
        cdp.ax_get_full_tree(main_sid, None, None),
    );
    let frame_tree_val = frame_tree_res?;
    let main_ax_raw = match main_ax_res {
        Ok(raw) => Some(raw),
        Err(err) if is_session_gone_error(&err) => return Err(err),
        Err(_) => None,
    };

    let oopif_sessions = frame_tree.child_sessions();
    let urls = collect_observed_urls(None, Some(&frame_tree_val), &oopif_sessions);
    let mut ax_texts = main_ax_raw
        .as_ref()
        .map(extract_handoff_texts_from_ax)
        .unwrap_or_default();

    let child_trees = fetch_child_ax_trees(
        cdp,
        main_sid,
        main_frame_id,
        Some(&frame_tree_val),
        main_ax_raw.as_ref(),
        &oopif_sessions,
    )
    .await?;
    for raw in child_trees {
        ax_texts.extend(extract_handoff_texts_from_ax(&raw));
    }

    Ok(PageSignals { urls, ax_texts })
}

const OVERLAY_LANDMARK_ROLES: &[&str] = &[
    "dialog",
    "alertdialog",
    "menuitem",
    "menuitemradio",
    "menuitemcheckbox",
];

const PRIMARY_LANDMARK_ROLES: &[&str] = &[
    "heading",
    "button",
    "link",
    "tab",
    "textbox",
    "searchbox",
    "combobox",
    "switch",
];

/// Extracts compact `(role, name)` landmarks from a raw AX tree without reading input `value`,
/// prioritizing overlay/portal dialogs and menu items ahead of primary page controls.
pub fn extract_landmarks_from_ax(raw: &Value, max: usize) -> Vec<ExploreLandmark> {
    let Some(nodes) = raw.get("nodes").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for allowed_roles in [OVERLAY_LANDMARK_ROLES, PRIMARY_LANDMARK_ROLES] {
        for item in nodes {
            if out.len() >= max {
                return out;
            }
            if item
                .get("ignored")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                continue;
            }
            let Some(role) = ax_value_string(item.get("role")) else {
                continue;
            };
            let role_lower = role.to_ascii_lowercase();
            if !allowed_roles.contains(&role_lower.as_str()) {
                continue;
            }
            let Some(name) = ax_value_string(item.get("name")) else {
                continue;
            };
            let trimmed = name.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lm = ExploreLandmark {
                role: role_lower,
                name: trimmed.to_string(),
            };
            if seen.insert(lm.clone()) {
                out.push(lm);
            }
        }
    }
    out
}

/// Extracts interactive `(role, name)` descriptors from a raw AX tree without reading input `value`.
pub fn extract_interactive_elements_from_ax(raw: &Value) -> Vec<LiveAxElement> {
    let Some(nodes) = raw.get("nodes").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in nodes {
        if item
            .get("ignored")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let Some(role) = ax_value_string(item.get("role")) else {
            continue;
        };
        let role_lower = role.to_ascii_lowercase();
        if !INTERACTIVE_ROLES.contains(&role_lower.as_str()) {
            continue;
        }
        let name = ax_value_string(item.get("name"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        out.push(LiveAxElement {
            role: role_lower,
            name,
        });
    }
    out
}

/// Collects a pure-CDP read-only snapshot across the main frame, same-origin subframes, and
/// attached OOPIF sessions using only `Page.getFrameTree` and `Accessibility.getFullAXTree`.
///
/// Never calls `DOM.getBoxModel` or `Runtime.*`, never reads input `value`, and never touches
/// `SnapshotStore`.
pub async fn collect_live_page_audit_snapshot(
    cdp: &CdpClient,
    frame_tree: &FrameSessionTree,
) -> Result<LiveAuditSnapshot, AppError> {
    ensure_target_alive(frame_tree)?;
    let main_sid = frame_tree.page_session_id();
    let main_frame_id = frame_tree.main_frame_id();

    let (frame_tree_res, main_ax_res) = tokio::join!(
        cdp.page_get_frame_tree(main_sid),
        cdp.ax_get_full_tree(main_sid, None, None),
    );
    let frame_tree_val = frame_tree_res?;
    let main_ax_raw = match main_ax_res {
        Ok(raw) => Some(raw),
        Err(err) if is_session_gone_error(&err) => return Err(err),
        Err(_) => None,
    };

    let main_url = frame_tree_val
        .pointer("/frameTree/frame/url")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    let oopif_sessions = frame_tree.child_sessions();
    let all_urls = collect_observed_urls(None, Some(&frame_tree_val), &oopif_sessions);
    let mut subframe_urls = Vec::new();
    for url in all_urls {
        if url != main_url && !subframe_urls.contains(&url) {
            subframe_urls.push(url);
        }
    }

    let main_ax_texts = main_ax_raw
        .as_ref()
        .map(extract_handoff_texts_from_ax)
        .unwrap_or_default();
    let mut interactive_elements = main_ax_raw
        .as_ref()
        .map(extract_interactive_elements_from_ax)
        .unwrap_or_default();
    let mut landmarks = main_ax_raw
        .as_ref()
        .map(|raw| extract_landmarks_from_ax(raw, MAX_CAPTURE_LANDMARKS))
        .unwrap_or_default();

    let mut subframe_ax_texts = Vec::new();
    let child_trees = fetch_child_ax_trees(
        cdp,
        main_sid,
        main_frame_id,
        Some(&frame_tree_val),
        main_ax_raw.as_ref(),
        &oopif_sessions,
    )
    .await?;

    let mut seen_lm: HashSet<ExploreLandmark> = landmarks.iter().cloned().collect();
    for raw in child_trees {
        subframe_ax_texts.extend(extract_handoff_texts_from_ax(&raw));
        interactive_elements.extend(extract_interactive_elements_from_ax(&raw));
        if landmarks.len() < MAX_CAPTURE_LANDMARKS {
            for lm in extract_landmarks_from_ax(&raw, MAX_CAPTURE_LANDMARKS) {
                if seen_lm.insert(lm.clone()) {
                    landmarks.push(lm);
                    if landmarks.len() >= MAX_CAPTURE_LANDMARKS {
                        break;
                    }
                }
            }
        }
    }

    let ref_count = interactive_elements.len();
    Ok(LiveAuditSnapshot {
        main_url,
        subframe_urls,
        main_ax_texts,
        subframe_ax_texts,
        interactive_elements,
        landmarks,
        ref_count,
    })
}

/// Searches the main frame, same-origin subframes, and attached child OOPIF sessions
/// for the currently focused non-ignored AX node, returning `(role, name)`.
pub async fn collect_focused_ax_node(
    cdp: &CdpClient,
    frame_tree: &FrameSessionTree,
) -> Result<Option<(String, String)>, AppError> {
    ensure_target_alive(frame_tree)?;
    let main_sid = frame_tree.page_session_id();
    let main_frame_id = frame_tree.main_frame_id();

    let main_ax_raw = match cdp.ax_get_full_tree(main_sid, None, None).await {
        Ok(raw) => {
            if let Some(found) = find_focused_ax_role_name(&raw) {
                return Ok(Some(found));
            }
            Some(raw)
        }
        Err(err) if is_session_gone_error(&err) => return Err(err),
        Err(_) => None,
    };

    let oopif_sessions = frame_tree.child_sessions();
    let frame_tree_val = match cdp.page_get_frame_tree(main_sid).await {
        Ok(val) => Some(val),
        Err(err) if is_session_gone_error(&err) => return Err(err),
        Err(_) => None,
    };

    let child_trees = fetch_child_ax_trees(
        cdp,
        main_sid,
        main_frame_id,
        frame_tree_val.as_ref(),
        main_ax_raw.as_ref(),
        &oopif_sessions,
    )
    .await?;

    for raw in child_trees {
        if let Some(found) = find_focused_ax_role_name(&raw) {
            return Ok(Some(found));
        }
    }

    Ok(None)
}

async fn fetch_child_ax_trees(
    cdp: &CdpClient,
    main_sid: &str,
    main_frame_id: &str,
    frame_tree_val: Option<&Value>,
    main_ax_raw: Option<&Value>,
    oopif_sessions: &[FrameSession],
) -> Result<Vec<Value>, AppError> {
    let oopif_frame_ids: HashSet<String> =
        oopif_sessions.iter().map(|s| s.frame_id.clone()).collect();
    let mut same_origin_ids = Vec::new();
    if let Some(ft_val) = frame_tree_val {
        collect_same_origin_frames(
            ft_val,
            main_frame_id,
            &oopif_frame_ids,
            &mut same_origin_ids,
        );
    }

    let mut targets: Vec<(String, Option<String>, bool)> = Vec::new();
    for fid in same_origin_ids {
        if main_ax_raw.is_some_and(|raw| raw_ax_has_nodes_for_frame(raw, &fid)) {
            continue;
        }
        targets.push((main_sid.to_string(), Some(fid), true));
    }
    for session in oopif_sessions {
        targets.push((session.session_id.clone(), None, false));
    }

    if targets.is_empty() {
        return Ok(Vec::new());
    }

    let results = stream::iter(targets)
        .map(|(sid, fid, is_main_session)| {
            let cdp = cdp.clone();
            async move {
                let res = cdp.ax_get_full_tree(&sid, fid.as_deref(), None).await;
                (is_main_session, res)
            }
        })
        .buffered(BOX_MODEL_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;

    let mut trees = Vec::with_capacity(results.len());
    for (is_main_session, res) in results {
        match res {
            Ok(raw) => trees.push(raw),
            Err(err) if is_main_session && is_session_gone_error(&err) => return Err(err),
            Err(_) => {}
        }
    }
    Ok(trees)
}

fn push_unique_url(urls: &mut Vec<String>, seen: &mut HashSet<String>, url: &str) {
    let trimmed = url.trim();
    if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
        urls.push(trimmed.to_string());
    }
}

fn collect_frame_tree_urls(
    frame_tree_val: &Value,
    urls: &mut Vec<String>,
    seen: &mut HashSet<String>,
) {
    fn walk(node: &Value, urls: &mut Vec<String>, seen: &mut HashSet<String>) {
        if let Some(url) = node.pointer("/frame/url").and_then(Value::as_str) {
            push_unique_url(urls, seen, url);
        }
        if let Some(children) = node.get("childFrames").and_then(Value::as_array) {
            for child in children {
                walk(child, urls, seen);
            }
        }
    }

    if let Some(root) = frame_tree_val.get("frameTree") {
        walk(root, urls, seen);
    }
}

fn collect_observed_urls(
    primary_url: Option<&str>,
    frame_tree_val: Option<&Value>,
    oopif_sessions: &[FrameSession],
) -> Vec<String> {
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    if let Some(u) = primary_url {
        push_unique_url(&mut urls, &mut seen, u);
    }
    if let Some(ft) = frame_tree_val {
        collect_frame_tree_urls(ft, &mut urls, &mut seen);
    }
    for session in oopif_sessions {
        push_unique_url(&mut urls, &mut seen, &session.url);
    }
    urls
}

fn raw_ax_has_nodes_for_frame(raw: &Value, frame_id: &str) -> bool {
    raw.get("nodes")
        .and_then(Value::as_array)
        .is_some_and(|nodes| {
            nodes
                .iter()
                .any(|n| n.get("frameId").and_then(Value::as_str) == Some(frame_id))
        })
}

struct BuildContext<'a> {
    interactive_only: bool,
    max_depth: Option<usize>,
    prepared_oopifs: &'a [PreparedChildOopif],
    oopifs_by_parent_owner: &'a HashMap<(String, i64), usize>,
    oopifs_by_parent: &'a HashMap<String, Vec<usize>>,
    same_origin_children: &'a HashMap<String, SessionAxTree>,
    same_origin_by_owner: &'a HashMap<(String, i64), String>,
}

#[allow(clippy::too_many_arguments)]
fn render_session_tree(
    ctx: &BuildContext<'_>,
    ax_tree: &SessionAxTree,
    depth: usize,
    visited_oopifs: &mut HashSet<usize>,
    visited_same_origin: &mut HashSet<String>,
    visiting_nodes: &mut HashSet<(String, String, String)>,
    drafts: &mut Vec<RefEntryDraft>,
    key_to_draft_idx: &mut HashMap<RefKey, usize>,
    ref_slots: &mut Vec<(usize, usize)>,
    readable_text: &mut String,
    lines: &mut Vec<String>,
) {
    for root_id in &ax_tree.root_ids {
        render_ax_node(
            ctx,
            ax_tree,
            root_id,
            None,
            depth,
            visited_oopifs,
            visited_same_origin,
            visiting_nodes,
            drafts,
            key_to_draft_idx,
            ref_slots,
            readable_text,
            lines,
        );
    }

    // Splice any same-origin child frame trees not already nested under an AX Iframe node.
    let mut same_origin_keys: Vec<String> = ax_tree.same_origin_children.keys().cloned().collect();
    same_origin_keys.sort();
    for fid in same_origin_keys {
        if visited_same_origin.insert(fid.clone()) {
            if let Some(child_tree) = ax_tree.same_origin_children.get(&fid) {
                let indent = "  ".repeat(depth);
                lines.push(format!(
                    "{indent}- [iframe frame=\"{}\"]",
                    escape_attr(&fid)
                ));
                render_session_tree(
                    ctx,
                    child_tree,
                    depth + 1,
                    visited_oopifs,
                    visited_same_origin,
                    visiting_nodes,
                    drafts,
                    key_to_draft_idx,
                    ref_slots,
                    readable_text,
                    lines,
                );
            }
        }
    }

    // Splice any child OOPIFs owned by this session that were not matched to an AX Iframe node.
    // Guard with `is_session_root` so same-origin subframes (which share `main_sid`) never
    // swallow sibling OOPIFs belonging to the parent document.
    if ax_tree.is_session_root {
        if let Some(indices) = ctx.oopifs_by_parent.get(&ax_tree.session_id) {
            for &idx in indices {
                if visited_oopifs.insert(idx) {
                    let child = &ctx.prepared_oopifs[idx];
                    let indent = "  ".repeat(depth);
                    lines.push(format!(
                        "{indent}- [iframe url=\"{}\"]",
                        escape_attr(&child.session.url)
                    ));
                    render_session_tree(
                        ctx,
                        &child.ax_tree,
                        depth + 1,
                        visited_oopifs,
                        visited_same_origin,
                        visiting_nodes,
                        drafts,
                        key_to_draft_idx,
                        ref_slots,
                        readable_text,
                        lines,
                    );
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_ax_node(
    ctx: &BuildContext<'_>,
    ax_tree: &SessionAxTree,
    node_id: &str,
    parent_name: Option<&str>,
    depth: usize,
    visited_oopifs: &mut HashSet<usize>,
    visited_same_origin: &mut HashSet<String>,
    visiting_nodes: &mut HashSet<(String, String, String)>,
    drafts: &mut Vec<RefEntryDraft>,
    key_to_draft_idx: &mut HashMap<RefKey, usize>,
    ref_slots: &mut Vec<(usize, usize)>,
    readable_text: &mut String,
    lines: &mut Vec<String>,
) {
    if let Some(max_d) = ctx.max_depth {
        if depth > max_d {
            return;
        }
    }
    let Some(node) = ax_tree.nodes.get(node_id) else {
        return;
    };
    let visit_key = (
        ax_tree.session_id.clone(),
        ax_tree.default_frame_id.clone(),
        node_id.to_string(),
    );
    if !visiting_nodes.insert(visit_key.clone()) {
        return;
    }

    if node.ignored {
        for cid in &node.child_ids {
            render_ax_node(
                ctx,
                ax_tree,
                cid,
                parent_name,
                depth,
                visited_oopifs,
                visited_same_origin,
                visiting_nodes,
                drafts,
                key_to_draft_idx,
                ref_slots,
                readable_text,
                lines,
            );
        }
        visiting_nodes.remove(&visit_key);
        return;
    }

    let role_lower = node.role.to_ascii_lowercase();
    if role_lower == "inlinetextbox" {
        visiting_nodes.remove(&visit_key);
        return;
    }

    // Accumulate readable text for L2 dwelling regardless of interactive filter.
    if role_lower == "statictext" && !node.name.trim().is_empty() {
        if !readable_text.is_empty() {
            readable_text.push(' ');
        }
        readable_text.push_str(node.name.trim());
    }

    // RootWebArea / WebArea / generic containers simply pass through without wasting indent levels.
    let is_passthrough = matches!(
        role_lower.as_str(),
        "rootwebarea" | "webarea" | "generic" | "none" | "paragraph"
    );

    if role_lower == "iframe" {
        let matched_oopif = node.backend_dom_node_id.and_then(|bid| {
            ctx.oopifs_by_parent_owner
                .get(&(ax_tree.session_id.clone(), bid))
                .copied()
        });
        let indent = "  ".repeat(depth);
        if let Some(oopif_idx) = matched_oopif {
            if visited_oopifs.insert(oopif_idx) {
                let child = &ctx.prepared_oopifs[oopif_idx];
                lines.push(format!(
                    "{indent}- [iframe url=\"{}\"]",
                    escape_attr(&child.session.url)
                ));
                render_session_tree(
                    ctx,
                    &child.ax_tree,
                    depth + 1,
                    visited_oopifs,
                    visited_same_origin,
                    visiting_nodes,
                    drafts,
                    key_to_draft_idx,
                    ref_slots,
                    readable_text,
                    lines,
                );
                visiting_nodes.remove(&visit_key);
                return;
            }
        }
        let matched_same_origin = node.backend_dom_node_id.and_then(|bid| {
            ctx.same_origin_by_owner
                .get(&(ax_tree.session_id.clone(), bid))
        });
        if let Some(child_fid) = matched_same_origin {
            if let Some(child_tree) = ctx.same_origin_children.get(child_fid) {
                if visited_same_origin.insert(child_fid.clone()) {
                    lines.push(format!(
                        "{indent}- [iframe frame=\"{}\"]",
                        escape_attr(child_fid)
                    ));
                    render_session_tree(
                        ctx,
                        child_tree,
                        depth + 1,
                        visited_oopifs,
                        visited_same_origin,
                        visiting_nodes,
                        drafts,
                        key_to_draft_idx,
                        ref_slots,
                        readable_text,
                        lines,
                    );
                    visiting_nodes.remove(&visit_key);
                    return;
                }
            }
        }
        let iframe_label = if node.name.is_empty() {
            format!("{indent}- [iframe]")
        } else {
            format!("{indent}- [iframe name=\"{}\"]", escape_attr(&node.name))
        };
        let before_len = lines.len();
        lines.push(iframe_label);
        for cid in &node.child_ids {
            render_ax_node(
                ctx,
                ax_tree,
                cid,
                None,
                depth + 1,
                visited_oopifs,
                visited_same_origin,
                visiting_nodes,
                drafts,
                key_to_draft_idx,
                ref_slots,
                readable_text,
                lines,
            );
        }
        if let Some(ref fid) = node.frame_id {
            if fid != &ax_tree.default_frame_id {
                if let Some(child_tree) = ctx.same_origin_children.get(fid) {
                    if visited_same_origin.insert(fid.clone()) {
                        render_session_tree(
                            ctx,
                            child_tree,
                            depth + 1,
                            visited_oopifs,
                            visited_same_origin,
                            visiting_nodes,
                            drafts,
                            key_to_draft_idx,
                            ref_slots,
                            readable_text,
                            lines,
                        );
                    }
                }
            }
        }
        if ctx.interactive_only && lines.len() == before_len + 1 {
            lines.pop();
        }
        visiting_nodes.remove(&visit_key);
        return;
    }

    let is_interactive = is_interactive_role(&role_lower);
    if is_interactive {
        let indent = "  ".repeat(depth);
        let mut line = format!("{indent}- {role_lower}");
        if !node.name.is_empty() {
            line.push_str(&format!(" \"{}\"", escape_attr(&node.name)));
        }
        if let Some(val) = node.value.as_deref() {
            if !val.is_empty() {
                line.push_str(&format!(" value=\"{}\"", escape_attr(val)));
            }
        }
        let line_idx = lines.len();
        lines.push(line);
        if let Some(bid) = node.backend_dom_node_id {
            let key = RefKey {
                session_id: ax_tree.session_id.clone(),
                frame_id: node
                    .frame_id
                    .clone()
                    .unwrap_or_else(|| ax_tree.default_frame_id.clone()),
                backend_dom_node_id: bid,
            };
            let draft_idx = if let Some(&idx) = key_to_draft_idx.get(&key) {
                idx
            } else {
                let idx = drafts.len();
                key_to_draft_idx.insert(key.clone(), idx);
                drafts.push(RefEntryDraft {
                    key,
                    role: role_lower.clone(),
                    name: node.name.clone(),
                    value: node.value.clone(),
                    viewport_box: None,
                    input_type: node.input_type.clone(),
                });
                idx
            };
            ref_slots.push((line_idx, draft_idx));
        }
        let child_parent_name = if node.name.is_empty() {
            None
        } else {
            Some(node.name.as_str())
        };
        for cid in &node.child_ids {
            render_ax_node(
                ctx,
                ax_tree,
                cid,
                child_parent_name,
                depth + 1,
                visited_oopifs,
                visited_same_origin,
                visiting_nodes,
                drafts,
                key_to_draft_idx,
                ref_slots,
                readable_text,
                lines,
            );
        }
        visiting_nodes.remove(&visit_key);
        return;
    }

    if is_passthrough {
        for cid in &node.child_ids {
            render_ax_node(
                ctx,
                ax_tree,
                cid,
                parent_name,
                depth,
                visited_oopifs,
                visited_same_origin,
                visiting_nodes,
                drafts,
                key_to_draft_idx,
                ref_slots,
                readable_text,
                lines,
            );
        }
        visiting_nodes.remove(&visit_key);
        return;
    }

    if role_lower == "statictext" {
        if !ctx.interactive_only && !node.name.trim().is_empty() {
            let trimmed = node.name.trim();
            if parent_name != Some(trimmed) {
                let indent = "  ".repeat(depth);
                lines.push(format!("{indent}- text \"{}\"", escape_attr(trimmed)));
            }
        }
        visiting_nodes.remove(&visit_key);
        return;
    }

    let is_context = CONTEXT_ROLES.contains(&role_lower.as_str());
    let should_emit_self = !ctx.interactive_only || (is_context && !node.name.is_empty());

    if should_emit_self {
        let indent = "  ".repeat(depth);
        let line = if node.name.is_empty() {
            format!("{indent}- {role_lower}")
        } else {
            format!("{indent}- {role_lower} \"{}\"", escape_attr(&node.name))
        };
        lines.push(line);
        let next_parent_name = if node.name.is_empty() {
            parent_name
        } else {
            Some(node.name.as_str())
        };
        for cid in &node.child_ids {
            render_ax_node(
                ctx,
                ax_tree,
                cid,
                next_parent_name,
                depth + 1,
                visited_oopifs,
                visited_same_origin,
                visiting_nodes,
                drafts,
                key_to_draft_idx,
                ref_slots,
                readable_text,
                lines,
            );
        }
    } else {
        for cid in &node.child_ids {
            render_ax_node(
                ctx,
                ax_tree,
                cid,
                parent_name,
                depth,
                visited_oopifs,
                visited_same_origin,
                visiting_nodes,
                drafts,
                key_to_draft_idx,
                ref_slots,
                readable_text,
                lines,
            );
        }
    }
    visiting_nodes.remove(&visit_key);
}

pub(crate) fn is_interactive_role(role_lower: &str) -> bool {
    INTERACTIVE_ROLES.contains(&role_lower)
}

/// Resolves the ancestor OOPIF offset/clip chain from the main page session down to `session_id`.
pub(crate) async fn resolve_frame_transform(
    cdp: &CdpClient,
    frame_tree: &FrameSessionTree,
    session_id: &str,
) -> Result<FrameTransform, AppError> {
    if session_id == frame_tree.page_session_id() {
        return Ok(FrameTransform {
            offset_x: 0.0,
            offset_y: 0.0,
            iframe_clip: None,
            owner_chain: Vec::new(),
        });
    }

    let sessions = frame_tree.child_sessions();
    let by_sid: HashMap<&str, &FrameSession> = sessions
        .iter()
        .map(|s| (s.session_id.as_str(), s))
        .collect();

    let mut hops_inner_to_outer: Vec<(&str, &str)> = Vec::new();
    let mut cursor = session_id;
    let mut seen: HashSet<&str> = HashSet::new();

    while cursor != frame_tree.page_session_id() {
        if !seen.insert(cursor) {
            return Err(AppError::new(
                ErrorCode::StaleRef,
                format!("cyclic frame session tree detected at {cursor}"),
            ));
        }
        let Some(fs) = by_sid.get(cursor) else {
            return Err(AppError::new(
                ErrorCode::StaleRef,
                format!("child iframe session {cursor} is no longer attached"),
            )
            .with_hint("Re-run `manual-browser snapshot` to refresh refs."));
        };
        hops_inner_to_outer.push((fs.parent_session_id.as_str(), fs.frame_id.as_str()));
        cursor = fs.parent_session_id.as_str();
    }

    hops_inner_to_outer.reverse();

    let mut offset_x = 0.0;
    let mut offset_y = 0.0;
    let mut iframe_clip: Option<Rect> = None;
    let mut owner_chain = Vec::with_capacity(hops_inner_to_outer.len());

    for (parent_sid, child_frame_id) in hops_inner_to_outer {
        let owner_res = cdp
            .dom_get_frame_owner(parent_sid, child_frame_id)
            .await
            .map_err(|e| {
                AppError::new(
                    ErrorCode::StaleRef,
                    format!(
                        "iframe owner for frame {child_frame_id} is unavailable: {}",
                        e.message
                    ),
                )
                .with_hint("Re-run `manual-browser snapshot` to refresh refs.")
            })?;
        let owner_backend_node_id = owner_res
            .get("backendNodeId")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::StaleRef,
                    format!("DOM.getFrameOwner missing backendNodeId for frame {child_frame_id}"),
                )
                .with_hint("Re-run `manual-browser snapshot` to refresh refs.")
            })?;

        let box_res = cdp
            .dom_get_box_model(parent_sid, owner_backend_node_id)
            .await
            .map_err(|e| {
                AppError::new(
                    ErrorCode::StaleRef,
                    format!(
                        "iframe owner box model unavailable for frame {child_frame_id}: {}",
                        e.message
                    ),
                )
                .with_hint("Re-run `manual-browser snapshot` to refresh refs.")
            })?;
        let owner_local_rect = extract_quad_rect(&box_res, false).ok_or_else(|| {
            AppError::new(
                ErrorCode::StaleRef,
                format!("iframe owner box model is empty for frame {child_frame_id}"),
            )
            .with_hint("Re-run `manual-browser snapshot` to refresh refs.")
        })?;

        owner_chain.push(FrameOwnerHop {
            parent_session_id: parent_sid.to_string(),
            owner_backend_node_id,
            parent_offset_x: offset_x,
            parent_offset_y: offset_y,
        });

        let owner_top_rect = Rect {
            x: owner_local_rect.x + offset_x,
            y: owner_local_rect.y + offset_y,
            width: owner_local_rect.width,
            height: owner_local_rect.height,
        };
        iframe_clip = match iframe_clip {
            Some(existing) => Some(intersect_rect(existing, owner_top_rect).unwrap_or(Rect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            })),
            None => Some(owner_top_rect),
        };
        offset_x += owner_local_rect.x;
        offset_y += owner_local_rect.y;
    }

    Ok(FrameTransform {
        offset_x,
        offset_y,
        iframe_clip,
        owner_chain,
    })
}

pub(crate) fn translate_and_clip(local_rect: Rect, transform: &FrameTransform) -> Option<Rect> {
    let translated = Rect {
        x: local_rect.x + transform.offset_x,
        y: local_rect.y + transform.offset_y,
        width: local_rect.width,
        height: local_rect.height,
    };
    if translated.width <= 0.0 || translated.height <= 0.0 {
        return None;
    }
    match transform.iframe_clip {
        Some(clip) => intersect_rect(translated, clip),
        None => Some(translated),
    }
}

pub(crate) fn intersect_rect(a: Rect, b: Rect) -> Option<Rect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width).min(b.x + b.width);
    let y1 = (a.y + a.height).min(b.y + b.height);
    let width = x1 - x0;
    let height = y1 - y0;
    if width <= 0.0 || height <= 0.0 || !width.is_finite() || !height.is_finite() {
        return None;
    }
    Some(Rect {
        x: x0,
        y: y0,
        width,
        height,
    })
}

/// Extracts an axis-aligned rectangle from a CDP `DOM.getBoxModel` response.
///
/// Uses `content` quad first for iframe owner offset computation (`prefer_border == false`) and
/// `border` quad first with `content` fallback for interactive targets (`prefer_border == true`).
pub(crate) fn extract_quad_rect(response: &Value, prefer_border: bool) -> Option<Rect> {
    let model = response.get("model").unwrap_or(response);
    let primary_key = if prefer_border { "border" } else { "content" };
    let fallback_key = if prefer_border { "content" } else { "border" };
    let quad = model
        .get(primary_key)
        .and_then(parse_quad)
        .or_else(|| model.get(fallback_key).and_then(parse_quad))?;
    if quad.width <= 0.0 || quad.height <= 0.0 {
        return None;
    }
    Some(quad)
}

fn parse_quad(value: &Value) -> Option<Rect> {
    let arr = value.as_array()?;
    if arr.len() < 8 {
        return None;
    }
    let mut xs = [0.0f64; 4];
    let mut ys = [0.0f64; 4];
    for i in 0..4 {
        let x = arr[i * 2].as_f64()?;
        let y = arr[i * 2 + 1].as_f64()?;
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        xs[i] = x;
        ys[i] = y;
    }
    let min_x = xs.into_iter().fold(f64::INFINITY, f64::min);
    let max_x = xs.into_iter().fold(f64::NEG_INFINITY, f64::max);
    let min_y = ys.into_iter().fold(f64::INFINITY, f64::min);
    let max_y = ys.into_iter().fold(f64::NEG_INFINITY, f64::max);
    Some(Rect {
        x: min_x,
        y: min_y,
        width: max_x - min_x,
        height: max_y - min_y,
    })
}

pub(crate) fn parse_layout_metrics(metrics: &Value) -> ((f64, f64), f64) {
    let width = metrics
        .pointer("/cssVisualViewport/clientWidth")
        .or_else(|| metrics.pointer("/visualViewport/clientWidth"))
        .or_else(|| metrics.pointer("/cssLayoutViewport/clientWidth"))
        .or_else(|| metrics.pointer("/layoutViewport/clientWidth"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(1280.0);
    let height = metrics
        .pointer("/cssVisualViewport/clientHeight")
        .or_else(|| metrics.pointer("/visualViewport/clientHeight"))
        .or_else(|| metrics.pointer("/cssLayoutViewport/clientHeight"))
        .or_else(|| metrics.pointer("/layoutViewport/clientHeight"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(720.0);
    let dpr = metrics
        .get("devicePixelRatio")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(1.0);
    ((width, height), dpr)
}

pub(crate) fn parse_scroll_offset(metrics: &Value) -> (f64, f64) {
    let page_x = metrics
        .pointer("/cssVisualViewport/pageX")
        .or_else(|| metrics.pointer("/visualViewport/pageX"))
        .or_else(|| metrics.pointer("/cssLayoutViewport/pageX"))
        .or_else(|| metrics.pointer("/layoutViewport/pageX"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let page_y = metrics
        .pointer("/cssVisualViewport/pageY")
        .or_else(|| metrics.pointer("/visualViewport/pageY"))
        .or_else(|| metrics.pointer("/cssLayoutViewport/pageY"))
        .or_else(|| metrics.pointer("/layoutViewport/pageY"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    (page_x, page_y)
}

pub(crate) fn parse_content_size(metrics: &Value) -> Option<(f64, f64)> {
    let width = metrics
        .pointer("/cssContentSize/width")
        .or_else(|| metrics.pointer("/contentSize/width"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)?;
    let height = metrics
        .pointer("/cssContentSize/height")
        .or_else(|| metrics.pointer("/contentSize/height"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)?;
    Some((width, height))
}

fn parse_url_and_title(
    nav_history_res: Result<Value, AppError>,
    frame_tree_val: &Value,
) -> Result<(String, String), AppError> {
    let fallback_url = frame_tree_val
        .pointer("/frameTree/frame/url")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    match nav_history_res {
        Ok(val) => {
            let idx = val
                .get("currentIndex")
                .and_then(Value::as_u64)
                .map(|i| i as usize);
            let entry = idx.and_then(|i| {
                val.get("entries")
                    .and_then(Value::as_array)
                    .and_then(|a| a.get(i))
            });
            if let Some(entry) = entry {
                let url = entry
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or(&fallback_url)
                    .to_string();
                let title = entry
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                Ok((url, title))
            } else {
                Ok((fallback_url, String::new()))
            }
        }
        Err(err) if is_method_not_found(&err) => Ok((fallback_url, String::new())),
        Err(err) => Err(err),
    }
}

pub(crate) fn collect_same_origin_frames(
    frame_tree_val: &Value,
    main_frame_id: &str,
    oopif_frame_ids: &HashSet<String>,
    out: &mut Vec<String>,
) {
    fn walk(
        node: &Value,
        main_frame_id: &str,
        oopif_frame_ids: &HashSet<String>,
        out: &mut Vec<String>,
    ) {
        if let Some(fid) = node.pointer("/frame/id").and_then(Value::as_str) {
            if fid != main_frame_id && !oopif_frame_ids.contains(fid) {
                out.push(fid.to_string());
            }
        }
        if let Some(children) = node.get("childFrames").and_then(Value::as_array) {
            for child in children {
                walk(child, main_frame_id, oopif_frame_ids, out);
            }
        }
    }

    if let Some(root) = frame_tree_val.get("frameTree") {
        walk(root, main_frame_id, oopif_frame_ids, out);
    }
}

fn has_nodes_for_frame(ax_tree: &SessionAxTree, frame_id: &str) -> bool {
    ax_tree
        .nodes
        .values()
        .any(|n| n.frame_id.as_deref() == Some(frame_id))
}

fn parse_session_ax_tree(
    session_id: &str,
    default_frame_id: &str,
    is_session_root: bool,
    raw: &Value,
) -> SessionAxTree {
    let parsed = parse_ax_nodes(raw);
    let mut nodes: HashMap<String, AxNode> = HashMap::with_capacity(parsed.len());
    let mut order: Vec<String> = Vec::with_capacity(parsed.len());
    let mut referenced_children: HashSet<String> = HashSet::new();

    for node in parsed {
        for cid in &node.child_ids {
            referenced_children.insert(cid.clone());
        }
        order.push(node.node_id.clone());
        nodes.insert(node.node_id.clone(), node);
    }

    let root_ids: Vec<String> = order
        .into_iter()
        .filter(|id| {
            let has_parent = nodes.get(id).and_then(|n| n.parent_id.as_ref()).is_some();
            !has_parent && !referenced_children.contains(id)
        })
        .collect();

    SessionAxTree {
        session_id: session_id.to_string(),
        default_frame_id: default_frame_id.to_string(),
        is_session_root,
        nodes,
        root_ids,
        same_origin_children: HashMap::new(),
    }
}

fn parse_ax_nodes(raw: &Value) -> Vec<AxNode> {
    let Some(arr) = raw.get("nodes").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(node_id) = item.get("nodeId").and_then(Value::as_str) else {
            continue;
        };
        let ignored = item
            .get("ignored")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let role = ax_value_string(item.get("role")).unwrap_or_default();
        let name = ax_value_string(item.get("name")).unwrap_or_default();
        let value = ax_value_string(item.get("value"));
        let input_type = item
            .get("properties")
            .and_then(Value::as_array)
            .and_then(|props| {
                props.iter().find_map(|prop| {
                    let pname = prop.get("name").and_then(Value::as_str)?;
                    if pname == "inputType" || pname == "type" {
                        ax_value_string(prop.get("value"))
                    } else {
                        None
                    }
                })
            });
        let backend_dom_node_id = item.get("backendDOMNodeId").and_then(Value::as_i64);
        let frame_id = item
            .get("frameId")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let parent_id = item
            .get("parentId")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let child_ids = item
            .get("childIds")
            .and_then(Value::as_array)
            .map(|c| {
                c.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();

        out.push(AxNode {
            node_id: node_id.to_string(),
            ignored,
            role,
            name,
            value,
            input_type,
            backend_dom_node_id,
            frame_id,
            child_ids,
            parent_id,
        });
    }
    out
}

fn ax_value_string(field: Option<&Value>) -> Option<String> {
    let inner = field?.get("value")?;
    match inner {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn escape_attr(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\n', '\r'], " ")
}

/// Computes a compact line-based diff between two snapshot strings without duplicating unchanged lines.
pub fn diff_lines(prev: &str, curr: &str) -> String {
    if prev == curr {
        return "(no changes)".to_string();
    }
    let a: Vec<&str> = if prev.is_empty() {
        Vec::new()
    } else {
        prev.lines().collect()
    };
    let b: Vec<&str> = if curr.is_empty() {
        Vec::new()
    } else {
        curr.lines().collect()
    };

    // Trim shared prefix and suffix first to keep DP matrix tiny.
    let mut prefix = 0usize;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < (a.len() - prefix)
        && suffix < (b.len() - prefix)
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];

    let mut out = Vec::new();
    if a_mid.len().saturating_mul(b_mid.len()) <= 250_000 {
        let m = a_mid.len();
        let n = b_mid.len();
        let mut dp = vec![0usize; (m + 1) * (n + 1)];
        let stride = n + 1;
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                dp[i * stride + j] = if a_mid[i] == b_mid[j] {
                    dp[(i + 1) * stride + (j + 1)] + 1
                } else {
                    dp[(i + 1) * stride + j].max(dp[i * stride + (j + 1)])
                };
            }
        }
        let mut i = 0usize;
        let mut j = 0usize;
        while i < m && j < n {
            if a_mid[i] == b_mid[j] {
                i += 1;
                j += 1;
            } else if dp[(i + 1) * stride + j] >= dp[i * stride + (j + 1)] {
                out.push(format!("- {}", a_mid[i]));
                i += 1;
            } else {
                out.push(format!("+ {}", b_mid[j]));
                j += 1;
            }
        }
        while i < m {
            out.push(format!("- {}", a_mid[i]));
            i += 1;
        }
        while j < n {
            out.push(format!("+ {}", b_mid[j]));
            j += 1;
        }
    } else {
        for line in a_mid {
            out.push(format!("- {line}"));
        }
        for line in b_mid {
            out.push(format!("+ {line}"));
        }
    }

    if out.is_empty() {
        "(no changes)".to_string()
    } else {
        out.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(session_id: &str, frame_id: &str, bid: i64, name: &str) -> RefEntryDraft {
        RefEntryDraft {
            key: RefKey {
                session_id: session_id.to_string(),
                frame_id: frame_id.to_string(),
                backend_dom_node_id: bid,
            },
            role: "button".to_string(),
            name: name.to_string(),
            value: None,
            viewport_box: None,
            input_type: None,
        }
    }

    #[test]
    fn test_stable_refs_and_retirement_across_snapshots() {
        let mut store = SnapshotStore::new();

        // Snapshot 1: node 1 -> @e1, node 2 -> @e2.
        let snap1 = store.commit_entries(vec![
            draft("s1", "f1", 1, "One"),
            draft("s1", "f1", 2, "Two"),
        ]);
        assert_eq!(snap1[0].ref_id, "@e1");
        assert_eq!(snap1[1].ref_id, "@e2");

        // Snapshot 2: remove node 1, insert node 3 -> node 2 stays @e2, node 3 gets @e3 (never @e1).
        let snap2 = store.commit_entries(vec![
            draft("s1", "f1", 2, "Two"),
            draft("s1", "f1", 3, "Three"),
        ]);
        assert_eq!(snap2[0].ref_id, "@e2");
        assert_eq!(snap2[0].name, "Two");
        assert_eq!(snap2[1].ref_id, "@e3");
        assert_eq!(snap2[1].name, "Three");
        assert!(store.get("@e1").is_none());
        assert_eq!(store.get("@e2").unwrap().name, "Two");
        assert_eq!(store.get("@e3").unwrap().name, "Three");

        // Navigation resets counter back to @e1.
        store.reset_on_navigation();
        let snap3 = store.commit_entries(vec![draft("s1", "f1", 9, "Nine")]);
        assert_eq!(snap3[0].ref_id, "@e1");
    }

    #[test]
    fn test_delta_diff_compact() {
        let prev = "- button \"Alpha\" [@e1]\n- button \"Beta\" [@e2]\n- button \"Gamma\" [@e3]";
        let curr = "- button \"Alpha\" [@e1]\n- button \"Inserted\" [@e4]\n- button \"Beta\" [@e2]\n- button \"Gamma\" [@e3]";

        let delta = diff_lines(prev, curr);
        assert_eq!(delta, "+ - button \"Inserted\" [@e4]");
        assert!(!delta.contains("Alpha"));
        assert!(!delta.contains("Beta"));
        assert!(!delta.contains("Gamma"));
        assert_eq!(diff_lines(curr, curr), "(no changes)");
    }

    #[test]
    fn test_count_readable_words_latin_and_cjk() {
        assert_eq!(count_readable_words("hello world"), 2);
        assert_eq!(count_readable_words("拟人化浏览器自动化"), 5);
        assert_eq!(count_readable_words("  ...  "), 0);
        // 2 Latin words ("click", "now") + ceil(2 CJK chars / 1.8) = 2 + 2 = 4.
        assert_eq!(count_readable_words("click 按钮 now"), 4);
    }

    #[test]
    fn test_extract_handoff_texts_filters_roles_and_ignored() {
        let raw = serde_json::json!({
            "nodes": [
                {
                    "nodeId": "1",
                    "ignored": false,
                    "role": { "value": "StaticText" },
                    "name": { "value": "  Verify you are human  " }
                },
                {
                    "nodeId": "2",
                    "ignored": true,
                    "role": { "value": "StaticText" },
                    "name": { "value": "Hidden text" }
                },
                {
                    "nodeId": "3",
                    "ignored": false,
                    "role": { "value": "alert" },
                    "name": { "value": "Session expired" }
                },
                {
                    "nodeId": "4",
                    "ignored": false,
                    "role": { "value": "AlertDialog" },
                    "name": { "value": "Two-Factor Required" }
                },
                {
                    "nodeId": "5",
                    "ignored": false,
                    "role": { "value": "dialog" },
                    "name": { "value": "Sign in" }
                },
                {
                    "nodeId": "6",
                    "ignored": false,
                    "role": { "value": "heading" },
                    "name": { "value": "Security Check" }
                },
                {
                    "nodeId": "7",
                    "ignored": false,
                    "role": { "value": "checkbox" },
                    "name": { "value": "I am not a robot" }
                },
                {
                    "nodeId": "8",
                    "ignored": false,
                    "role": { "value": "button" },
                    "name": { "value": "Continue" }
                },
                {
                    "nodeId": "9",
                    "ignored": false,
                    "role": { "value": "heading" },
                    "name": { "value": "   " }
                }
            ]
        });

        let texts = extract_handoff_texts_from_ax(&raw);
        assert_eq!(
            texts,
            vec![
                "Verify you are human",
                "Session expired",
                "Two-Factor Required",
                "Sign in",
                "Security Check",
                "I am not a robot",
            ]
        );
    }

    #[test]
    fn test_find_focused_ax_role_name() {
        let raw = serde_json::json!({
            "nodes": [
                {
                    "nodeId": "1",
                    "ignored": true,
                    "role": { "value": "button" },
                    "name": { "value": "Ignored Focused" },
                    "properties": [
                        { "name": "focused", "value": { "value": true } }
                    ]
                },
                {
                    "nodeId": "2",
                    "ignored": false,
                    "role": { "value": "textbox" },
                    "name": { "value": "Prompt" },
                    "properties": [
                        { "name": "focused", "value": { "value": false } }
                    ]
                },
                {
                    "nodeId": "3",
                    "ignored": false,
                    "role": { "value": "button" },
                    "name": { "value": "Generate" },
                    "properties": [
                        { "name": "Focused", "value": { "value": true } }
                    ]
                }
            ]
        });

        assert_eq!(
            find_focused_ax_role_name(&raw),
            Some(("button".to_string(), "Generate".to_string()))
        );

        let unfocused = serde_json::json!({
            "nodes": [
                {
                    "nodeId": "1",
                    "ignored": false,
                    "role": { "value": "button" },
                    "name": { "value": "Submit" },
                    "properties": [
                        { "name": "focused", "value": { "value": false } }
                    ]
                }
            ]
        });
        assert_eq!(find_focused_ax_role_name(&unfocused), None);
    }

    #[test]
    fn test_snapshot_result_json_omits_observed_signal_fields() {
        let res = SnapshotResult {
            url: "https://example.com".to_string(),
            title: "Example".to_string(),
            viewport: (1280.0, 720.0),
            dpr: 2.0,
            readable_words: 12,
            text: "- button \"Go\" [@e1]".to_string(),
            is_delta: false,
            ref_count: 1,
            observed_urls: vec!["https://example.com".to_string()],
            observed_ax_texts: vec!["Go".to_string()],
        };

        let val = serde_json::to_value(&res).unwrap();
        let obj = val.as_object().unwrap();
        assert!(!obj.contains_key("observed_urls"));
        assert!(!obj.contains_key("observed_ax_texts"));
        assert_eq!(obj.len(), 8);
    }

    #[test]
    fn test_extract_landmarks_prioritizes_portal_overlays_and_menu_roles() {
        let mut nodes: Vec<Value> = (0..50)
            .map(|i| {
                serde_json::json!({
                    "ignored": false,
                    "role": { "value": "button" },
                    "name": { "value": format!("Background {i}") }
                })
            })
            .collect();
        nodes.push(serde_json::json!({
            "ignored": false,
            "role": { "value": "dialog" },
            "name": { "value": "Export settings" }
        }));
        nodes.push(serde_json::json!({
            "ignored": false,
            "role": { "value": "menuitem" },
            "name": { "value": "Delete" }
        }));
        nodes.push(serde_json::json!({
            "ignored": false,
            "role": { "value": "menuitemradio" },
            "name": { "value": "4K" }
        }));
        nodes.push(serde_json::json!({
            "ignored": false,
            "role": { "value": "menuitemcheckbox" },
            "name": { "value": "Include audio" }
        }));
        let raw = serde_json::json!({ "nodes": nodes });

        let landmarks = extract_landmarks_from_ax(&raw, MAX_CAPTURE_LANDMARKS);
        assert_eq!(landmarks.len(), MAX_CAPTURE_LANDMARKS);
        assert!(landmarks.contains(&ExploreLandmark {
            role: "dialog".to_string(),
            name: "Export settings".to_string(),
        }));
        assert!(landmarks.contains(&ExploreLandmark {
            role: "menuitem".to_string(),
            name: "Delete".to_string(),
        }));
        assert!(landmarks.contains(&ExploreLandmark {
            role: "menuitemradio".to_string(),
            name: "4K".to_string(),
        }));
        assert!(landmarks.contains(&ExploreLandmark {
            role: "menuitemcheckbox".to_string(),
            name: "Include audio".to_string(),
        }));

        let interactive = extract_interactive_elements_from_ax(&raw);
        assert!(
            interactive
                .iter()
                .any(|e| e.role == "menuitemradio" && e.name == "4K")
        );
        assert!(
            interactive
                .iter()
                .any(|e| e.role == "menuitemcheckbox" && e.name == "Include audio")
        );
    }
}
