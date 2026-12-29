use std::collections::HashMap;

use serde_json::{Value, json};

use crate::cdp::{CdpClient, FrameSessionTree, is_session_gone_error};
use crate::error::{AppError, ErrorCode};
use crate::human::{HumanEngine, InputDriver, Rect};
use crate::snapshot::tree::{
    FrameTransform, RefEntry, SnapshotStore, extract_quad_rect, intersect_rect,
    parse_layout_metrics, parse_scroll_offset, resolve_frame_transform, translate_and_clip,
};

const MAX_SCROLL_BURSTS: usize = 8;
const SCROLL_FALLBACK_STALL_BURSTS: usize = 2;
const MAX_HIT_TEST_SAMPLES: usize = 3;
const SCROLL_BAND_TOP_RATIO: f64 = 0.20;
const SCROLL_BAND_BOTTOM_RATIO: f64 = 0.75;
const SCROLL_TARGET_RATIO: f64 = 0.45;
const MAX_SCROLL_STEP_PX: f64 = 600.0;

const TYPO_SUPPRESSED_TYPES: &[&str] = &["password", "number", "email", "url", "tel", "date"];

/// Verified interactive target returned by [`resolve_and_guard_target`].
#[derive(Debug, Clone)]
pub struct GuardedTarget {
    pub entry: RefEntry,
    pub target_point: (f64, f64),
    pub box_rect: Rect,
    pub suppress_typos: bool,
    pub nearby_scan_hint: Option<(f64, f64)>,
}

