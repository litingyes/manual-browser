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

pub(crate) const MAX_EXPLORE_TEXT_CHARS: usize = 120;
const MAX_NOTABLE_LABELS: usize = 20;

/// Returns the per-session sanitized exploration journal path (`<home>/explore/<session>.jsonl`).
pub fn explore_journal_path(home: &Path, session: &SessionId) -> PathBuf {
    home.join("explore")
        .join(format!("{}.jsonl", session.as_str()))
}

/// Truncates text to at most `max_chars` Unicode scalar values, flattening control characters.
pub(crate) fn sanitize_short_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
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

/// Privacy-safe exploration journal event.
///
/// Intentionally contains zero form-input text (`fill`/`type`), `get value` strings, cookies,
/// auth headers, or URL query/fragment payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExploreEvent {
    Nav {
        ts_ms: u64,
        command: String,
        host: String,
        path_pattern: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval_ms: Option<u64>,
    },
    Interaction {
        ts_ms: u64,
        command: String,
        host: String,
        path_pattern: String,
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
    },
    SnapshotSummary {
        ts_ms: u64,
        host: String,
        path_pattern: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        ref_count: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notable_labels: Vec<String>,
    },
    Signal {
        ts_ms: u64,
        host: String,
        path_pattern: String,
        signal: String,
    },
}

impl ExploreEvent {
    /// Returns a sanitized copy of this event with redacted paths and `<= 120`-char text fields.
    pub(crate) fn sanitized(self) -> Self {
        match self {
            Self::Nav {
                ts_ms,
                command,
                host,
                path_pattern,
                title,
                interval_ms,
            } => Self::Nav {
                ts_ms,
                command: sanitize_short_text(&command, MAX_EXPLORE_TEXT_CHARS),
                host: sanitize_host(&host),
                path_pattern: redact_path_string(&path_pattern),
                title: title
                    .map(|t| sanitize_short_text(&t, MAX_EXPLORE_TEXT_CHARS))
                    .filter(|t| !t.is_empty()),
                interval_ms,
            },
            Self::Interaction {
                ts_ms,
                command,
                host,
                path_pattern,
                role,
                name,
                input_type,
                key,
                interval_ms,
            } => Self::Interaction {
                ts_ms,
                command: sanitize_short_text(&command, MAX_EXPLORE_TEXT_CHARS),
                host: sanitize_host(&host),
                path_pattern: redact_path_string(&path_pattern),
                role: role
                    .map(|r| sanitize_short_text(&r, MAX_EXPLORE_TEXT_CHARS).to_ascii_lowercase())
                    .filter(|r| !r.is_empty()),
                name: name
                    .map(|n| sanitize_short_text(&n, MAX_EXPLORE_TEXT_CHARS))
                    .filter(|n| !n.is_empty()),
                input_type: input_type
                    .map(|t| sanitize_short_text(&t, MAX_EXPLORE_TEXT_CHARS).to_ascii_lowercase())
                    .filter(|t| !t.is_empty()),
                key: key
                    .map(|k| sanitize_short_text(&k, MAX_EXPLORE_TEXT_CHARS))
                    .filter(|k| !k.is_empty()),
                interval_ms,
            },
            Self::SnapshotSummary {
                ts_ms,
                host,
                path_pattern,
                title,
                ref_count,
                notable_labels,
            } => Self::SnapshotSummary {
                ts_ms,
                host: sanitize_host(&host),
                path_pattern: redact_path_string(&path_pattern),
                title: title
                    .map(|t| sanitize_short_text(&t, MAX_EXPLORE_TEXT_CHARS))
                    .filter(|t| !t.is_empty()),
                ref_count,
                notable_labels: notable_labels
                    .into_iter()
                    .map(|label| sanitize_short_text(&label, MAX_EXPLORE_TEXT_CHARS))
                    .filter(|label| !label.is_empty())
                    .take(MAX_NOTABLE_LABELS)
                    .collect(),
            },
            Self::Signal {
                ts_ms,
                host,
                path_pattern,
                signal,
            } => Self::Signal {
                ts_ms,
                host: sanitize_host(&host),
                path_pattern: redact_path_string(&path_pattern),
                signal: sanitize_short_text(&signal, MAX_EXPLORE_TEXT_CHARS),
            },
        }
    }

