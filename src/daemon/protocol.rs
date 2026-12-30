use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::config::{ConnectionMode, PacePreset, SessionId};
use crate::error::AppError;
use crate::preset::{HandoffState, PresetBinding, PresetWarning};

/// Target property requested by [`DaemonCommand::Get`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GetKind {
    Url,
    Title,
    Text,
    Value,
    Attr,
    Box,
}

/// Cardinal scroll direction for [`DaemonCommand::Scroll`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScrollDirection {
    Up,
    Down,
    Left,
    Right,
}

/// IPC command variants executed by the persistent session daemon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum DaemonCommand {
    Open {
        url: String,
    },
    Back,
    Forward,
    Reload {
        #[serde(default)]
        ignore_cache: bool,
    },
    Snapshot {
        #[serde(default)]
        interactive_only: bool,
        #[serde(default)]
        delta: bool,
        #[serde(default)]
        max_depth: Option<usize>,
    },
    Get {
        kind: GetKind,
        #[serde(default)]
        ref_id: Option<String>,
        #[serde(default)]
        attr: Option<String>,
    },
    Screenshot {
        #[serde(default)]
        path: Option<PathBuf>,
        #[serde(default)]
        full_page: bool,
        #[serde(default)]
        annotate: bool,
    },
    Click {
        ref_id: String,
    },
    DblClick {
        ref_id: String,
    },
    Hover {
        ref_id: String,
    },
    Fill {
        ref_id: String,
        text: String,
    },
    Type {
        ref_id: String,
        text: String,
    },
    Press {
        key: String,
    },
    Scroll {
        direction: ScrollDirection,
        #[serde(default)]
        px: Option<f64>,
    },
    Wait {
        #[serde(default)]
        ms: Option<u64>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    TabList,
    TabNew {
        #[serde(default)]
        url: Option<String>,
        #[serde(default)]
        focus: bool,
    },
    TabUse {
        target: String,
        #[serde(default)]
        focus: bool,
    },
    TabClose {
        #[serde(default)]
        target_id: Option<String>,
    },
    Status,
    PresetResume,
    PresetStatus,
    PresetVerifyLive {
        name: String,
        #[serde(default)]
        project_presets_dir: Option<PathBuf>,
    },
    ExploreStart {
        #[serde(default)]
        fresh: bool,
    },
    ExploreStop,
    ExploreStatus,
    ExploreCapture {
        #[serde(default)]
        note: Option<String>,
    },
    Close {
        #[serde(default)]
        keep_tab: bool,
    },
    Shutdown {
        #[serde(default)]
        retain_target: bool,
    },
}

/// Newline-delimited JSON IPC request sent from CLI client to daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcRequest {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub client_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pace: Option<PacePreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_mode: Option<ConnectionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_presets_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub explore: bool,
    pub command: DaemonCommand,
}

impl IpcRequest {
    /// Builds a new request carrying the current crate version and a fresh request ID.
    pub fn new(command: DaemonCommand) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            token: None,
            client_version: env!("CARGO_PKG_VERSION").to_string(),
            pace: None,
            connection_mode: None,
            seed: None,
            timeout_ms: None,
            preset: None,
            project_presets_dir: None,
            explore: false,
            command,
        }
    }
}

/// Runtime metadata attached to every IPC response envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResponseMeta {
    pub session: String,
    pub target_id: Option<String>,
    pub pace: PacePreset,
    pub attention_state: String,
    pub elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_binding: Option<PresetBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_guide_hint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_required: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exploring: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<PresetWarning>,
}

/// Newline-delimited JSON IPC response sent from daemon to CLI client.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    pub id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    pub meta: ResponseMeta,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AppError>,
}

impl IpcResponse {
    /// Creates a successful IPC response.
    pub fn ok(id: String, data: Value, meta: ResponseMeta) -> Self {
        Self {
            id,
            ok: true,
            data: Some(data),
            meta,
            error: None,
        }
    }

    /// Creates an error IPC response.
    pub fn err(id: String, error: AppError, meta: ResponseMeta) -> Self {
        Self {
            id,
            ok: false,
            data: None,
            meta,
            error: Some(error),
        }
    }
}

/// Configuration used to start a persistent session daemon.
#[derive(Debug, Clone)]
pub struct DaemonStartOpts {
    pub session: SessionId,
    pub connection_mode: ConnectionMode,
    pub explicit_pace: Option<PacePreset>,
    pub seed: Option<u64>,
    pub chrome_path: Option<PathBuf>,
    pub connect_timeout_ms: u64,
    pub idle_timeout_secs: u64,
    pub preset: Option<String>,
    pub project_presets_dir: Option<PathBuf>,
    pub exploring: bool,
}

