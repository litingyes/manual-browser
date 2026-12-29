use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{AppError, ErrorCode};

/// CDP domains strictly permitted by the clean-CDP invariant in v0.1.
pub const ALLOWED_CDP_DOMAINS: &[&str] = &[
    "Target",
    "Page",
    "Accessibility",
    "DOM",
    "Input",
    "Network",
    "Emulation",
    "Browser",
];

/// CDP methods explicitly forbidden even inside otherwise allowed domains.
pub const FORBIDDEN_CDP_METHODS: &[&str] = &["Page.addScriptToEvaluateOnNewDocument"];

/// Validates that a CDP method belongs to an allowed domain and is not explicitly forbidden.
pub fn validate_cdp_method(method: &str) -> Result<(), AppError> {
    if FORBIDDEN_CDP_METHODS.contains(&method) {
        return Err(AppError::new(
            ErrorCode::CdpError,
            format!("forbidden CDP method blocked before wire: {method}"),
        )
        .with_hint(
            "manual-browser enforces zero Runtime/script-injection CDP calls in default operation.",
        ));
    }

    let Some((domain, command)) = method.split_once('.') else {
        return Err(AppError::new(
            ErrorCode::CdpError,
            format!("invalid CDP method name (expected Domain.method): {method}"),
        ));
    };

    if domain.is_empty() || command.is_empty() || !ALLOWED_CDP_DOMAINS.contains(&domain) {
        return Err(AppError::new(
            ErrorCode::CdpError,
            format!("disallowed CDP domain or method blocked before wire: {method}"),
        )
        .with_hint(
            "Allowed CDP domains are Target, Page, Accessibility, DOM, Input, Network, Emulation, and Browser.",
        ));
    }

    Ok(())
}

/// Incoming asynchronous CDP event delivered over a flattened WebSocket connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CdpEvent {
    pub method: String,
    #[serde(default, rename = "sessionId")]
    pub session_id: Option<String>,
    #[serde(default)]
    pub params: Value,
}

/// JSON-RPC error payload returned by Chrome for a CDP command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdpErrorPayload {
    pub code: i64,
    pub message: String,
    #[serde(default)]
    pub data: Option<String>,
}

/// Target descriptor returned by `Target.getTargets` and Target events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetInfo {
    #[serde(rename = "targetId")]
    pub target_id: String,
    #[serde(rename = "type")]
    pub target_type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub attached: bool,
    #[serde(default, rename = "openerId")]
    pub opener_id: Option<String>,
    #[serde(default, rename = "parentFrameId")]
    pub parent_frame_id: Option<String>,
}

/// Returns true if an `AppError` represents CDP JSON-RPC `-32601 Method not found`.
pub fn is_method_not_found(err: &AppError) -> bool {
    err.details
        .as_ref()
        .and_then(|d| d.get("cdp_code"))
        .and_then(Value::as_i64)
        == Some(-32601)
}

/// Returns true if an `AppError` indicates that a target or flattened session is already gone.
pub fn is_session_gone_error(err: &AppError) -> bool {
    let code = err
        .details
        .as_ref()
        .and_then(|d| d.get("cdp_code"))
        .and_then(Value::as_i64);
    if code == Some(-32001) {
        return true;
    }

    let msg = err.message.to_ascii_lowercase();
    msg.contains("session with given id not found")
        || msg.contains("target closed")
        || msg.contains("no target with given id")
        || msg.contains("not attached")
        || msg.contains("detached")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_validate_cdp_method_rules() {
        for allowed in [
            "Target.attachToTarget",
            "Page.enable",
            "Accessibility.getFullAXTree",
            "DOM.getBoxModel",
            "Input.dispatchMouseEvent",
            "Network.enable",
            "Emulation.setAutomationOverride",
            "Browser.close",
        ] {
            assert!(
                validate_cdp_method(allowed).is_ok(),
                "should allow {allowed}"
            );
        }

        for denied in [
            "Runtime.enable",
            "Runtime.evaluate",
            "Page.addScriptToEvaluateOnNewDocument",
            "Debugger.enable",
            "Console.enable",
            "NoDotMethod",
            ".empty",
            "Page.",
        ] {
            let err = validate_cdp_method(denied).unwrap_err();
            assert_eq!(err.code, ErrorCode::CdpError, "should deny {denied}");
        }
    }

    #[test]
    fn test_error_classifiers() {
        let not_found = AppError::new(ErrorCode::CdpError, "CDP error -32601")
            .with_details(json!({ "cdp_code": -32601 }));
        assert!(is_method_not_found(&not_found));
        assert!(!is_session_gone_error(&not_found));

        let gone_code =
            AppError::new(ErrorCode::CdpError, "gone").with_details(json!({ "cdp_code": -32001 }));
        assert!(is_session_gone_error(&gone_code));

        let gone_msg = AppError::new(ErrorCode::CdpError, "Target closed");
        assert!(is_session_gone_error(&gone_msg));
    }
}
