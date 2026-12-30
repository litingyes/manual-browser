use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

use crate::config::SessionId;
use crate::daemon::ipc::ensure_private_dir;
use crate::error::{AppError, ErrorCode};
use crate::preset::lint::{contains_secret_or_token, strip_invisible_and_bidi};

pub(crate) const MAX_EXPLORE_TEXT_CHARS: usize = 120;
const MAX_NOTABLE_LABELS: usize = 20;
pub const MAX_CAPTURE_LANDMARKS: usize = 40;
pub const MAX_DELTA_ITEMS: usize = 12;

/// Returns the per-session sanitized exploration journal path (`<home>/explore/<session>.jsonl`).
pub fn explore_journal_path(home: &Path, session: &SessionId) -> PathBuf {
    home.join("explore")
        .join(format!("{}.jsonl", session.as_str()))
}

/// Strips invisible/BiDi chars, flattens control chars, and truncates to `max_chars` Unicode scalar values.
pub(crate) fn sanitize_short_text(raw: &str, max_chars: usize) -> String {
    strip_invisible_and_bidi(raw)
        .chars()
        .map(|ch| {
            if ch == '\n' || ch == '\r' || ch == '\t' || ch.is_control() {
                ' '
            } else {
                ch
            }
        })
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Sanitizes a UI label/title/note and drops it completely if it matches concrete secret/token patterns.
pub(crate) fn sanitize_safe_text(raw: &str, max_chars: usize) -> Option<String> {
    if contains_secret_or_token(raw) {
        return None;
    }
    let cleaned = sanitize_short_text(raw, max_chars);
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Computes bounded `(added, removed)` landmark differences between two normalized key slices.
pub fn compute_landmark_delta(prev: &[String], curr: &[String]) -> (Vec<String>, Vec<String>) {
    let prev_set: HashSet<&str> = prev.iter().map(String::as_str).collect();
    let curr_set: HashSet<&str> = curr.iter().map(String::as_str).collect();

    let mut added = Vec::new();
    let mut seen_added = HashSet::new();
    for item in curr {
        if !prev_set.contains(item.as_str()) && seen_added.insert(item.as_str()) {
            added.push(item.clone());
            if added.len() >= MAX_DELTA_ITEMS {
                break;
            }
        }
    }

    let mut removed = Vec::new();
    let mut seen_removed = HashSet::new();
    for item in prev {
        if !curr_set.contains(item.as_str()) && seen_removed.insert(item.as_str()) {
            removed.push(item.clone());
            if removed.len() >= MAX_DELTA_ITEMS {
                break;
            }
        }
    }

    (added, removed)
}

/// Redacts a URL path string by stripping any `?query`/`#fragment`, control characters, and replacing ID/token segments with `*`.
pub(crate) fn redact_path_string(raw_path: &str) -> String {
    let cleaned: String = raw_path.chars().filter(|ch| !ch.is_control()).collect();
    let without_query = cleaned.split(['?', '#']).next().unwrap_or("").trim();
    if without_query.is_empty() || without_query == "/" {
        return "/".to_string();
    }

    let normalized = if without_query.starts_with('/') {
        without_query.to_string()
    } else {
        format!("/{without_query}")
    };

    let redacted_segments: Vec<&str> = normalized
        .split('/')
        .map(|seg| {
            if seg.is_empty() {
                ""
            } else if is_id_or_token_segment(seg) {
                "*"
            } else {
                seg
            }
        })
        .collect();

    let joined = redacted_segments.join("/");
    if joined.is_empty() {
        "/".to_string()
    } else {
        joined
    }
}

fn is_id_or_token_segment(seg: &str) -> bool {
    if seg == "*" {
        return true;
    }
    if seg.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    if Uuid::parse_str(seg).is_ok() {
        return true;
    }
    if let Some((_, suffix)) = seg.split_once(['_', '-']) {
        if Uuid::parse_str(suffix).is_ok() {
            return true;
        }
    }
    if seg.len() >= 16
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'=' | b'~'))
    {
        if seg.bytes().all(|b| b.is_ascii_hexdigit()) {
            return true;
        }
        let has_digit = seg.bytes().any(|b| b.is_ascii_digit());
        let has_upper = seg.bytes().any(|b| b.is_ascii_uppercase());
        let has_lower = seg.bytes().any(|b| b.is_ascii_lowercase());
        let has_alpha = has_upper || has_lower;
        if (has_digit && has_alpha) || (has_upper && has_lower) {
            return true;
        }
    }
    false
}

/// Redacts a raw URL into `(lowercase_host, redacted_path_pattern)` for privacy-safe exploration logging.
///
/// Strips `?query` and `#fragment` components, rejects non-HTTP(S) schemes (`about:blank`, `data:`,
/// `javascript:`, etc.), and replaces UUIDs, pure numeric segments, and `>=16`-char hex/token segments
/// with `*`.
pub fn redact_url_for_explore(raw_url: &str) -> Option<(String, String)> {
    let parsed = Url::parse(raw_url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.trim();
    if host.is_empty() {
        return None;
    }
    let redacted_path = redact_path_string(parsed.path());
    Some((host.to_ascii_lowercase(), redacted_path))
}

pub(crate) fn sanitize_host(raw_host: &str) -> String {
    let cleaned: String = raw_host.chars().filter(|ch| !ch.is_control()).collect();
    cleaned
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

/// Compact accessibility landmark descriptor recorded during exploration (`role` + `name` only).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ExploreLandmark {
    pub role: String,
    pub name: String,
}

impl ExploreLandmark {
    /// Returns the compact `"<role>: <name>"` key used for delta diffs.
    pub fn delta_key(&self) -> String {
        format!("{}: {}", self.role, self.name)
    }
}

/// Privacy-safe exploration journal event.
///
/// Intentionally contains zero form-input text (`fill`/`type`), `get value` strings, cookies,
/// auth headers, or URL query/fragment payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExploreEvent {
    Nav {
        ts_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
        command: String,
        host: String,
        path_pattern: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        delta_added: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        delta_removed: Vec<String>,
    },
    Interaction {
        ts_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
        command: String,
        host: String,
        path_pattern: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_host: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_path_pattern: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        delta_added: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        delta_removed: Vec<String>,
    },
    SnapshotSummary {
        ts_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
        host: String,
        path_pattern: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        ref_count: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notable_labels: Vec<String>,
    },
    Capture {
        ts_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
        host: String,
        path_pattern: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        ref_count: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        landmarks: Vec<ExploreLandmark>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        delta_added: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        delta_removed: Vec<String>,
    },
    Wait {
        ts_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
        host: String,
        path_pattern: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wait_text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wait_ms: Option<u64>,
        matched: bool,
    },
    Signal {
        ts_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
        host: String,
        path_pattern: String,
        signal: String,
    },
}