/// Persistent session state recorded in `sessions/<session>/daemon.meta.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonMeta {
    pub pid: u32,
    pub binary_version: String,
    pub connection_mode: ConnectionMode,
    pub ws_url: String,
    pub owned_targets: Vec<String>,
    pub target_id: Option<String>,
    pub last_url: Option<String>,
    pub pace: PacePreset,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit_pace: Option<PacePreset>,
    pub seed: u64,
    pub owned_chrome_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolated_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_binding: Option<PresetBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_pending: Option<HandoffState>,
    #[serde(default)]
    pub exploring: bool,
}

/// Endpoint descriptor written to `daemon.endpoint.json` on Windows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndpointInfo {
    pub host: String,
    pub port: u16,
    pub token: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset::{HandoffState, HandoffTriggerKind, PresetBinding};

    #[test]
    fn test_legacy_daemon_meta_deserializes_with_defaults() {
        let legacy_json = serde_json::json!({
            "pid": 12345,
            "binary_version": "0.1.0",
            "connection_mode": "DefaultReuse",
            "ws_url": "ws://127.0.0.1:9222/devtools/browser/abc",
            "owned_targets": ["T1"],
            "target_id": "T1",
            "last_url": "https://example.com",
            "pace": "natural",
            "seed": 42,
            "owned_chrome_pid": null
        });

        let meta: DaemonMeta = serde_json::from_value(legacy_json).expect("legacy DaemonMeta");
        assert_eq!(meta.explicit_pace, None);
        assert_eq!(meta.window_id, None);
        assert_eq!(meta.preset_name, None);
        assert_eq!(meta.preset_path, None);
        assert_eq!(meta.preset_binding, None);
        assert_eq!(meta.handoff_pending, None);
        assert!(!meta.exploring);
    }

    #[test]
    fn test_daemon_meta_round_trips_preset_handoff_and_explicit_pace() {
        let handoff = HandoffState {
            trigger_kind: HandoffTriggerKind::Url,
            rule_id: None,
            matched_pattern: Some("accounts.google.com/*".to_string()),
            target_id: Some("T1".to_string()),
            url: "https://accounts.google.com/signin".to_string(),
            target_name: None,
            detected_at_ms: 1_700_000_000_000,
        };
        let meta = DaemonMeta {
            pid: 99,
            binary_version: "0.2.0".to_string(),
            connection_mode: ConnectionMode::Isolated,
            ws_url: "ws://127.0.0.1:9222/devtools/browser/xyz".to_string(),
            owned_targets: vec!["T1".to_string()],
            target_id: Some("T1".to_string()),
            last_url: Some("https://accounts.google.com/signin".to_string()),
            pace: PacePreset::Careful,
            explicit_pace: Some(PacePreset::Brisk),
            seed: 7,
            owned_chrome_pid: Some(100),
            isolated_dir: None,
            window_id: Some(42),
            preset_name: Some("google-flow".to_string()),
            preset_path: Some(PathBuf::from("/tmp/presets/google-flow")),
            preset_binding: Some(PresetBinding::Explicit),
            handoff_pending: Some(handoff.clone()),
            exploring: true,
        };

        let encoded = serde_json::to_string(&meta).unwrap();
        let decoded: DaemonMeta = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.explicit_pace, Some(PacePreset::Brisk));
        assert_eq!(decoded.window_id, Some(42));
        assert_eq!(decoded.preset_name.as_deref(), Some("google-flow"));
        assert_eq!(
            decoded.preset_path.as_deref(),
            Some(std::path::Path::new("/tmp/presets/google-flow"))
        );
        assert_eq!(decoded.preset_binding, Some(PresetBinding::Explicit));
        assert_eq!(decoded.handoff_pending, Some(handoff));
        assert!(decoded.exploring);
    }

    #[test]
    fn test_response_meta_omits_empty_optional_fields() {
        let meta = ResponseMeta {
            session: "default".to_string(),
            target_id: Some("T1".to_string()),
            pace: PacePreset::Natural,
            attention_state: "focused".to_string(),
            elapsed_ms: 5,
            preset: None,
            preset_binding: None,
            preset_guide_hint: None,
            handoff_required: None,
            exploring: None,
            warnings: Vec::new(),
        };

        let val = serde_json::to_value(&meta).unwrap();
        let obj = val.as_object().unwrap();
        for omitted in [
            "preset",
            "preset_binding",
            "preset_guide_hint",
            "handoff_required",
            "exploring",
            "warnings",
        ] {
            assert!(
                !obj.contains_key(omitted),
                "expected empty ResponseMeta field {omitted} to be omitted, got: {val}"
            );
        }
    }
}