/// Performs pre-action drift resolution, humanized scrolling into view, two-stage OOPIF occlusion
/// hit-testing, and input-type typo-suppression detection using pure CDP calls.
pub async fn resolve_and_guard_target(
    cdp: &CdpClient,
    frame_tree: &FrameSessionTree,
    store: &SnapshotStore,
    human: &mut HumanEngine,
    driver: &dyn InputDriver,
    ref_id: &str,
) -> Result<GuardedTarget, AppError> {
    let entry = store.get(ref_id).cloned().ok_or_else(|| {
        AppError::new(ErrorCode::UnknownRef, format!("unknown ref: {ref_id}"))
            .with_hint("Run `manual-browser snapshot` to inspect available refs.")
    })?;

    if frame_tree.is_target_gone() {
        return Err(AppError::new(
            ErrorCode::TabGone,
            format!("pinned tab {} is gone", frame_tree.target_id()),
        )
        .with_hint("Run `manual-browser tab new` or switch to another owned tab."));
    }

    if frame_tree.main_nav_generation() != store.last_nav_generation() {
        return Err(AppError::new(
            ErrorCode::StaleRef,
            format!(
                "ref {ref_id} belongs to an older navigation generation ({} != {})",
                store.last_nav_generation(),
                frame_tree.main_nav_generation()
            ),
        )
        .with_hint(
            "Main frame navigated since the last snapshot; re-run `manual-browser snapshot`.",
        ));
    }

    if !frame_tree.has_session(&entry.key.session_id) {
        return Err(AppError::new(
            ErrorCode::StaleRef,
            format!(
                "ref {ref_id} belongs to detached session {}",
                entry.key.session_id
            ),
        )
        .with_hint("Re-run `manual-browser snapshot` to refresh refs."));
    }

    let main_sid = frame_tree.page_session_id();
    let metrics = cdp.page_get_layout_metrics(main_sid).await?;
    let ((vw, vh), _dpr) = parse_layout_metrics(&metrics);
    let viewport_rect = Rect {
        x: 0.0,
        y: 0.0,
        width: vw,
        height: vh,
    };

    human.ensure_cursor_initialized(vw, vh);

    let mut used_scroll_into_view = false;
    let (mut transform, mut iframe_visible) =
        match query_target_box(cdp, frame_tree, &entry, ref_id).await? {
            BoxQuery::Visible(tr, rect) => (tr, rect),
            BoxQuery::ClippedByIframe => {
                used_scroll_into_view = true;
                scroll_into_view_or_stale(cdp, &entry, ref_id).await?;
                match query_target_box(cdp, frame_tree, &entry, ref_id).await? {
                    BoxQuery::Visible(tr, rect) => (tr, rect),
                    BoxQuery::ClippedByIframe => {
                        return Err(AppError::new(
                        ErrorCode::StaleRef,
                        format!(
                            "ref {ref_id} is clipped outside its ancestor iframe after scrolling"
                        ),
                    )
                    .with_hint("Re-run `manual-browser snapshot` to refresh refs."));
                    }
                }
            }
        };

    // Scroll into the [20%, 75%] vertical reading band if needed.
    let mut stalled_bursts = 0usize;
    for _ in 0..MAX_SCROLL_BURSTS {
        let cx = iframe_visible.x + iframe_visible.width * 0.5;
        let cy = iframe_visible.y + iframe_visible.height * 0.5;
        let in_y_band = cy >= vh * SCROLL_BAND_TOP_RATIO && cy <= vh * SCROLL_BAND_BOTTOM_RATIO;
        let in_x_band = cx >= 0.0 && cx <= vw;
        if in_y_band && in_x_band {
            break;
        }

        let dy = if in_y_band {
            0.0
        } else {
            (cy - vh * SCROLL_TARGET_RATIO).clamp(-MAX_SCROLL_STEP_PX, MAX_SCROLL_STEP_PX)
        };
        let dx = if in_x_band {
            0.0
        } else {
            (cx - vw * 0.5).clamp(-MAX_SCROLL_STEP_PX, MAX_SCROLL_STEP_PX)
        };

        let prev_center = (cx, cy);
        human.scroll_pulsed(driver, dx, dy).await?;

        let (next_transform, next_box) = match query_target_box(cdp, frame_tree, &entry, ref_id)
            .await?
        {
            BoxQuery::Visible(tr, rect) => (tr, rect),
            BoxQuery::ClippedByIframe => {
                if !used_scroll_into_view {
                    used_scroll_into_view = true;
                    scroll_into_view_or_stale(cdp, &entry, ref_id).await?;
                    match query_target_box(cdp, frame_tree, &entry, ref_id).await? {
                        BoxQuery::Visible(tr, rect) => (tr, rect),
                        BoxQuery::ClippedByIframe => {
                            return Err(AppError::new(
                                ErrorCode::StaleRef,
                                format!("ref {ref_id} is clipped outside its ancestor iframe after scrolling"),
                            )
                            .with_hint("Re-run `manual-browser snapshot` to refresh refs."));
                        }
                    }
                } else {
                    return Err(AppError::new(
                        ErrorCode::StaleRef,
                        format!(
                            "ref {ref_id} is clipped outside its ancestor iframe or has zero area"
                        ),
                    )
                    .with_hint("Re-run `manual-browser snapshot` to refresh refs."));
                }
            }
        };
        let next_cx = next_box.x + next_box.width * 0.5;
        let next_cy = next_box.y + next_box.height * 0.5;
        let moved = (next_cx - prev_center.0).hypot(next_cy - prev_center.1);
        transform = next_transform;
        iframe_visible = next_box;

        if moved < 1.0 {
            stalled_bursts += 1;
            if stalled_bursts >= SCROLL_FALLBACK_STALL_BURSTS && !used_scroll_into_view {
                used_scroll_into_view = true;
                scroll_into_view_or_stale(cdp, &entry, ref_id).await?;
                let (after_transform, after_box) = match query_target_box(
                    cdp, frame_tree, &entry, ref_id,
                )
                .await?
                {
                    BoxQuery::Visible(tr, rect) => (tr, rect),
                    BoxQuery::ClippedByIframe => {
                        return Err(AppError::new(
                                ErrorCode::StaleRef,
                                format!("ref {ref_id} is clipped outside its ancestor iframe after scrolling"),
                            )
                            .with_hint("Re-run `manual-browser snapshot` to refresh refs."));
                    }
                };
                let after_cx = after_box.x + after_box.width * 0.5;
                let after_cy = after_box.y + after_box.height * 0.5;
                let after_moved = (after_cx - prev_center.0).hypot(after_cy - prev_center.1);
                transform = after_transform;
                iframe_visible = after_box;
                if after_moved < 1.0 && intersect_rect(iframe_visible, viewport_rect).is_some() {
                    break;
                }
            } else if used_scroll_into_view
                && intersect_rect(iframe_visible, viewport_rect).is_some()
            {
                break;
            }
        } else {
            stalled_bursts = 0;
        }
    }

    let visible_box = intersect_rect(iframe_visible, viewport_rect).ok_or_else(|| {
        AppError::new(
            ErrorCode::StaleRef,
            format!("ref {ref_id} is outside the active viewport after scrolling"),
        )
        .with_hint("Re-run `manual-browser snapshot` to refresh refs.")
    })?;

    // Query live per-session scroll offsets AFTER scrolling settles because Chrome's
    // DOM.getBoxModel is viewport-relative while DOM.getNodeForLocation is document-relative.
    let mut scroll_offsets: HashMap<String, (f64, f64)> = HashMap::new();
    for hop in &transform.owner_chain {
        if !scroll_offsets.contains_key(&hop.parent_session_id) {
            let offset = query_session_scroll_offset(cdp, &hop.parent_session_id).await?;
            scroll_offsets.insert(hop.parent_session_id.clone(), offset);
        }
    }
    if !scroll_offsets.contains_key(&entry.key.session_id) {
        let offset = query_session_scroll_offset(cdp, &entry.key.session_id).await?;
        scroll_offsets.insert(entry.key.session_id.clone(), offset);
    }

    // Two-stage hit-test occlusion check across up to 3 sampled safe inner points.
    let mut last_obstruction: Option<ObstructionInfo> = None;
    let mut verified_point: Option<(f64, f64)> = None;

    for _ in 0..MAX_HIT_TEST_SAMPLES {
        let candidate = human.sample_box_point(visible_box);
        match verify_hit_test(cdp, &entry, &transform, &scroll_offsets, candidate).await? {
            Ok(()) => {
                verified_point = Some(candidate);
                break;
            }
            Err(info) => {
                last_obstruction = Some(info);
            }
        }
    }

    let target_point = match verified_point {
        Some(pt) => pt,
        None => {
            let obs = last_obstruction.unwrap_or_else(|| ObstructionInfo {
                session_id: entry.key.session_id.clone(),
                backend_node_id: None,
                description: "unknown element".to_string(),
                stage: "target".to_string(),
            });
            return Err(AppError::new(
                ErrorCode::Occluded,
                format!(
                    "ref {ref_id} is occluded at {} stage by {}",
                    obs.stage, obs.description
                ),
            )
            .with_hint(
                "Dismiss or close the obstructing element, or re-run `manual-browser snapshot`.",
            )
            .with_details(json!({
                "ref_id": ref_id,
                "stage": obs.stage,
                "session_id": obs.session_id,
                "obstructing_backend_node_id": obs.backend_node_id,
                "obstructing_element": obs.description,
            })));
        }
    };

    let live_input_type = detect_input_type(cdp, &entry).await?;
    let effective_input_type = live_input_type.or_else(|| entry.input_type.clone());
    let suppress_typos = should_suppress_typos(&entry.role, effective_input_type.as_deref());

    let mut updated_entry = entry;
    updated_entry.viewport_box = Some(visible_box);
    updated_entry.input_type = effective_input_type;

    let nearby_scan_hint = find_nearby_scan_hint(store, ref_id, visible_box);

    Ok(GuardedTarget {
        entry: updated_entry,
        target_point,
        box_rect: visible_box,
        suppress_typos,
        nearby_scan_hint,
    })
}