fn sanitize_delta_vec(items: Vec<String>) -> Vec<String> {
    items
        .into_iter()
        .filter_map(|item| sanitize_safe_text(&item, MAX_EXPLORE_TEXT_CHARS))
        .take(MAX_DELTA_ITEMS)
        .collect()
}

fn sanitize_landmarks(items: Vec<ExploreLandmark>) -> Vec<ExploreLandmark> {
    items
        .into_iter()
        .filter_map(|lm| {
            let role = sanitize_short_text(&lm.role, MAX_EXPLORE_TEXT_CHARS).to_ascii_lowercase();
            let name = sanitize_safe_text(&lm.name, MAX_EXPLORE_TEXT_CHARS)?;
            (!role.is_empty()).then_some(ExploreLandmark { role, name })
        })
        .take(MAX_CAPTURE_LANDMARKS)
        .collect()
}

impl ExploreEvent {
    /// Returns the optional monotonic sequence number of this event.
    pub fn seq(&self) -> Option<u64> {
        match self {
            Self::Nav { seq, .. }
            | Self::Interaction { seq, .. }
            | Self::SnapshotSummary { seq, .. }
            | Self::Capture { seq, .. }
            | Self::Wait { seq, .. }
            | Self::Signal { seq, .. } => *seq,
        }
    }

    /// Sets the sequence number when not already assigned.
    fn assign_seq_if_none(&mut self, next_seq: u64) -> u64 {
        let slot = match self {
            Self::Nav { seq, .. }
            | Self::Interaction { seq, .. }
            | Self::SnapshotSummary { seq, .. }
            | Self::Capture { seq, .. }
            | Self::Wait { seq, .. }
            | Self::Signal { seq, .. } => seq,
        };
        match *slot {
            Some(existing) => existing.saturating_add(1).max(next_seq),
            None => {
                *slot = Some(next_seq);
                next_seq.saturating_add(1)
            }
        }
    }

    /// Returns a sanitized copy of this event with redacted paths, stripped `Cf`/BiDi chars, and secret scrubbing.
    pub(crate) fn sanitized(self) -> Self {
        match self {
            Self::Nav {
                ts_ms,
                seq,
                command,
                host,
                path_pattern,
                title,
                interval_ms,
                delta_added,
                delta_removed,
            } => Self::Nav {
                ts_ms,
                seq,
                command: sanitize_short_text(&command, MAX_EXPLORE_TEXT_CHARS),
                host: sanitize_host(&host),
                path_pattern: redact_path_string(&path_pattern),
                title: title.and_then(|t| sanitize_safe_text(&t, MAX_EXPLORE_TEXT_CHARS)),
                interval_ms,
                delta_added: sanitize_delta_vec(delta_added),
                delta_removed: sanitize_delta_vec(delta_removed),
            },
            Self::Interaction {
                ts_ms,
                seq,
                command,
                host,
                path_pattern,
                after_host,
                after_path_pattern,
                role,
                name,
                input_type,
                key,
                interval_ms,
                delta_added,
                delta_removed,
            } => Self::Interaction {
                ts_ms,
                seq,
                command: sanitize_short_text(&command, MAX_EXPLORE_TEXT_CHARS),
                host: sanitize_host(&host),
                path_pattern: redact_path_string(&path_pattern),
                after_host: after_host
                    .map(|h| sanitize_host(&h))
                    .filter(|h| !h.is_empty()),
                after_path_pattern: after_path_pattern
                    .map(|p| redact_path_string(&p))
                    .filter(|p| !p.is_empty()),
                role: role
                    .map(|r| sanitize_short_text(&r, MAX_EXPLORE_TEXT_CHARS).to_ascii_lowercase())
                    .filter(|r| !r.is_empty()),
                name: name.and_then(|n| sanitize_safe_text(&n, MAX_EXPLORE_TEXT_CHARS)),
                input_type: input_type
                    .map(|t| sanitize_short_text(&t, MAX_EXPLORE_TEXT_CHARS).to_ascii_lowercase())
                    .filter(|t| !t.is_empty()),
                key: key.and_then(|k| sanitize_safe_text(&k, MAX_EXPLORE_TEXT_CHARS)),
                interval_ms,
                delta_added: sanitize_delta_vec(delta_added),
                delta_removed: sanitize_delta_vec(delta_removed),
            },
            Self::SnapshotSummary {
                ts_ms,
                seq,
                host,
                path_pattern,
                title,
                ref_count,
                notable_labels,
            } => Self::SnapshotSummary {
                ts_ms,
                seq,
                host: sanitize_host(&host),
                path_pattern: redact_path_string(&path_pattern),
                title: title.and_then(|t| sanitize_safe_text(&t, MAX_EXPLORE_TEXT_CHARS)),
                ref_count,
                notable_labels: notable_labels
                    .into_iter()
                    .filter_map(|label| sanitize_safe_text(&label, MAX_EXPLORE_TEXT_CHARS))
                    .take(MAX_NOTABLE_LABELS)
                    .collect(),
            },
            Self::Capture {
                ts_ms,
                seq,
                host,
                path_pattern,
                title,
                note,
                ref_count,
                landmarks,
                delta_added,
                delta_removed,
            } => Self::Capture {
                ts_ms,
                seq,
                host: sanitize_host(&host),
                path_pattern: redact_path_string(&path_pattern),
                title: title.and_then(|t| sanitize_safe_text(&t, MAX_EXPLORE_TEXT_CHARS)),
                note: note.and_then(|n| sanitize_safe_text(&n, MAX_EXPLORE_TEXT_CHARS)),
                ref_count,
                landmarks: sanitize_landmarks(landmarks),
                delta_added: sanitize_delta_vec(delta_added),
                delta_removed: sanitize_delta_vec(delta_removed),
            },
            Self::Wait {
                ts_ms,
                seq,
                host,
                path_pattern,
                wait_text,
                wait_ms,
                matched,
            } => Self::Wait {
                ts_ms,
                seq,
                host: sanitize_host(&host),
                path_pattern: redact_path_string(&path_pattern),
                wait_text: wait_text.and_then(|t| sanitize_safe_text(&t, MAX_EXPLORE_TEXT_CHARS)),
                wait_ms,
                matched,
            },
            Self::Signal {
                ts_ms,
                seq,
                host,
                path_pattern,
                signal,
            } => Self::Signal {
                ts_ms,
                seq,
                host: sanitize_host(&host),
                path_pattern: redact_path_string(&path_pattern),
                signal: sanitize_safe_text(&signal, MAX_EXPLORE_TEXT_CHARS).unwrap_or_default(),
            },
        }
    }

