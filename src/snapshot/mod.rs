pub mod annotate;
pub mod font;
pub mod guard;
pub mod tree;

pub use annotate::annotate_png;
pub use guard::{GuardedTarget, resolve_and_guard_target};
pub use tree::{
    LiveAuditSnapshot, PageSignals, RefEntry, RefKey, SnapshotOpts, SnapshotResult, SnapshotStore,
    capture_snapshot, collect_focused_ax_node, collect_live_page_audit_snapshot,
    collect_page_signals, count_readable_words, diff_lines, extract_handoff_texts_from_ax,
    extract_interactive_elements_from_ax, extract_landmarks_from_ax, find_focused_ax_role_name,
};