enum BoxQuery {
    Visible(FrameTransform, Rect),
    /// Node has a valid non-empty local box, but is currently clipped outside an ancestor iframe.
    ClippedByIframe,
}

async fn scroll_into_view_or_stale(
    cdp: &CdpClient,
    entry: &RefEntry,
    ref_id: &str,
) -> Result<(), AppError> {
    cdp.dom_scroll_into_view_if_needed(&entry.key.session_id, entry.key.backend_dom_node_id)
        .await
        .map_err(|e| {
            AppError::new(
                ErrorCode::StaleRef,
                format!("failed to scroll ref {ref_id} into view: {}", e.message),
            )
            .with_hint("Re-run `manual-browser snapshot` to refresh refs.")
        })
}

async fn query_target_box(
    cdp: &CdpClient,
    frame_tree: &FrameSessionTree,
    entry: &RefEntry,
    ref_id: &str,
) -> Result<BoxQuery, AppError> {
    let transform = resolve_frame_transform(cdp, frame_tree, &entry.key.session_id).await?;
    let box_res = cdp
        .dom_get_box_model(&entry.key.session_id, entry.key.backend_dom_node_id)
        .await
        .map_err(|e| {
            AppError::new(
                ErrorCode::StaleRef,
                format!("DOM.getBoxModel failed for ref {ref_id}: {}", e.message),
            )
            .with_hint("Re-run `manual-browser snapshot` to refresh refs.")
        })?;
    let local_rect = extract_quad_rect(&box_res, true).ok_or_else(|| {
        AppError::new(
            ErrorCode::StaleRef,
            format!("ref {ref_id} has an empty or detached box model"),
        )
        .with_hint("Re-run `manual-browser snapshot` to refresh refs.")
    })?;
    match translate_and_clip(local_rect, &transform) {
        Some(rect) => Ok(BoxQuery::Visible(transform, rect)),
        None => Ok(BoxQuery::ClippedByIframe),
    }
}

