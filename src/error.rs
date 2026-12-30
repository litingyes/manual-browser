use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Stable machine-readable error codes returned by `manual-browser`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    ChromeRemoteDebuggingDisabled,
    ChromeNotFound,
    ProfileInUse,
    SessionConfigMismatch,
    ConnectTimeout,
    TabGone,
    TabNotOwned,
    UnknownRef,
    StaleRef,
    Occluded,
    CdpError,
    DaemonError,
    InvalidArgs,
    PresetNotFound,
    PresetInvalid,
    PresetAmbiguous,
    PresetBlocked,
    PresetRateLimited,
    HandoffRequired,
    RegistryError,
}

impl ErrorCode {
    /// Returns the canonical `snake_case` string representation of this error code.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ChromeRemoteDebuggingDisabled => "chrome_remote_debugging_disabled",
            Self::ChromeNotFound => "chrome_not_found",
            Self::ProfileInUse => "profile_in_use",
            Self::SessionConfigMismatch => "session_config_mismatch",
            Self::ConnectTimeout => "connect_timeout",
            Self::TabGone => "tab_gone",
            Self::TabNotOwned => "tab_not_owned",
            Self::UnknownRef => "unknown_ref",
            Self::StaleRef => "stale_ref",
            Self::Occluded => "occluded",
            Self::CdpError => "cdp_error",
            Self::DaemonError => "daemon_error",
            Self::InvalidArgs => "invalid_args",
            Self::PresetNotFound => "preset_not_found",
            Self::PresetInvalid => "preset_invalid",
            Self::PresetAmbiguous => "preset_ambiguous",
            Self::PresetBlocked => "preset_blocked",
            Self::PresetRateLimited => "preset_rate_limited",
            Self::HandoffRequired => "handoff_required",
            Self::RegistryError => "registry_error",
        }
    }

    /// Returns the CLI process exit code associated with this error category.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::InvalidArgs
            | Self::SessionConfigMismatch
            | Self::PresetNotFound
            | Self::PresetInvalid
            | Self::PresetAmbiguous => 2,
            _ => 1,
        }
    }
}

impl std::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured error surfaced by CLI, daemon, and library layers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error("{code}: {message}")]
pub struct AppError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

impl AppError {
    /// Creates a new `AppError` with the given code and message.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
            details: None,
        }
    }

    /// Attaches an actionable recovery hint to this error.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Attaches structured diagnostic details to this error.
    pub fn with_details(mut self, details: serde_json::Value) -> Self {
        self.details = Some(details);
        self
    }

    /// Returns the CLI exit code for this error.
    pub fn exit_code(&self) -> i32 {
        self.code.exit_code()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_code_strings_and_exit_codes() {
        let cases = [
            (
                ErrorCode::ChromeRemoteDebuggingDisabled,
                "chrome_remote_debugging_disabled",
                1,
            ),
            (ErrorCode::ChromeNotFound, "chrome_not_found", 1),
            (ErrorCode::ProfileInUse, "profile_in_use", 1),
            (
                ErrorCode::SessionConfigMismatch,
                "session_config_mismatch",
                2,
            ),
            (ErrorCode::ConnectTimeout, "connect_timeout", 1),
            (ErrorCode::TabGone, "tab_gone", 1),
            (ErrorCode::TabNotOwned, "tab_not_owned", 1),
            (ErrorCode::UnknownRef, "unknown_ref", 1),
            (ErrorCode::StaleRef, "stale_ref", 1),
            (ErrorCode::Occluded, "occluded", 1),
            (ErrorCode::CdpError, "cdp_error", 1),
            (ErrorCode::DaemonError, "daemon_error", 1),
            (ErrorCode::InvalidArgs, "invalid_args", 2),
            (ErrorCode::PresetNotFound, "preset_not_found", 2),
            (ErrorCode::PresetInvalid, "preset_invalid", 2),
            (ErrorCode::PresetAmbiguous, "preset_ambiguous", 2),
            (ErrorCode::PresetBlocked, "preset_blocked", 1),
            (ErrorCode::PresetRateLimited, "preset_rate_limited", 1),
            (ErrorCode::HandoffRequired, "handoff_required", 1),
            (ErrorCode::RegistryError, "registry_error", 1),
        ];

        for (code, expected_str, expected_exit) in cases {
            assert_eq!(code.as_str(), expected_str);
            assert_eq!(code.exit_code(), expected_exit);
            let serialized = serde_json::to_string(&code).unwrap();
            assert_eq!(serialized, format!("\"{expected_str}\""));
        }

        let err = AppError::new(ErrorCode::InvalidArgs, "bad flag")
            .with_hint("check --help")
            .with_details(serde_json::json!({ "flag": "--bad" }));
        assert_eq!(err.code, ErrorCode::InvalidArgs);
        assert_eq!(err.message, "bad flag");
        assert_eq!(err.hint.as_deref(), Some("check --help"));
        assert!(err.details.is_some());
    }
}
