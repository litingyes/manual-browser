use std::time::Duration;

use rand::Rng;
use rand::rngs::StdRng;
use serde::{Deserialize, Serialize};

use crate::config::PacePreset;

/// 3-state Hidden Markov Model representing session-level human attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttentionState {
    #[default]
    Focused,
    Browsing,
    Idle,
}

impl AttentionState {
    /// Returns the canonical lowercase label for CLI/JSON status output.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Focused => "focused",
            Self::Browsing => "browsing",
            Self::Idle => "idle",
        }
    }

    /// Delay multiplier applied to motor and typing timings in this attention state.
    pub fn delay_multiplier(&self) -> f64 {
        match self {
            Self::Focused => 0.85,
            Self::Browsing => 1.15,
            Self::Idle => 1.0,
        }
    }
}

/// Numerical parameters for each [`PacePreset`] from Spec Section 5.6.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaceParams {
    pub mouse_fitts_scale: f64,
    pub overshoot_prob: f64,
    pub click_hold_ms: (u64, u64),
    pub typing_median_ms: f64,
    pub typo_rate: f64,
    pub pre_click_hesitation_ms: (u64, u64),
    pub reading_dwell_ms: (u64, u64),
    pub idle_pause_ms: Option<(u64, u64)>,
    pub reading_wpm: (f64, f64),
    pub scan_prob: f64,
}

impl PaceParams {
    /// Returns the exact parameter profile for the given [`PacePreset`].
    pub fn for_preset(preset: PacePreset) -> Self {
        match preset {
            PacePreset::Brisk => Self {
                mouse_fitts_scale: 0.65,
                overshoot_prob: 0.04,
                click_hold_ms: (45, 95),
                typing_median_ms: 55.0,
                typo_rate: 0.005,
                pre_click_hesitation_ms: (60, 150),
                reading_dwell_ms: (200, 1000),
                idle_pause_ms: None,
                reading_wpm: (260.0, 420.0),
                scan_prob: 0.0,
            },
            PacePreset::Natural => Self {
                mouse_fitts_scale: 1.00,
                overshoot_prob: 0.10,
                click_hold_ms: (60, 140),
                typing_median_ms: 95.0,
                typo_rate: 0.020,
                pre_click_hesitation_ms: (150, 400),
                reading_dwell_ms: (600, 3500),
                idle_pause_ms: Some((2000, 5000)),
                reading_wpm: (260.0, 420.0),
                scan_prob: 0.30,
            },
            PacePreset::Careful => Self {
                mouse_fitts_scale: 1.35,
                overshoot_prob: 0.14,
                click_hold_ms: (85, 170),
                typing_median_ms: 135.0,
                typo_rate: 0.025,
                pre_click_hesitation_ms: (250, 600),
                reading_dwell_ms: (1200, 6000),
                idle_pause_ms: Some((4000, 9000)),
                reading_wpm: (260.0, 420.0),
                scan_prob: 0.40,
            },
        }
    }
}

/// Samples the next HMM attention state.
///
/// - `Focused`: 75% stay `Focused`, 22% -> `Browsing`, 3% -> `Idle` (`Browsing` in `Brisk`).
/// - `Browsing`: 30% -> `Focused`, 60% stay `Browsing`, 10% -> `Idle` (`Browsing` in `Brisk`).
/// - `Idle`: 55% -> `Browsing`, 45% -> `Focused` (never stays `Idle`).
pub fn step_attention(state: AttentionState, pace: PacePreset, rng: &mut StdRng) -> AttentionState {
    let roll: f64 = rng.random();
    let idle_enabled = pace != PacePreset::Brisk;
    match state {
        AttentionState::Focused => {
            if roll < 0.75 {
                AttentionState::Focused
            } else if roll < 0.97 || !idle_enabled {
                AttentionState::Browsing
            } else {
                AttentionState::Idle
            }
        }
        AttentionState::Browsing => {
            if roll < 0.30 {
                AttentionState::Focused
            } else if roll < 0.90 || !idle_enabled {
                AttentionState::Browsing
            } else {
                AttentionState::Idle
            }
        }
        AttentionState::Idle => {
            if roll < 0.55 {
                AttentionState::Browsing
            } else {
                AttentionState::Focused
            }
        }
    }
}