#[derive(Debug, Clone)]
struct ObstructionInfo {
    session_id: String,
    backend_node_id: Option<i64>,
    description: String,
    stage: String,
}

async fn query_session_scroll_offset(
    cdp: &CdpClient,
    session_id: &str,
) -> Result<(f64, f64), AppError> {
    match cdp.page_get_layout_metrics(session_id).await {
        Ok(metrics) => Ok(parse_scroll_offset(&metrics)),
        Err(err) if is_session_gone_error(&err) => Err(AppError::new(
            ErrorCode::StaleRef,
            format!(
                "session {session_id} detached during layout metrics lookup: {}",
                err.message
            ),
        )
        .with_hint("Re-run `manual-browser snapshot` to refresh refs.")),
        Err(_) => Ok((0.0, 0.0)),
    }
}

async fn verify_hit_test(
    cdp: &CdpClient,
    entry: &RefEntry,
    transform: &FrameTransform,
    scroll_offsets: &HashMap<String, (f64, f64)>,
    point: (f64, f64),
) -> Result<Result<(), ObstructionInfo>, AppError> {
    // Stage 1: Verify every ancestor iframe owner is unobstructed in its parent session.
    for hop in &transform.owner_chain {
        let (parent_sx, parent_sy) = scroll_offsets
            .get(&hop.parent_session_id)
            .copied()
            .unwrap_or((0.0, 0.0));
        let px = (point.0 - hop.parent_offset_x + parent_sx).round() as i64;
        let py = (point.1 - hop.parent_offset_y + parent_sy).round() as i64;
        let hit = cdp
            .dom_get_node_for_location(&hop.parent_session_id, px, py, true)
            .await
            .map_err(|e| {
                if is_session_gone_error(&e) {
                    AppError::new(
                        ErrorCode::StaleRef,
                        format!(
                            "parent session {} detached during hit-test: {}",
                            hop.parent_session_id, e.message
                        ),
                    )
                    .with_hint("Re-run `manual-browser snapshot` to refresh refs.")
                } else {
                    e
                }
            })?;
        let hit_bid = hit.get("backendNodeId").and_then(Value::as_i64);
        let matches = match hit_bid {
            Some(bid) => {
                is_same_or_descendant(cdp, &hop.parent_session_id, hop.owner_backend_node_id, bid)
                    .await?
            }
            None => false,
        };
        if !matches {
            let description = describe_obstruction(cdp, &hop.parent_session_id, hit_bid).await;
            return Ok(Err(ObstructionInfo {
                session_id: hop.parent_session_id.clone(),
                backend_node_id: hit_bid,
                description,
                stage: "outer".to_string(),
            }));
        }
    }

    // Stage 2: Verify target element is unobstructed in its owning session.
    let (target_sx, target_sy) = scroll_offsets
        .get(&entry.key.session_id)
        .copied()
        .unwrap_or((0.0, 0.0));
    let lx = (point.0 - transform.offset_x + target_sx).round() as i64;
    let ly = (point.1 - transform.offset_y + target_sy).round() as i64;
    let hit = cdp
        .dom_get_node_for_location(&entry.key.session_id, lx, ly, true)
        .await
        .map_err(|e| {
            if is_session_gone_error(&e) {
                AppError::new(
                    ErrorCode::StaleRef,
                    format!(
                        "owning session {} detached during hit-test: {}",
                        entry.key.session_id, e.message
                    ),
                )
                .with_hint("Re-run `manual-browser snapshot` to refresh refs.")
            } else {
                e
            }
        })?;
    let hit_bid = hit.get("backendNodeId").and_then(Value::as_i64);
    let matches = match hit_bid {
        Some(bid) => {
            is_same_or_descendant(
                cdp,
                &entry.key.session_id,
                entry.key.backend_dom_node_id,
                bid,
            )
            .await?
        }
        None => false,
    };
    if !matches {
        let description = describe_obstruction(cdp, &entry.key.session_id, hit_bid).await;
        return Ok(Err(ObstructionInfo {
            session_id: entry.key.session_id.clone(),
            backend_node_id: hit_bid,
            description,
            stage: "inner".to_string(),
        }));
    }

    Ok(Ok(()))
}