    fn host(&self) -> &str {
        match self {
            Self::Nav { host, .. }
            | Self::Interaction { host, .. }
            | Self::SnapshotSummary { host, .. }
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

/// Structured summary synthesized from an exploration journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExploreSummary {
    pub event_count: usize,
    pub hosts: Vec<HostCount>,
    pub routes: Vec<RouteEntry>,
    pub interactions: Vec<InteractionSummary>,
    pub signals: Vec<String>,
    pub median_write_interval_ms: Option<u64>,
}

/// Append-only writer for a session's sanitized JSONL exploration journal (`0600` on Unix).
#[derive(Debug)]
pub struct ExploreRecorder {
    path: PathBuf,
    file: File,
    event_count: usize,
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

        let initial_count = if truncate_existing {
            0
        } else {
            fs::read_to_string(&path)
                .map(|contents| {
                    contents
                        .lines()
                        .filter(|line| !line.trim().is_empty())
                        .count()
                })
                .unwrap_or(0)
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

    /// Sanitizes and appends a single [`ExploreEvent`] line to the journal.
    pub fn record(&mut self, event: ExploreEvent) -> Result<(), AppError> {
        let sanitized = event.sanitized();
        let line = serde_json::to_string(&sanitized).map_err(|err| {
            AppError::new(
                ErrorCode::DaemonError,
                format!("failed to serialize explore event: {err}"),
            )
        })?;

        writeln!(self.file, "{line}").and_then(|()| self.file.flush()).map_err(|err| {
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
                format!("failed to read exploration journal {}: {err}", path.display()),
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

    for event in events {
        let host = event.host().trim();
        if !host.is_empty() {
            *host_counts.entry(host.to_string()).or_insert(0) += 1;
        }

        match event {
            ExploreEvent::Nav {
                host,
                path_pattern,
                title,
                interval_ms,
                ..
            } => {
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
            }
            ExploreEvent::SnapshotSummary {
                host,
                path_pattern,
                title,
                ..
            } => {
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
                }
            }
            ExploreEvent::Interaction {
                command,
                host,
                path_pattern,
                role,
                name,
                key,
                interval_ms,
                ..
            } => {
                if !host.is_empty() {
                    let entry = route_map
                        .entry((host.clone(), path_pattern.clone()))
                        .or_insert((0, None));
                    if entry.0 == 0 {
                        entry.0 = 1;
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
            }
            ExploreEvent::Signal { signal, .. } => {
                if !signal.is_empty() && seen_signals.insert(signal.clone()) {
                    signals.push(signal.clone());
                }
            }
        }
    }

    let mut hosts: Vec<HostCount> = host_counts
        .into_iter()
        .map(|(host, count)| HostCount { host, count })
        .collect();
    hosts.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.host.cmp(&b.host)));

    let mut routes: Vec<RouteEntry> = route_map
        .into_iter()
        .map(|((host, path_pattern), (visits, sample_title))| RouteEntry {
            host,
            path_pattern,
            visits,
            sample_title,
        })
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
                command: "open".to_string(),
                host: "FLOW.GOOGLE.COM".to_string(),
                path_pattern: "/projects/987654/edit?code=oauth_secret_123#access_token=tok_999"
                    .to_string(),
                title: Some(long_title.clone()),
                interval_ms: None,
            })
            .expect("record nav");

        recorder
            .record(ExploreEvent::Interaction {
                ts_ms: 2_500,
                command: "click".to_string(),
                host: "flow.google.com".to_string(),
                path_pattern: "/projects/987654/edit".to_string(),
                role: Some("button".to_string()),
                name: Some(long_name.clone()),
                input_type: None,
                key: None,
                interval_ms: Some(1_500),
            })
            .expect("record interaction");

        recorder
            .record(ExploreEvent::SnapshotSummary {
                ts_ms: 3_000,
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
            command: "open".to_string(),
            host: "FLOW.GOOGLE.COM\n[access]\r\t\x00".to_string(),
            path_pattern: "/projects/987654/create\n[[action_rules]]\r\x1b[31m?code=secret"
                .to_string(),
            title: Some("Title\nLine2".to_string()),
            interval_ms: None,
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
            command: "click".to_string(),
            host: "flow.google.com\r\n#evil".to_string(),
            path_pattern: "/clip/123456\nmode = \"deny\"".to_string(),
            role: Some("button".to_string()),
            name: Some("Play\nNext".to_string()),
            input_type: None,
            key: None,
            interval_ms: Some(1_000),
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
}