/// Samples a uniform millisecond duration within `bounds`.
pub fn sample_ms(bounds: (u64, u64), rng: &mut StdRng) -> Duration {
    Duration::from_millis(rng.random_range(bounds.0..=bounds.1))
}

/// Computes bounded viewport reading dwell from readable word count and WPM (260-420).
pub fn compute_reading_dwell(
    word_count: usize,
    scale: f64,
    params: &PaceParams,
    attention: AttentionState,
    rng: &mut StdRng,
) -> Duration {
    if !scale.is_finite() || scale <= 0.0 {
        return Duration::ZERO;
    }

    let wpm = rng.random_range(params.reading_wpm.0..=params.reading_wpm.1);
    let raw_ms = (word_count as f64 / wpm)
        * 60_000.0
        * scale
        * params.mouse_fitts_scale
        * attention.delay_multiplier();
    let (min_ms, max_ms) = params.reading_dwell_ms;
    let clamped_ms = raw_ms.round().clamp(min_ms as f64, max_ms as f64) as u64;
    Duration::from_millis(clamped_ms)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rand::SeedableRng;
    use rand::rngs::StdRng;

    use crate::config::PacePreset;
    use crate::human::HumanEngine;
    use crate::human::cognitive::{AttentionState, PaceParams, step_attention};
    use crate::human::driver::RecordingDriver;

    #[tokio::test]
    async fn test_reading_dwell_and_hmm_clamps() {
        let cases = [
            (PacePreset::Brisk, 200u64, 1000u64),
            (PacePreset::Natural, 600u64, 3500u64),
            (PacePreset::Careful, 1200u64, 6000u64),
        ];

        for (preset, min_ms, max_ms) in cases {
            for words in [0usize, 5, 25, 200, 10_000] {
                let mut engine = HumanEngine::new(preset, 42);
                let driver = RecordingDriver::new();
                engine.reading_dwell(&driver, words, 1.0).await.unwrap();
                let slept = driver.total_sleep();
                assert!(
                    slept >= Duration::from_millis(min_ms)
                        && slept <= Duration::from_millis(max_ms),
                    "preset={preset} words={words} slept={slept:?} out of {min_ms}..={max_ms}ms"
                );
            }
        }

        // Idle is disabled in brisk
        let mut rng = StdRng::seed_from_u64(1234);
        let mut state = AttentionState::Focused;
        for _ in 0..5000 {
            state = step_attention(state, PacePreset::Brisk, &mut rng);
            assert_ne!(
                state,
                AttentionState::Idle,
                "Idle must never occur in brisk preset"
            );
        }

        // Idle never transitions directly to Idle in any preset
        for preset in [PacePreset::Brisk, PacePreset::Natural, PacePreset::Careful] {
            let mut idle_rng = StdRng::seed_from_u64(5678);
            for _ in 0..1000 {
                let next = step_attention(AttentionState::Idle, preset, &mut idle_rng);
                assert_ne!(next, AttentionState::Idle);
            }
        }

        // Verify exact idle pause clamps configured in PaceParams
        assert_eq!(
            PaceParams::for_preset(PacePreset::Brisk).idle_pause_ms,
            None
        );
        assert_eq!(
            PaceParams::for_preset(PacePreset::Natural).idle_pause_ms,
            Some((2000, 5000))
        );
        assert_eq!(
            PaceParams::for_preset(PacePreset::Careful).idle_pause_ms,
            Some((4000, 9000))
        );
    }

    #[test]
    fn test_attention_state_labels_and_multipliers() {
        assert_eq!(AttentionState::Focused.as_str(), "focused");
        assert_eq!(AttentionState::Browsing.as_str(), "browsing");
        assert_eq!(AttentionState::Idle.as_str(), "idle");
        assert_eq!(AttentionState::Focused.delay_multiplier(), 0.85);
        assert_eq!(AttentionState::Browsing.delay_multiplier(), 1.15);
    }
}