async fn is_same_or_descendant(
    cdp: &CdpClient,
    session_id: &str,
    expected_backend_id: i64,
    hit_backend_id: i64,
) -> Result<bool, AppError> {
    if expected_backend_id == hit_backend_id {
        return Ok(true);
    }
    let res = cdp
        .send(
            Some(session_id),
            "DOM.describeNode",
            json!({
                "backendNodeId": expected_backend_id,
                "depth": -1,
                "pierce": true,
            }),
        )
        .await;
    let val = match res {
        Ok(v) => v,
        Err(err) if is_session_gone_error(&err) => {
            return Err(AppError::new(
                ErrorCode::StaleRef,
                format!(
                    "session {session_id} detached during hit-test descendant check: {}",
                    err.message
                ),
            )
            .with_hint("Re-run `manual-browser snapshot` to refresh refs."));
        }
        Err(_) => return Ok(false),
    };
    let Some(root) = val.get("node") else {
        return Ok(false);
    };
    Ok(subtree_contains_backend_id(root, hit_backend_id))
}

fn subtree_contains_backend_id(node: &Value, target_bid: i64) -> bool {
    if node.get("backendNodeId").and_then(Value::as_i64) == Some(target_bid) {
        return true;
    }
    for key in ["children", "shadowRoots"] {
        if let Some(arr) = node.get(key).and_then(Value::as_array) {
            for child in arr {
                if subtree_contains_backend_id(child, target_bid) {
                    return true;
                }
            }
        }
    }
    false
}