    fn host(&self) -> &str {
        match self {
            Self::Nav { host, .. }
            | Self::Interaction { host, .. }
            | Self::SnapshotSummary { host, .. }
            | Self::Capture { host, .. }
            | Self::Wait { host, .. }
            | Self::Signal { host, .. } => host,
        }
    }
}

/// Host visit/event count aggregated from an exploration journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostCount {
    pub host: String,
    pub count: usize,
}

/// Normalized route entry observed during exploration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteEntry {
    pub host: String,
    pub path_pattern: String,
    pub visits: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_title: Option<String>,
}

/// Aggregated interaction metadata grouped by command, route, role, label, and key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteractionSummary {
    pub command: String,
    pub host: String,
    pub path_pattern: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub count: usize,
}

/// Ordered step entry synthesized from the exploration journal (consecutive same-route scrolls folded).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineStep {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    pub kind: String,
    pub summary: String,
    pub host: String,
    pub path_pattern: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_route: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delta_added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delta_removed: Vec<String>,
    pub count: usize,
}

/// Representative accessibility landmarks aggregated per normalized route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteLandmarks {
    pub host: String,
    pub path_pattern: String,
    pub landmarks: Vec<ExploreLandmark>,
}

/// Aggregated wait-signal outcomes recorded from `wait --text`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitSignalSummary {
    pub wait_text: String,
    pub host: String,
    pub path_pattern: String,
    pub matched_count: usize,
    pub timeout_count: usize,
}

/// Structured summary synthesized from an exploration journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExploreSummary {
    pub event_count: usize,
    pub hosts: Vec<HostCount>,
    pub routes: Vec<RouteEntry>,
    pub interactions: Vec<InteractionSummary>,
    pub signals: Vec<String>,
    pub median_write_interval_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<TimelineStep>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub route_landmarks: Vec<RouteLandmarks>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wait_signals: Vec<WaitSignalSummary>,
}

/// Append-only writer for a session's sanitized JSONL exploration journal (`0600` on Unix).
#[derive(Debug)]
pub struct ExploreRecorder {
    path: PathBuf,
    file: File,
    event_count: usize,
    next_seq: u64,
}

impl ExploreRecorder {
    /// Opens or creates `<home>/explore/<session>.jsonl` with private permissions (`0600` on Unix).
    ///
    /// When `truncate_existing` is `true`, any prior journal for the session is wiped so unrelated
    /// exploration runs never bleed into a new draft.
    pub fn new(
        home: &Path,
        session: &SessionId,
        truncate_existing: bool,
    ) -> Result<Self, AppError> {
        let path = explore_journal_path(home, session);
        if let Some(parent) = path.parent() {
            ensure_private_dir(parent, "explore journal directory")?;
        }

        let (initial_count, next_seq) = if truncate_existing {
            (0, 1)
        } else {
            scan_journal_counts_and_next_seq(&path)
        };

        let mut opts = OpenOptions::new();
        if truncate_existing {
            opts.write(true).create(true).truncate(true);
        } else {
            opts.create(true).append(true);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        let file = opts.open(&path).map_err(|err| {
            AppError::new(
                ErrorCode::DaemonError,
                format!("failed to open explore journal {}: {err}", path.display()),
            )
        })?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).map_err(|err| {
                AppError::new(
                    ErrorCode::DaemonError,
                    format!(
                        "failed to set 0600 permissions on explore journal {}: {err}",
                        path.display()
                    ),
                )
            })?;
        }

        Ok(Self {
            path,
            file,
            event_count: initial_count,
            next_seq,
        })
    }

    /// Returns the path to the underlying JSONL journal file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the number of events recorded in the current journal.
    pub fn event_count(&self) -> usize {
        self.event_count
    }

    /// Sanitizes, assigns monotonic `seq` if missing, and appends a single [`ExploreEvent`] line.
    pub fn record(&mut self, event: ExploreEvent) -> Result<(), AppError> {
        let mut sanitized = event.sanitized();
        self.next_seq = sanitized.assign_seq_if_none(self.next_seq);
        let line = serde_json::to_string(&sanitized).map_err(|err| {
            AppError::new(
                ErrorCode::DaemonError,
                format!("failed to serialize explore event: {err}"),
            )
        })?;

        writeln!(self.file, "{line}")
            .and_then(|()| self.file.flush())
            .map_err(|err| {
                AppError::new(
                    ErrorCode::DaemonError,
                    format!(
                        "failed to write explore journal {}: {err}",
                        self.path.display()
                    ),
                )
            })?;

        self.event_count += 1;
        Ok(())
    }
}

