use std::ffi::OsStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::cdp::CdpClient;
use crate::error::{AppError, ErrorCode};
use crate::human::driver::{
    InputDriver, KeySpec, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT, MouseButton,
};

const DEFAULT_MOUSE_EVENT_TIMEOUT: Duration = Duration::from_secs(2);
const OCCLUSION_WAKE_SETTLE: Duration = Duration::from_millis(150);

/// Clean CDP [`InputDriver`] dispatching strictly through `Input.*` on `page_session_id`.
#[derive(Clone)]
pub struct CdpInputDriver {
    client: CdpClient,
    page_session_id: String,
    event_timeout: Duration,
    wake_attempted: Arc<AtomicBool>,
}

impl CdpInputDriver {
    /// Creates a new driver targeting the main page CDP session (`page_session_id`).
    pub fn new(client: CdpClient, page_session_id: impl Into<String>) -> Self {
        Self {
            client,
            page_session_id: page_session_id.into(),
            event_timeout: DEFAULT_MOUSE_EVENT_TIMEOUT,
            wake_attempted: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Overrides the per-event timeout used before triggering `Page.bringToFront` recovery.
    pub fn with_event_timeout(mut self, timeout: Duration) -> Self {
        self.event_timeout = timeout;
        self
    }

    /// Returns the main page CDP session ID targeted by this driver.
    pub fn page_session_id(&self) -> &str {
        &self.page_session_id
    }

    async fn dispatch_mouse_with_occlusion_recovery(
        &self,
        event_type: &str,
        params: Value,
    ) -> Result<(), AppError> {
        let first = self
            .client
            .input_dispatch_mouse_event_with_timeout(
                &self.page_session_id,
                params.clone(),
                self.event_timeout,
            )
            .await;
        match first {
            Ok(()) => Ok(()),
            Err(err) if err.code == ErrorCode::ConnectTimeout => {
                // Attempt Page.bringToFront at most once per command/driver instance.
                if self.wake_attempted.swap(true, Ordering::AcqRel) {
                    return Err(AppError::new(
                        ErrorCode::ConnectTimeout,
                        format!(
                            "timed out dispatching {event_type} input: Chrome window may be minimized, hidden, or occluded on another Space"
                        ),
                    )
                    .with_hint(
                        "Bring the Chrome window onto the active desktop/Space and retry.",
                    ));
                }
                // On macOS, minimized/hidden Chrome windows suspend BeginMainFrame and stall
                // mouseMoved/mouseWheel indefinitely; wake the target and retry once.
                let _ = self.client.page_bring_to_front(&self.page_session_id).await;
                if !is_debug_instant() {
                    tokio::time::sleep(OCCLUSION_WAKE_SETTLE).await;
                }
                let retry_timeout = self.event_timeout.max(Duration::from_secs(3));
                match self
                    .client
                    .input_dispatch_mouse_event_with_timeout(
                        &self.page_session_id,
                        params,
                        retry_timeout,
                    )
                    .await
                {
                    Ok(()) => Ok(()),
                    Err(retry_err) if retry_err.code == ErrorCode::ConnectTimeout => {
                        Err(AppError::new(
                            ErrorCode::ConnectTimeout,
                            format!(
                                "timed out dispatching {event_type} input: Chrome window may be minimized, hidden, or occluded on another Space"
                            ),
                        )
                        .with_hint(
                            "Bring the Chrome window onto the active desktop/Space and retry.",
                        ))
                    }
                    Err(retry_err) => Err(retry_err),
                }
            }
            Err(err) => Err(err),
        }
    }
}

fn is_debug_instant() -> bool {
    std::env::var_os("MANUAL_BROWSER_DEBUG_INSTANT").as_deref() == Some(OsStr::new("1"))
}

fn should_emit_char_event(key: &KeySpec) -> bool {
    key.text.is_some() && (key.modifiers & (MOD_ALT | MOD_CTRL | MOD_META)) == 0
}

fn macos_editing_command(key: &KeySpec) -> Option<&'static str> {
    match (key.modifiers, key.code.as_str()) {
        (MOD_META, "KeyA") => Some("selectAll"),
        (MOD_META, "KeyC") => Some("copy"),
        (MOD_META, "KeyV") => Some("paste"),
        (MOD_META, "KeyX") => Some("cut"),
        (MOD_META, "KeyZ") => Some("undo"),
        (m, "KeyZ") if m == (MOD_META | MOD_SHIFT) => Some("redo"),
        (MOD_META, "ArrowDown") => Some("moveToEndOfDocument"),
        (MOD_META, "ArrowUp") => Some("moveToBeginningOfDocument"),
        _ => None,
    }
}

fn build_key_params(event_type: &str, key: &KeySpec, include_text: bool) -> Value {
    let mut params = json!({
        "type": event_type,
        "key": key.key,
        "code": key.code,
        "modifiers": key.modifiers,
    });
    if let Some(vk) = key.windows_virtual_key_code {
        params["windowsVirtualKeyCode"] = json!(vk);
    }
    if include_text {
        if let Some(text) = &key.text {
            params["text"] = json!(text);
        }
    }
    // macOS Chrome ignores synthetic Meta editing shortcuts without an explicit CDP command.
    if cfg!(target_os = "macos") && event_type == "rawKeyDown" {
        if let Some(cmd) = macos_editing_command(key) {
            params["commands"] = json!([cmd]);
        }
    }
    params
}

#[async_trait]
impl InputDriver for CdpInputDriver {
    async fn mouse_move(&self, x: f64, y: f64) -> Result<(), AppError> {
        self.dispatch_mouse_with_occlusion_recovery(
            "mouseMoved",
            json!({
                "type": "mouseMoved",
                "x": x,
                "y": y,
            }),
        )
        .await
    }

