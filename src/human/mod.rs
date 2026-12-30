pub mod cdp_driver;
pub mod cognitive;
pub mod driver;
pub mod motor;
pub mod typing;

use std::time::Duration;

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

use crate::config::PacePreset;
use crate::error::AppError;

pub use cdp_driver::CdpInputDriver;
pub use cognitive::{AttentionState, PaceParams};
pub use driver::{InputDriver, KeySpec, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT, MouseButton, Rect};
pub use motor::MAX_SCROLL_DISTANCE_PX;
pub use typing::estimate_typing_timeout_ms;

const VISUAL_SCAN_MIN_DIST: f64 = 200.0;

/// Stateful L1 motor kinematics and L2 cognitive pacing engine.
///
/// Pure with respect to CDP and networking; all side effects flow through [`InputDriver`].
pub struct HumanEngine {
    pace: PacePreset,
    seed: u64,
    rng: StdRng,
    attention: AttentionState,
    cursor: (f64, f64),
    cursor_initialized: bool,
}

impl HumanEngine {
    /// Creates a new deterministic engine seeded from `seed`.
    pub fn new(pace: PacePreset, seed: u64) -> Self {
        Self {
            pace,
            seed,
            rng: StdRng::seed_from_u64(seed),
            attention: AttentionState::Focused,
            cursor: (0.0, 0.0),
            cursor_initialized: false,
        }
    }

    /// Updates the active pace preset for subsequent actions.
    pub fn set_pace(&mut self, pace: PacePreset) {
        self.pace = pace;
    }

    /// Returns the active pace preset.
    pub fn pace(&self) -> PacePreset {
        self.pace
    }

    /// Returns the current HMM attention state.
    pub fn attention(&self) -> AttentionState {
        self.attention
    }

    /// Returns the current virtual cursor coordinates `(x, y)`.
    pub fn cursor(&self) -> (f64, f64) {
        self.cursor
    }

    /// Returns the RNG seed backing this engine.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Places the initial virtual cursor inside the viewport `[20%, 80%]` region once.
    pub fn ensure_cursor_initialized(&mut self, viewport_w: f64, viewport_h: f64) {
        if self.cursor_initialized {
            return;
        }
        if viewport_w.is_finite() && viewport_h.is_finite() && viewport_w > 0.0 && viewport_h > 0.0
        {
            let x = self
                .rng
                .random_range((viewport_w * 0.2)..=(viewport_w * 0.8));
            let y = self
                .rng
                .random_range((viewport_h * 0.2)..=(viewport_h * 0.8));
            self.cursor = (x, y);
        } else {
            self.cursor = (0.0, 0.0);
        }
        self.cursor_initialized = true;
    }

    /// Samples a 2D truncated Gaussian point inside the safe inner `[15%, 85%]` bounds of `rect`.
    pub fn sample_box_point(&mut self, rect: Rect) -> (f64, f64) {
        motor::sample_box_point(rect, &mut self.rng)
    }

    /// Moves the virtual cursor to `target` using a Minimum-Jerk trajectory and Fitts's Law timing.
    pub async fn move_to(
        &mut self,
        driver: &dyn InputDriver,
        target: (f64, f64),
        target_width: f64,
    ) -> Result<(), AppError> {
        let params = PaceParams::for_preset(self.pace);
        let plan = motor::plan_move(
            self.cursor,
            target,
            target_width,
            &params,
            self.attention.delay_multiplier(),
            &mut self.rng,
        );

        for pt in &plan.points {
            if !pt.dt.is_zero() {
                driver.sleep(pt.dt).await?;
            }
            driver.mouse_move(pt.x, pt.y).await?;
            self.cursor = (pt.x, pt.y);
        }

        if let Some(pause) = plan.overshoot_pause {
            driver.sleep(pause).await?;
            for pt in &plan.correction_points {
                if !pt.dt.is_zero() {
                    driver.sleep(pt.dt).await?;
                }
                driver.mouse_move(pt.x, pt.y).await?;
                self.cursor = (pt.x, pt.y);
            }
        }

        self.cursor = target;
        self.cursor_initialized = true;
        Ok(())
    }

    /// Performs an optional pre-click visual scan, moves to `target`, hesitates, and left-clicks.
    pub async fn click_point(
        &mut self,
        driver: &dyn InputDriver,
        target: (f64, f64),
        box_rect: Rect,
        nearby_scan_hint: Option<(f64, f64)>,
    ) -> Result<(), AppError> {
        let params = PaceParams::for_preset(self.pace);
        let dist = (target.0 - self.cursor.0).hypot(target.1 - self.cursor.1);
        if dist > VISUAL_SCAN_MIN_DIST
            && params.scan_prob > 0.0
            && self.rng.random_bool(params.scan_prob)
        {
            if let Some(hint) = nearby_scan_hint {
                self.move_to(driver, hint, 120.0).await?;
                let glance = Duration::from_millis(self.rng.random_range(80..=200));
                driver.sleep(glance).await?;
            }
        }

        self.move_to(driver, target, box_rect.width).await?;
        let hesitation = cognitive::sample_ms(params.pre_click_hesitation_ms, &mut self.rng);
        driver.sleep(hesitation).await?;

        driver
            .mouse_down(target.0, target.1, MouseButton::Left, 1)
            .await?;
        let hold = cognitive::sample_ms(params.click_hold_ms, &mut self.rng);
        driver.sleep(hold).await?;
        driver
            .mouse_up(target.0, target.1, MouseButton::Left, 1)
            .await?;

        self.advance_attention(driver, &params).await?;
        Ok(())
    }