fn scan_journal_counts_and_next_seq(path: &Path) -> (usize, u64) {
    let Ok(contents) = fs::read_to_string(path) else {
        return (0, 1);
    };
    let mut count = 0usize;
    let mut max_seq: u64 = 0;
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        count += 1;
        // Tolerate malformed lines when resuming sequence numbering on daemon restart.
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(trimmed) {
            if let Some(seq) = parsed.get("seq").and_then(serde_json::Value::as_u64) {
                if seq > max_seq {
                    max_seq = seq;
                }
            }
        }
    }
    (count, max_seq.saturating_add(1))
}

/// Reads and parses all [`ExploreEvent`] entries from a JSONL exploration journal.
pub fn read_explore_journal(path: &Path) -> Result<Vec<ExploreEvent>, AppError> {
    let raw = fs::read_to_string(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            AppError::new(
                ErrorCode::InvalidArgs,
                format!("exploration journal not found at {}", path.display()),
            )
            .with_hint("Start exploring with `manual-browser --explore open <url>` first.")
        } else {
            AppError::new(
                ErrorCode::DaemonError,
                format!(
                    "failed to read exploration journal {}: {err}",
                    path.display()
                ),
            )
        }
    })?;

    let mut events = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: ExploreEvent = serde_json::from_str(trimmed).map_err(|err| {
            AppError::new(
                ErrorCode::DaemonError,
                format!(
                    "invalid explore journal entry at {}:{}: {err}",
                    path.display(),
                    idx + 1
                ),
            )
        })?;
        events.push(parsed.sanitized());
    }

    Ok(events)
}

#[derive(Hash, PartialEq, Eq)]
struct InteractionKey {
    command: String,
    host: String,
    path_pattern: String,
    role: Option<String>,
    name: Option<String>,
    key: Option<String>,
}