    async fn mouse_down(
        &self,
        x: f64,
        y: f64,
        button: MouseButton,
        click_count: i32,
    ) -> Result<(), AppError> {
        self.client
            .input_dispatch_mouse_event(
                &self.page_session_id,
                json!({
                    "type": "mousePressed",
                    "x": x,
                    "y": y,
                    "button": button.as_cdp_str(),
                    "clickCount": click_count,
                }),
            )
            .await
    }

    async fn mouse_up(
        &self,
        x: f64,
        y: f64,
        button: MouseButton,
        click_count: i32,
    ) -> Result<(), AppError> {
        self.client
            .input_dispatch_mouse_event(
                &self.page_session_id,
                json!({
                    "type": "mouseReleased",
                    "x": x,
                    "y": y,
                    "button": button.as_cdp_str(),
                    "clickCount": click_count,
                }),
            )
            .await
    }

    async fn mouse_wheel(&self, x: f64, y: f64, dx: f64, dy: f64) -> Result<(), AppError> {
        self.dispatch_mouse_with_occlusion_recovery(
            "mouseWheel",
            json!({
                "type": "mouseWheel",
                "x": x,
                "y": y,
                "deltaX": dx,
                "deltaY": dy,
            }),
        )
        .await
    }

    async fn key_down(&self, key: &KeySpec) -> Result<(), AppError> {
        let raw_down = build_key_params("rawKeyDown", key, false);
        self.client
            .input_dispatch_key_event(&self.page_session_id, raw_down)
            .await?;
        if should_emit_char_event(key) {
            let char_ev = build_key_params("char", key, true);
            self.client
                .input_dispatch_key_event(&self.page_session_id, char_ev)
                .await?;
        }
        Ok(())
    }

    async fn key_up(&self, key: &KeySpec) -> Result<(), AppError> {
        let up = build_key_params("keyUp", key, false);
        self.client
            .input_dispatch_key_event(&self.page_session_id, up)
            .await
    }

    async fn insert_text(&self, text: &str) -> Result<(), AppError> {
        self.client
            .input_insert_text(&self.page_session_id, text)
            .await
    }

    async fn sleep(&self, duration: Duration) -> Result<(), AppError> {
        if is_debug_instant() || duration.is_zero() {
            return Ok(());
        }
        tokio::time::sleep(duration).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::human::driver::MOD_SHIFT;

    #[test]
    fn test_build_key_params_and_char_gate() {
        let shifted_a = KeySpec {
            key: "A".to_string(),
            code: "KeyA".to_string(),
            text: Some("A".to_string()),
            modifiers: MOD_SHIFT,
            windows_virtual_key_code: Some(65),
        };
        assert!(should_emit_char_event(&shifted_a));

        let raw = build_key_params("rawKeyDown", &shifted_a, false);
        assert_eq!(raw["type"], "rawKeyDown");
        assert_eq!(raw["key"], "A");
        assert_eq!(raw["code"], "KeyA");
        assert_eq!(raw["modifiers"], MOD_SHIFT);
        assert_eq!(raw["windowsVirtualKeyCode"], 65);
        assert!(raw.get("text").is_none());

        let ch = build_key_params("char", &shifted_a, true);
        assert_eq!(ch["type"], "char");
        assert_eq!(ch["text"], "A");

        let ctrl_a = KeySpec {
            key: "a".to_string(),
            code: "KeyA".to_string(),
            text: Some("a".to_string()),
            modifiers: MOD_CTRL,
            windows_virtual_key_code: Some(65),
        };
        assert!(!should_emit_char_event(&ctrl_a));

        let enter = KeySpec {
            key: "Enter".to_string(),
            code: "Enter".to_string(),
            text: Some("\r".to_string()),
            modifiers: 0,
            windows_virtual_key_code: Some(13),
        };
        assert!(should_emit_char_event(&enter));
        let enter_char = build_key_params("char", &enter, true);
        assert_eq!(enter_char["text"], "\r");
        assert_eq!(enter_char["windowsVirtualKeyCode"], 13);

        let meta_a = KeySpec {
            key: "a".to_string(),
            code: "KeyA".to_string(),
            text: None,
            modifiers: MOD_META,
            windows_virtual_key_code: Some(65),
        };
        let meta_a_down = build_key_params("rawKeyDown", &meta_a, false);
        let meta_a_up = build_key_params("keyUp", &meta_a, false);
        if cfg!(target_os = "macos") {
            assert_eq!(meta_a_down["commands"], json!(["selectAll"]));
        } else {
            assert!(meta_a_down.get("commands").is_none());
        }
        assert!(meta_a_up.get("commands").is_none());

        let meta_shift_a = KeySpec {
            modifiers: MOD_META | MOD_SHIFT,
            ..meta_a
        };
        assert!(
            build_key_params("rawKeyDown", &meta_shift_a, false)
                .get("commands")
                .is_none()
        );

        let meta_arrow_down = KeySpec {
            key: "ArrowDown".to_string(),
            code: "ArrowDown".to_string(),
            text: None,
            modifiers: MOD_META,
            windows_virtual_key_code: Some(40),
        };
        let meta_down = build_key_params("rawKeyDown", &meta_arrow_down, false);
        let meta_down_up = build_key_params("keyUp", &meta_arrow_down, false);
        if cfg!(target_os = "macos") {
            assert_eq!(meta_down["commands"], json!(["moveToEndOfDocument"]));
        } else {
            assert!(meta_down.get("commands").is_none());
        }
        assert!(meta_down_up.get("commands").is_none());
    }
}