    /// Moves to `target`, hesitates, and emits a double left-click.
    pub async fn dblclick_point(
        &mut self,
        driver: &dyn InputDriver,
        target: (f64, f64),
        box_rect: Rect,
    ) -> Result<(), AppError> {
        let params = PaceParams::for_preset(self.pace);
        self.move_to(driver, target, box_rect.width).await?;
        let hesitation = cognitive::sample_ms(params.pre_click_hesitation_ms, &mut self.rng);
        driver.sleep(hesitation).await?;

        driver
            .mouse_down(target.0, target.1, MouseButton::Left, 1)
            .await?;
        let hold1 = cognitive::sample_ms(params.click_hold_ms, &mut self.rng);
        driver.sleep(hold1).await?;
        driver
            .mouse_up(target.0, target.1, MouseButton::Left, 1)
            .await?;

        let gap = Duration::from_millis(self.rng.random_range(60..=140));
        driver.sleep(gap).await?;

        driver
            .mouse_down(target.0, target.1, MouseButton::Left, 2)
            .await?;
        let hold2 = cognitive::sample_ms(params.click_hold_ms, &mut self.rng);
        driver.sleep(hold2).await?;
        driver
            .mouse_up(target.0, target.1, MouseButton::Left, 2)
            .await?;

        self.advance_attention(driver, &params).await?;
        Ok(())
    }

    /// Moves to `target` and pauses briefly to settle hover state.
    pub async fn hover_point(
        &mut self,
        driver: &dyn InputDriver,
        target: (f64, f64),
        box_rect: Rect,
    ) -> Result<(), AppError> {
        let params = PaceParams::for_preset(self.pace);
        self.move_to(driver, target, box_rect.width).await?;
        let settle = cognitive::sample_ms(params.pre_click_hesitation_ms, &mut self.rng);
        driver.sleep(settle).await?;
        self.advance_attention(driver, &params).await?;
        Ok(())
    }

    /// Types text using LogNormal timing, optional QWERTY typos, and chunked non-ASCII `insert_text`.
    pub async fn type_text(
        &mut self,
        driver: &dyn InputDriver,
        text: &str,
        suppress_typos: bool,
    ) -> Result<(), AppError> {
        let params = PaceParams::for_preset(self.pace);
        typing::type_text(
            driver,
            text,
            suppress_typos,
            &params,
            self.attention.delay_multiplier(),
            &mut self.rng,
        )
        .await?;
        self.advance_attention(driver, &params).await?;
        Ok(())
    }

    /// Selects all text (`Meta+a` on macOS, `Control+a` elsewhere) and presses `Backspace`.
    pub async fn select_all_and_clear(&mut self, driver: &dyn InputDriver) -> Result<(), AppError> {
        let select_all = if cfg!(target_os = "macos") {
            "Meta+a"
        } else {
            "Control+a"
        };
        self.press_key(driver, select_all).await?;
        let pause_between = Duration::from_millis(self.rng.random_range(60..=140));
        driver.sleep(pause_between).await?;
        self.press_key(driver, "Backspace").await?;
        let pause_after = Duration::from_millis(self.rng.random_range(60..=140));
        driver.sleep(pause_after).await?;
        Ok(())
    }

    /// Moves the text caret to the end of the focused input or textarea.
    pub async fn move_caret_to_end(&mut self, driver: &dyn InputDriver) -> Result<(), AppError> {
        let to_end = if cfg!(target_os = "macos") {
            "Meta+ArrowDown"
        } else {
            "Control+End"
        };
        self.press_key(driver, to_end).await?;
        let pause = Duration::from_millis(self.rng.random_range(40..=100));
        driver.sleep(pause).await?;
        Ok(())
    }

    /// Presses and releases a single key or modifier chord (e.g., `"Enter"`, `"Control+a"`).
    pub async fn press_key(
        &mut self,
        driver: &dyn InputDriver,
        key_expr: &str,
    ) -> Result<(), AppError> {
        typing::press_key_chord(driver, key_expr, &mut self.rng).await
    }

    /// Emits pulsed wheel scrolling bursts at the current virtual cursor coordinates.
    pub async fn scroll_pulsed(
        &mut self,
        driver: &dyn InputDriver,
        dx: f64,
        dy: f64,
    ) -> Result<(), AppError> {
        let params = PaceParams::for_preset(self.pace);
        let pulses = motor::plan_scroll_pulses(dx, dy, &mut self.rng);
        for pulse in pulses {
            driver
                .mouse_wheel(self.cursor.0, self.cursor.1, pulse.dx, pulse.dy)
                .await?;
            if !pulse.delay_after.is_zero() {
                driver.sleep(pulse.delay_after).await?;
            }
        }
        self.advance_attention(driver, &params).await?;
        Ok(())
    }

    /// Sleeps for a bounded WPM reading dwell derived from viewport readable word count.
    pub async fn reading_dwell(
        &mut self,
        driver: &dyn InputDriver,
        word_count: usize,
        scale: f64,
    ) -> Result<(), AppError> {
        let params = PaceParams::for_preset(self.pace);
        let dwell = cognitive::compute_reading_dwell(
            word_count,
            scale,
            &params,
            self.attention,
            &mut self.rng,
        );
        if !dwell.is_zero() {
            driver.sleep(dwell).await?;
        }
        Ok(())
    }

    async fn advance_attention(
        &mut self,
        driver: &dyn InputDriver,
        params: &PaceParams,
    ) -> Result<(), AppError> {
        let next = cognitive::step_attention(self.attention, self.pace, &mut self.rng);
        if next == AttentionState::Idle {
            if let Some(bounds) = params.idle_pause_ms {
                let pause = cognitive::sample_ms(bounds, &mut self.rng);
                driver.sleep(pause).await?;
            }
            self.attention =
                cognitive::step_attention(AttentionState::Idle, self.pace, &mut self.rng);
        } else {
            self.attention = next;
        }
        Ok(())
    }
}
