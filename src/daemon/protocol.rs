use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::config::{ConnectionMode, PacePreset, SessionId};
use crate::error::AppError;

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
    },
    TabUse {
        target: String,
    },
    TabClose {
        #[serde(default)]
        target_id: Option<String>,
    },
    Status,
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
    pub pace: PacePreset,
    pub seed: Option<u64>,
    pub chrome_path: Option<PathBuf>,
    pub connect_timeout_ms: u64,
    pub idle_timeout_secs: u64,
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
    pub seed: u64,
    pub owned_chrome_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolated_dir: Option<PathBuf>,
}

/// Endpoint descriptor written to `daemon.endpoint.json` on Windows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EndpointInfo {
    pub host: String,
    pub port: u16,
    pub token: String,
}
