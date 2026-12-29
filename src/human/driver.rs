use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::AppError;

/// CDP modifier bitmask flags (`Input.dispatchKeyEvent`).
pub const MOD_ALT: u32 = 1;
pub const MOD_CTRL: u32 = 2;
pub const MOD_META: u32 = 4;
pub const MOD_SHIFT: u32 = 8;

/// Axis-aligned bounding rectangle in CSS viewport pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Mouse button accepted by [`InputDriver`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

impl MouseButton {
    /// Returns the CDP `Input.dispatchMouseEvent` button name.
    pub fn as_cdp_str(&self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }
}

/// Platform-independent key event specification produced by the typing engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySpec {
    pub key: String,
    pub code: String,
    pub text: Option<String>,
    pub modifiers: u32,
    pub windows_virtual_key_code: Option<i32>,
}

/// Abstraction separating pure human kinematics/timing from concrete input transport.
#[async_trait]
pub trait InputDriver: Send + Sync {
    async fn mouse_move(&self, x: f64, y: f64) -> Result<(), AppError>;
    async fn mouse_down(
        &self,
        x: f64,
        y: f64,
        button: MouseButton,
        click_count: i32,
    ) -> Result<(), AppError>;
    async fn mouse_up(
        &self,
        x: f64,
        y: f64,
        button: MouseButton,
        click_count: i32,
    ) -> Result<(), AppError>;
    async fn mouse_wheel(&self, x: f64, y: f64, dx: f64, dy: f64) -> Result<(), AppError>;
    async fn key_down(&self, key: &KeySpec) -> Result<(), AppError>;
    async fn key_up(&self, key: &KeySpec) -> Result<(), AppError>;
    async fn insert_text(&self, text: &str) -> Result<(), AppError>;
    async fn sleep(&self, duration: Duration) -> Result<(), AppError>;
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq)]
pub enum RecordedEvent {
    MouseMove {
        x: f64,
        y: f64,
    },
    MouseDown {
        x: f64,
        y: f64,
        button: MouseButton,
        click_count: i32,
    },
    MouseUp {
        x: f64,
        y: f64,
        button: MouseButton,
        click_count: i32,
    },
    MouseWheel {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    KeyDown(KeySpec),
    KeyUp(KeySpec),
    InsertText(String),
    Sleep(Duration),
}

/// In-memory test double recording every input event and requested sleep duration.
#[cfg(test)]
#[derive(Debug, Default)]
pub struct RecordingDriver {
    events: std::sync::Mutex<Vec<RecordedEvent>>,
}

#[cfg(test)]
impl RecordingDriver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn events(&self) -> Vec<RecordedEvent> {
        self.events.lock().unwrap().clone()
    }

    pub fn total_sleep(&self) -> Duration {
        self.events()
            .into_iter()
            .filter_map(|e| match e {
                RecordedEvent::Sleep(d) => Some(d),
                _ => None,
            })
            .sum()
    }

    /// Reconstructs typed text by replaying `key_down` (Backspace/Enter/Tab/text) and `insert_text`.
    pub fn replay_text(&self) -> String {
        let mut out = String::new();
        for ev in self.events() {
            match ev {
                RecordedEvent::KeyDown(spec) => {
                    if spec.key == "Backspace" {
                        out.pop();
                    } else if spec.key == "Enter" {
                        out.push('\n');
                    } else if spec.key == "Tab" {
                        out.push('\t');
                    } else if let Some(text) = spec.text {
                        out.push_str(&text);
                    }
                }
                RecordedEvent::InsertText(s) => out.push_str(&s),
                _ => {}
            }
        }
        out
    }

    fn push(&self, ev: RecordedEvent) {
        self.events.lock().unwrap().push(ev);
    }
}

#[cfg(test)]
#[async_trait]
impl InputDriver for RecordingDriver {
    async fn mouse_move(&self, x: f64, y: f64) -> Result<(), AppError> {
        self.push(RecordedEvent::MouseMove { x, y });
        Ok(())
    }

    async fn mouse_down(
        &self,
        x: f64,
        y: f64,
        button: MouseButton,
        click_count: i32,
    ) -> Result<(), AppError> {
        self.push(RecordedEvent::MouseDown {
            x,
            y,
            button,
            click_count,
        });
        Ok(())
    }

    async fn mouse_up(
        &self,
        x: f64,
        y: f64,
        button: MouseButton,
        click_count: i32,
    ) -> Result<(), AppError> {
        self.push(RecordedEvent::MouseUp {
            x,
            y,
            button,
            click_count,
        });
        Ok(())
    }

    async fn mouse_wheel(&self, x: f64, y: f64, dx: f64, dy: f64) -> Result<(), AppError> {
        self.push(RecordedEvent::MouseWheel { x, y, dx, dy });
        Ok(())
    }

    async fn key_down(&self, key: &KeySpec) -> Result<(), AppError> {
        self.push(RecordedEvent::KeyDown(key.clone()));
        Ok(())
    }

    async fn key_up(&self, key: &KeySpec) -> Result<(), AppError> {
        self.push(RecordedEvent::KeyUp(key.clone()));
        Ok(())
    }

    async fn insert_text(&self, text: &str) -> Result<(), AppError> {
        self.push(RecordedEvent::InsertText(text.to_string()));
        Ok(())
    }

    async fn sleep(&self, duration: Duration) -> Result<(), AppError> {
        self.push(RecordedEvent::Sleep(duration));
        Ok(())
    }
}