/// Aggregates an exploration journal slice into a deterministic [`ExploreSummary`].
pub fn summarize_journal(events: &[ExploreEvent]) -> ExploreSummary {
    let mut host_counts: HashMap<String, usize> = HashMap::new();
    let mut route_map: BTreeMap<(String, String), (usize, Option<String>)> = BTreeMap::new();
    let mut interaction_counts: HashMap<InteractionKey, usize> = HashMap::new();
    let mut seen_signals: HashSet<String> = HashSet::new();
    let mut signals: Vec<String> = Vec::new();
    let mut intervals: Vec<u64> = Vec::new();
    let mut capture_landmarks: BTreeMap<(String, String), Vec<ExploreLandmark>> = BTreeMap::new();
    let mut fallback_landmarks: BTreeMap<(String, String), Vec<ExploreLandmark>> = BTreeMap::new();
    let mut wait_map: BTreeMap<(String, String, String), (usize, usize)> = BTreeMap::new();

    // Order by `(seq.is_none(), seq)` while preserving original journal order on ties.
    let mut ordered: Vec<(usize, &ExploreEvent)> = events.iter().enumerate().collect();
    ordered.sort_by_key(|(idx, ev)| (ev.seq().is_none(), ev.seq().unwrap_or(0), *idx));

    let mut steps: Vec<TimelineStep> = Vec::new();
    let mut prev_scroll_key: Option<(String, String)> = None;

    for (_, event) in ordered {
        let host = event.host().trim();
        if !host.is_empty() {
            *host_counts.entry(host.to_string()).or_insert(0) += 1;
        }

        match event {
            ExploreEvent::Nav {
                seq,
                command,
                host,
                path_pattern,
                title,
                interval_ms,
                delta_added,
                delta_removed,
                ..
            } => {
                prev_scroll_key = None;
                if !host.is_empty() {
                    let entry = route_map
                        .entry((host.clone(), path_pattern.clone()))
                        .or_insert((0, None));
                    entry.0 += 1;
                    if entry.1.is_none() {
                        entry.1 = title.clone().filter(|t| !t.is_empty());
                    }
                }
                if let Some(ms) = interval_ms {
                    intervals.push(*ms);
                }
                let summary = match title.as_deref().filter(|t| !t.is_empty()) {
                    Some(t) => format!("{command} {host}{path_pattern} ({t})"),
                    None => format!("{command} {host}{path_pattern}"),
                };
                steps.push(TimelineStep {
                    seq: *seq,
                    kind: "nav".to_string(),
                    summary,
                    host: host.clone(),
                    path_pattern: path_pattern.clone(),
                    after_route: None,
                    note: None,
                    delta_added: delta_added.clone(),
                    delta_removed: delta_removed.clone(),
                    count: 1,
                });
            }
            ExploreEvent::SnapshotSummary {
                host,
                path_pattern,
                title,
                notable_labels,
                ..
            } => {
                prev_scroll_key = None;
                if !host.is_empty() {
                    let entry = route_map
                        .entry((host.clone(), path_pattern.clone()))
                        .or_insert((0, None));
                    if entry.0 == 0 {
                        entry.0 = 1;
                    }
                    if entry.1.is_none() {
                        entry.1 = title.clone().filter(|t| !t.is_empty());
                    }
                    let lm_list = fallback_landmarks
                        .entry((host.clone(), path_pattern.clone()))
                        .or_default();
                    for label in notable_labels {
                        push_unique_landmark(
                            lm_list,
                            ExploreLandmark {
                                role: "element".to_string(),
                                name: label.clone(),
                            },
                        );
                    }
                }
            }
            ExploreEvent::Interaction {
                seq,
                command,
                host,
                path_pattern,
                after_host,
                after_path_pattern,
                role,
                name,
                key,
                interval_ms,
                delta_added,
                delta_removed,
                ..
            } => {
                if !host.is_empty() {
                    let entry = route_map
                        .entry((host.clone(), path_pattern.clone()))
                        .or_insert((0, None));
                    if entry.0 == 0 {
                        entry.0 = 1;
                    }
                    if let (Some(r), Some(n)) = (role.as_deref(), name.as_deref()) {
                        let lm_list = fallback_landmarks
                            .entry((host.clone(), path_pattern.clone()))
                            .or_default();
                        push_unique_landmark(
                            lm_list,
                            ExploreLandmark {
                                role: r.to_string(),
                                name: n.to_string(),
                            },
                        );
                    }
                }
                let key_struct = InteractionKey {
                    command: command.clone(),
                    host: host.clone(),
                    path_pattern: path_pattern.clone(),
                    role: role.clone(),
                    name: name.clone(),
                    key: key.clone(),
                };
                *interaction_counts.entry(key_struct).or_insert(0) += 1;
                if let Some(ms) = interval_ms {
                    intervals.push(*ms);
                }

                let is_scroll = command.eq_ignore_ascii_case("scroll");
                let after_route = match (after_host.as_deref(), after_path_pattern.as_deref()) {
                    (Some(ah), Some(ap)) if ah != host || ap != path_pattern => {
                        Some(format!("{ah}{ap}"))
                    }
                    _ => None,
                };
                let summary = format_interaction_step(
                    command,
                    role.as_deref(),
                    name.as_deref(),
                    key.as_deref(),
                );

                if is_scroll
                    && after_route.is_none()
                    && prev_scroll_key.as_ref() == Some(&(host.clone(), path_pattern.clone()))
                {
                    if let Some(last) = steps.last_mut() {
                        last.count = last.count.saturating_add(1);
                        merge_delta_cap(&mut last.delta_added, delta_added);
                        merge_delta_cap(&mut last.delta_removed, delta_removed);
                        last.summary = format!("scroll (x{})", last.count);
                        continue;
                    }
                }
                prev_scroll_key = if is_scroll && after_route.is_none() {
                    Some((host.clone(), path_pattern.clone()))
                } else {
                    None
                };
                steps.push(TimelineStep {
                    seq: *seq,
                    kind: "interaction".to_string(),
                    summary,
                    host: host.clone(),
                    path_pattern: path_pattern.clone(),
                    after_route,
                    note: None,
                    delta_added: delta_added.clone(),
                    delta_removed: delta_removed.clone(),
                    count: 1,
                });
            }
            ExploreEvent::Capture {
                seq,
                host,
                path_pattern,
                title,
                note,
                ref_count,
                landmarks,
                delta_added,
                delta_removed,
                ..
            } => {
                prev_scroll_key = None;
                if !host.is_empty() {
                    let entry = route_map
                        .entry((host.clone(), path_pattern.clone()))
                        .or_insert((0, None));
                    if entry.0 == 0 {
                        entry.0 = 1;
                    }
                    if entry.1.is_none() {
                        entry.1 = title.clone().filter(|t| !t.is_empty());
                    }
                    let lm_list = capture_landmarks
                        .entry((host.clone(), path_pattern.clone()))
                        .or_default();
                    for lm in landmarks {
                        push_unique_landmark(lm_list, lm.clone());
                    }
                }
                let summary = match note.as_deref().filter(|n| !n.is_empty()) {
                    Some(n) => format!("capture: {n} ({ref_count} refs)"),
                    None => format!("capture ({ref_count} refs)"),
                };
                steps.push(TimelineStep {
                    seq: *seq,
                    kind: "capture".to_string(),
                    summary,
                    host: host.clone(),
                    path_pattern: path_pattern.clone(),
                    after_route: None,
                    note: note.clone(),
                    delta_added: delta_added.clone(),
                    delta_removed: delta_removed.clone(),
                    count: 1,
                });
            }
            ExploreEvent::Wait {
                seq,
                host,
                path_pattern,
                wait_text,
                wait_ms,
                matched,
                ..
            } => {
                prev_scroll_key = None;
                let summary = if let Some(text) = wait_text.as_deref().filter(|t| !t.is_empty()) {
                    let counts = wait_map
                        .entry((host.clone(), path_pattern.clone(), text.to_string()))
                        .or_insert((0, 0));
                    if *matched {
                        counts.0 += 1;
                    } else {
                        counts.1 += 1;
                    }
                    if *matched {
                        format!("wait --text {text:?} (matched)")
                    } else {
                        format!("wait --text {text:?} (timeout)")
                    }
                } else {
                    format!("wait {}ms", wait_ms.unwrap_or(0))
                };
                steps.push(TimelineStep {
                    seq: *seq,
                    kind: "wait".to_string(),
                    summary,
                    host: host.clone(),
                    path_pattern: path_pattern.clone(),
                    after_route: None,
                    note: None,
                    delta_added: Vec::new(),
                    delta_removed: Vec::new(),
                    count: 1,
                });
            }
            ExploreEvent::Signal {
                seq,
                host,
                path_pattern,
                signal,
                ..
            } => {
                prev_scroll_key = None;
                if !signal.is_empty() && seen_signals.insert(signal.clone()) {
                    signals.push(signal.clone());
                }
                steps.push(TimelineStep {
                    seq: *seq,
                    kind: "signal".to_string(),
                    summary: format!("signal: {signal}"),
                    host: host.clone(),
                    path_pattern: path_pattern.clone(),
                    after_route: None,
                    note: None,
                    delta_added: Vec::new(),
                    delta_removed: Vec::new(),
                    count: 1,
                });
            }
        }
    }

    let mut all_routes_for_landmarks: BTreeMap<(String, String), Vec<ExploreLandmark>> =
        capture_landmarks;
    for (route, lms) in fallback_landmarks {
        all_routes_for_landmarks.entry(route).or_insert(lms);
    }
    let route_landmarks: Vec<RouteLandmarks> = all_routes_for_landmarks
        .into_iter()
        .map(|((host, path_pattern), landmarks)| RouteLandmarks {
            host,
            path_pattern,
            landmarks,
        })
        .collect();

    let wait_signals: Vec<WaitSignalSummary> = wait_map
        .into_iter()
        .map(
            |((host, path_pattern, wait_text), (matched_count, timeout_count))| WaitSignalSummary {
                wait_text,
                host,
                path_pattern,
                matched_count,
                timeout_count,
            },
        )
        .collect();

    let mut hosts: Vec<HostCount> = host_counts
        .into_iter()
        .map(|(host, count)| HostCount { host, count })
        .collect();
    hosts.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.host.cmp(&b.host)));

    let mut routes: Vec<RouteEntry> = route_map
        .into_iter()
        .map(
            |((host, path_pattern), (visits, sample_title))| RouteEntry {
                host,
                path_pattern,
                visits,
                sample_title,
            },
        )
        .collect();
    routes.sort_by(|a, b| {
        b.visits
            .cmp(&a.visits)
            .then_with(|| a.host.cmp(&b.host))
            .then_with(|| a.path_pattern.cmp(&b.path_pattern))
    });

    let mut interactions: Vec<InteractionSummary> = interaction_counts
        .into_iter()
        .map(|(k, count)| InteractionSummary {
            command: k.command,
            host: k.host,
            path_pattern: k.path_pattern,
            role: k.role,
            name: k.name,
            key: k.key,
            count,
        })
        .collect();
    interactions.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.command.cmp(&b.command))
            .then_with(|| a.host.cmp(&b.host))
            .then_with(|| a.path_pattern.cmp(&b.path_pattern))
            .then_with(|| a.name.cmp(&b.name))
    });

    let median_write_interval_ms = if intervals.is_empty() {
        None
    } else {
        intervals.sort_unstable();
        let mid = intervals.len() / 2;
        if intervals.len() % 2 == 1 {
            Some(intervals[mid])
        } else {
            Some((intervals[mid - 1] + intervals[mid]) / 2)
        }
    };

    ExploreSummary {
        event_count: events.len(),
        hosts,
        routes,
        interactions,
        signals,
        median_write_interval_ms,
        steps,
        route_landmarks,
        wait_signals,
    }
}