async fn describe_obstruction(
    cdp: &CdpClient,
    session_id: &str,
    backend_node_id: Option<i64>,
) -> String {
    let Some(bid) = backend_node_id else {
        return "unknown element (no backendNodeId)".to_string();
    };
    let Ok(val) = cdp.dom_describe_node(session_id, bid).await else {
        return format!("backendNodeId={bid}");
    };
    let Some(node) = val.get("node") else {
        return format!("backendNodeId={bid}");
    };
    let tag = node
        .get("localName")
        .or_else(|| node.get("nodeName"))
        .and_then(Value::as_str)
        .unwrap_or("element")
        .to_ascii_lowercase();
    let attrs = parse_attributes(node.get("attributes"));
    let mut parts = vec![tag];
    if let Some(id) = find_attr(&attrs, "id") {
        if !id.is_empty() {
            parts.push(format!("#{id}"));
        }
    }
    if let Some(role) = find_attr(&attrs, "role") {
        if !role.is_empty() {
            parts.push(format!("[role={role}]"));
        }
    }
    if let Some(aria) = find_attr(&attrs, "aria-label") {
        if !aria.is_empty() {
            parts.push(format!("\"{aria}\""));
        }
    }
    parts.push(format!("(backendNodeId={bid})"));
    parts.join(" ")
}

async fn detect_input_type(cdp: &CdpClient, entry: &RefEntry) -> Result<Option<String>, AppError> {
    let res = cdp
        .dom_describe_node(&entry.key.session_id, entry.key.backend_dom_node_id)
        .await;
    let val = match res {
        Ok(v) => v,
        Err(err) if is_session_gone_error(&err) => {
            return Err(AppError::new(
                ErrorCode::StaleRef,
                format!(
                    "owning session {} detached during describeNode: {}",
                    entry.key.session_id, err.message
                ),
            )
            .with_hint("Re-run `manual-browser snapshot` to refresh refs."));
        }
        Err(_) => return Ok(None),
    };
    let Some(node) = val.get("node") else {
        return Ok(None);
    };
    let mut attrs = parse_attributes(node.get("attributes"));
    if attrs.is_empty() {
        if let Some(node_id) = node.get("nodeId").and_then(Value::as_i64) {
            if node_id > 0 {
                if let Ok(fetched) = cdp.dom_get_attributes(&entry.key.session_id, node_id).await {
                    attrs = fetched;
                }
            }
        }
    }
    Ok(find_attr(&attrs, "type").map(|s| s.to_ascii_lowercase()))
}

fn should_suppress_typos(role: &str, input_type: Option<&str>) -> bool {
    if role.eq_ignore_ascii_case("spinbutton") {
        return true;
    }
    match input_type {
        Some(t) => TYPO_SUPPRESSED_TYPES.contains(&t.to_ascii_lowercase().as_str()),
        None => false,
    }
}

fn parse_attributes(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn find_attr<'a>(attrs: &'a [String], name: &str) -> Option<&'a str> {
    let mut i = 0usize;
    while i + 1 < attrs.len() {
        if attrs[i].eq_ignore_ascii_case(name) {
            return Some(attrs[i + 1].as_str());
        }
        i += 2;
    }
    None
}

fn find_nearby_scan_hint(
    store: &SnapshotStore,
    target_ref: &str,
    target_box: Rect,
) -> Option<(f64, f64)> {
    let tx = target_box.x + target_box.width * 0.5;
    let ty = target_box.y + target_box.height * 0.5;

    let mut best: Option<(f64, (f64, f64))> = None;
    for candidate in store.entries() {
        if candidate.ref_id == target_ref {
            continue;
        }
        let Some(rect) = candidate.viewport_box else {
            continue;
        };
        let cx = rect.x + rect.width * 0.5;
        let cy = rect.y + rect.height * 0.5;
        let dist = (cx - tx).hypot(cy - ty);
        if (20.0..=280.0).contains(&dist) {
            match best {
                Some((best_dist, _)) if dist >= best_dist => {}
                _ => best = Some((dist, (cx, cy))),
            }
        }
    }
    best.map(|(_, pt)| pt)
}