fn push_unique_landmark(list: &mut Vec<ExploreLandmark>, item: ExploreLandmark) {
    if list.len() >= MAX_CAPTURE_LANDMARKS {
        return;
    }
    if !list.contains(&item) {
        list.push(item);
    }
}

fn merge_delta_cap(dst: &mut Vec<String>, extra: &[String]) {
    for item in extra {
        if dst.len() >= MAX_DELTA_ITEMS {
            break;
        }
        if !dst.contains(item) {
            dst.push(item.clone());
        }
    }
}

fn format_interaction_step(
    command: &str,
    role: Option<&str>,
    name: Option<&str>,
    key: Option<&str>,
) -> String {
    if command.eq_ignore_ascii_case("press") {
        return format!("press {}", key.unwrap_or("key"));
    }
    if command.eq_ignore_ascii_case("scroll") {
        return "scroll".to_string();
    }
    match (role, name) {
        (Some(r), Some(n)) => format!("{command} {r} {n:?}"),
        (Some(r), None) => format!("{command} {r}"),
        (None, Some(n)) => format!("{command} {n:?}"),
        (None, None) => command.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use uuid::Uuid;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("mb-preset-explore-{label}-{}", Uuid::new_v4()));
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn test_redact_url_strips_query_fragment_and_id_segments() {
        let raw = "https://flow.google.com/projects/550e8400-e29b-41d4-a716-446655440000/clips/987654/edit?code=oauth_secret_123#access_token=tok_999";
        assert_eq!(
            redact_url_for_explore(raw),
            Some((
                "flow.google.com".to_string(),
                "/projects/*/clips/*/edit".to_string()
            ))
        );

        assert_eq!(
            redact_url_for_explore("https://FLOW.Google.COM/items/a1b2c3d4e5f60718293a/view"),
            Some(("flow.google.com".to_string(), "/items/*/view".to_string()))
        );

        assert_eq!(
            redact_url_for_explore("https://flow.google.com/create-video"),
            Some(("flow.google.com".to_string(), "/create-video".to_string()))
        );

        assert_eq!(
            redact_url_for_explore("https://flow.google.com/create-new-video"),
            Some((
                "flow.google.com".to_string(),
                "/create-new-video".to_string()
            ))
        );

        assert_eq!(
            redact_url_for_explore("https://flow.google.com/tok_1AbCdEfGhIjKlMnO"),
            Some(("flow.google.com".to_string(), "/*".to_string()))
        );

        assert_eq!(redact_url_for_explore("about:blank"), None);
        assert_eq!(redact_url_for_explore("javascript:alert(1)"), None);
    }

    #[test]
    fn test_explore_journal_truncates_and_never_leaks_secrets() {
        let tmp = TempDir::new("journal");
        let session = SessionId::parse("explore-test").expect("valid session id");
        let mut recorder = ExploreRecorder::new(tmp.path(), &session, true).expect("open recorder");

        let long_title = "T".repeat(160);
        let long_name = "N".repeat(160);

        recorder
            .record(ExploreEvent::Nav {
                ts_ms: 1_000,
                seq: None,
                command: "open".to_string(),
                host: "FLOW.GOOGLE.COM".to_string(),
                path_pattern: "/projects/987654/edit?code=oauth_secret_123#access_token=tok_999"
                    .to_string(),
                title: Some(long_title.clone()),
                interval_ms: None,
                delta_added: Vec::new(),
                delta_removed: Vec::new(),
            })
            .expect("record nav");

        recorder
            .record(ExploreEvent::Interaction {
                ts_ms: 2_500,
                seq: None,
                command: "click".to_string(),
                host: "flow.google.com".to_string(),
                path_pattern: "/projects/987654/edit".to_string(),
                after_host: None,
                after_path_pattern: None,
                role: Some("button".to_string()),
                name: Some(long_name.clone()),
                input_type: None,
                key: None,
                interval_ms: Some(1_500),
                delta_added: Vec::new(),
                delta_removed: Vec::new(),
            })
            .expect("record interaction");

        recorder
            .record(ExploreEvent::SnapshotSummary {
                ts_ms: 3_000,
                seq: None,
                host: "flow.google.com".to_string(),
                path_pattern: "/projects/*/edit".to_string(),
                title: Some(long_title),
                ref_count: 12,
                notable_labels: (0..30)
                    .map(|i| format!("Btn {i} {}", "X".repeat(150)))
                    .collect(),
            })
            .expect("record snapshot");

        recorder
            .record(ExploreEvent::Signal {
                ts_ms: 3_500,
                seq: None,
                host: "flow.google.com".to_string(),
                path_pattern: "/projects/*/edit".to_string(),
                signal: "S".repeat(150),
            })
            .expect("record signal");

        assert_eq!(recorder.event_count(), 4);

        let jpath = explore_journal_path(tmp.path(), &session);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&jpath).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "explore journal must be 0600 on unix");
            let dir_mode = fs::metadata(jpath.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700, "explore dir must be 0700 on unix");
        }

        let raw_jsonl = fs::read_to_string(&jpath).expect("read raw jsonl");
        assert!(!raw_jsonl.contains("?code="));
        assert!(!raw_jsonl.contains("#access_token"));
        assert!(!raw_jsonl.contains("oauth_secret_123"));
        assert!(!raw_jsonl.contains("tok_999"));
        assert!(!raw_jsonl.contains("987654"));
        assert!(!raw_jsonl.contains(&"T".repeat(121)));
        assert!(!raw_jsonl.contains(&"N".repeat(121)));
        assert!(!raw_jsonl.contains(&"X".repeat(121)));
        assert!(!raw_jsonl.contains(&"S".repeat(121)));

        let events = read_explore_journal(&jpath).expect("read parsed journal");
        assert_eq!(events.len(), 4);
        let summary = summarize_journal(&events);
        assert_eq!(summary.event_count, 4);
        assert_eq!(summary.hosts[0].host, "flow.google.com");
        assert_eq!(summary.median_write_interval_ms, Some(1_500));

        // Second recorder with truncate_existing = true wipes previous entries.
        let mut fresh_recorder =
            ExploreRecorder::new(tmp.path(), &session, true).expect("truncate recorder");
        assert_eq!(fresh_recorder.event_count(), 0);
        fresh_recorder
            .record(ExploreEvent::Signal {
                ts_ms: 4_000,
                seq: None,
                host: "flow.google.com".to_string(),
                path_pattern: "/".to_string(),
                signal: "ready".to_string(),
            })
            .expect("record fresh signal");
        let after = read_explore_journal(&jpath).expect("read truncated journal");
        assert_eq!(after.len(), 1);

        // Appending with truncate_existing = false preserves existing count and entries.
        let mut append_recorder =
            ExploreRecorder::new(tmp.path(), &session, false).expect("append recorder");
        assert_eq!(append_recorder.event_count(), 1);
        append_recorder
            .record(ExploreEvent::Signal {
                ts_ms: 4_500,
                seq: None,
                host: "flow.google.com".to_string(),
                path_pattern: "/".to_string(),
                signal: "done".to_string(),
            })
            .expect("record appended signal");
        assert_eq!(append_recorder.event_count(), 2);
        let appended = read_explore_journal(&jpath).expect("read appended journal");
        assert_eq!(appended.len(), 2);
    }

    #[test]
    fn test_sanitize_strips_control_chars_and_newlines_from_host_and_path() {
        let nav = ExploreEvent::Nav {
            ts_ms: 100,
            seq: None,
            command: "open".to_string(),
            host: "FLOW.GOOGLE.COM\n[access]\r\t\x00".to_string(),
            path_pattern: "/projects/987654/create\n[[action_rules]]\r\x1b[31m?code=secret"
                .to_string(),
            title: Some("Title\nLine2".to_string()),
            interval_ms: None,
            delta_added: Vec::new(),
            delta_removed: Vec::new(),
        }
        .sanitized();

        match &nav {
            ExploreEvent::Nav {
                host,
                path_pattern,
                title,
                ..
            } => {
                assert!(!host.chars().any(char::is_control));
                assert!(!path_pattern.chars().any(char::is_control));
                assert!(!title.as_deref().unwrap_or("").chars().any(char::is_control));
                assert!(!path_pattern.contains("987654"));
                assert!(!path_pattern.contains("secret"));
            }
            _ => panic!("expected Nav"),
        }

        let interaction = ExploreEvent::Interaction {
            ts_ms: 200,
            seq: None,
            command: "click".to_string(),
            host: "flow.google.com\r\n#evil".to_string(),
            path_pattern: "/clip/123456\nmode = \"deny\"".to_string(),
            after_host: None,
            after_path_pattern: None,
            role: Some("button".to_string()),
            name: Some("Play\nNext".to_string()),
            input_type: None,
            key: None,
            interval_ms: Some(1_000),
            delta_added: Vec::new(),
            delta_removed: Vec::new(),
        }
        .sanitized();

        match &interaction {
            ExploreEvent::Interaction {
                host, path_pattern, ..
            } => {
                assert!(!host.chars().any(char::is_control));
                assert!(!path_pattern.chars().any(char::is_control));
            }
            _ => panic!("expected Interaction"),
        }

        let tmp = TempDir::new("ctrl-chars");
        let session = SessionId::parse("ctrl-test").unwrap();
        let mut rec = ExploreRecorder::new(tmp.path(), &session, true).unwrap();
        rec.record(nav).unwrap();
        rec.record(interaction).unwrap();
        let raw = fs::read_to_string(explore_journal_path(tmp.path(), &session)).unwrap();
        assert!(!raw.contains("\\n"));
        assert!(!raw.contains("\\r"));
        assert!(!raw.contains("\\t"));
        assert!(!raw.contains("\\u00"));
        assert_eq!(raw.lines().count(), 2);
    }

    #[test]
    fn test_v1_jsonl_backward_compatible_and_seq_resumes_from_max() {
        let tmp = TempDir::new("v1-compat");
        let session = SessionId::parse("v1-sess").unwrap();
        let jpath = explore_journal_path(tmp.path(), &session);
        fs::create_dir_all(jpath.parent().unwrap()).unwrap();
        let v1_line = r#"{"kind":"nav","ts_ms":100,"command":"open","host":"example.com","path_pattern":"/"}"#;
        let corrupt = "{not json";
        let v2_line = r#"{"kind":"signal","ts_ms":200,"seq":7,"host":"example.com","path_pattern":"/","signal":"ok"}"#;
        fs::write(&jpath, format!("{v1_line}\n{corrupt}\n{v2_line}\n")).unwrap();

        let mut rec = ExploreRecorder::new(tmp.path(), &session, false).unwrap();
        rec.record(ExploreEvent::Signal {
            ts_ms: 300,
            seq: None,
            host: "example.com".to_string(),
            path_pattern: "/".to_string(),
            signal: "after".to_string(),
        })
        .unwrap();
        let lines: Vec<&str> = fs::read_to_string(&jpath).unwrap().leak().lines().collect();
        let last: ExploreEvent = serde_json::from_str(lines.last().unwrap()).unwrap();
        assert_eq!(last.seq(), Some(8));
    }

    #[test]
    fn test_sanitize_strips_cf_bidi_and_scrubs_secrets() {
        let ev = ExploreEvent::Capture {
            ts_ms: 100,
            seq: None,
            host: "app.example.com".to_string(),
            path_pattern: "/dash".to_string(),
            title: Some("\u{FEFF}Dash\u{200B}board\u{202E}".to_string()),
            note: Some("Authorization: Bearer super_secret_999".to_string()),
            ref_count: 2,
            landmarks: vec![
                ExploreLandmark {
                    role: "Button".to_string(),
                    name: "Export\u{200B}".to_string(),
                },
                ExploreLandmark {
                    role: "button".to_string(),
                    name: "ghp_1234567890abcdefghijklmnopqrstuv".to_string(),
                },
            ],
            delta_added: vec!["dialog: Export\u{2066}".to_string()],
            delta_removed: vec!["Bearer real_secret_token_99".to_string()],
        }
        .sanitized();

        match ev {
            ExploreEvent::Capture {
                title,
                note,
                landmarks,
                delta_added,
                delta_removed,
                ..
            } => {
                assert_eq!(title.as_deref(), Some("Dashboard"));
                assert_eq!(note, None);
                assert_eq!(landmarks.len(), 1);
                assert_eq!(landmarks[0].name, "Export");
                assert_eq!(delta_added, vec!["dialog: Export"]);
                assert!(delta_removed.is_empty());
            }
            _ => panic!("expected Capture"),
        }
    }

    #[test]
    fn test_capture_and_wait_events_and_timeline_scroll_folding() {
        let events = vec![
            ExploreEvent::Nav {
                ts_ms: 1,
                seq: Some(1),
                command: "open".to_string(),
                host: "app.example.com".to_string(),
                path_pattern: "/".to_string(),
                title: Some("Home".to_string()),
                interval_ms: None,
                delta_added: vec![],
                delta_removed: vec![],
            },
            ExploreEvent::Interaction {
                ts_ms: 2,
                seq: Some(2),
                command: "scroll".to_string(),
                host: "app.example.com".to_string(),
                path_pattern: "/".to_string(),
                after_host: None,
                after_path_pattern: None,
                role: None,
                name: None,
                input_type: None,
                key: None,
                interval_ms: None,
                delta_added: vec!["button: More".to_string()],
                delta_removed: vec![],
            },
            ExploreEvent::Interaction {
                ts_ms: 3,
                seq: Some(3),
                command: "scroll".to_string(),
                host: "app.example.com".to_string(),
                path_pattern: "/".to_string(),
                after_host: None,
                after_path_pattern: None,
                role: None,
                name: None,
                input_type: None,
                key: None,
                interval_ms: None,
                delta_added: vec!["button: Footer".to_string()],
                delta_removed: vec![],
            },
            ExploreEvent::Capture {
                ts_ms: 4,
                seq: Some(4),
                host: "app.example.com".to_string(),
                path_pattern: "/".to_string(),
                title: Some("Home".to_string()),
                note: Some("Export dialog".to_string()),
                ref_count: 5,
                landmarks: (0..50)
                    .map(|i| ExploreLandmark {
                        role: "button".to_string(),
                        name: format!("Action {i}"),
                    })
                    .collect(),
                delta_added: vec!["dialog: Export".to_string()],
                delta_removed: vec![],
            }
            .sanitized(),
            ExploreEvent::Wait {
                ts_ms: 5,
                seq: Some(5),
                host: "app.example.com".to_string(),
                path_pattern: "/".to_string(),
                wait_text: Some("Ready".to_string()),
                wait_ms: None,
                matched: true,
            },
            ExploreEvent::Wait {
                ts_ms: 6,
                seq: Some(6),
                host: "app.example.com".to_string(),
                path_pattern: "/".to_string(),
                wait_text: Some("Ready".to_string()),
                wait_ms: None,
                matched: false,
            },
        ];

        let summary = summarize_journal(&events);
        assert_eq!(summary.steps.len(), 5);
        assert_eq!(summary.steps[1].count, 2);
        assert_eq!(summary.steps[1].summary, "scroll (x2)");
        assert_eq!(summary.steps[1].delta_added.len(), 2);
        assert_eq!(
            summary.route_landmarks[0].landmarks.len(),
            MAX_CAPTURE_LANDMARKS
        );
        assert_eq!(summary.wait_signals.len(), 1);
        assert_eq!(summary.wait_signals[0].matched_count, 1);
        assert_eq!(summary.wait_signals[0].timeout_count, 1);
    }
}
