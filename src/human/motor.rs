use std::time::Duration;

use rand::Rng;
use rand::rngs::StdRng;
use rand_distr::{Distribution, Normal};

use crate::human::cognitive::PaceParams;
use crate::human::driver::Rect;

const FITTS_A_MS: f64 = 80.0;
const FITTS_B_MS: f64 = 115.0;
const OVERSHOOT_MIN_DIST: f64 = 180.0;

/// Maximum Euclidean scroll distance permitted for a single scroll command or pulse plan.
pub const MAX_SCROLL_DISTANCE_PX: f64 = 100_000.0;

/// Single point along a mouse movement trajectory.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrajectoryPoint {
    pub x: f64,
    pub y: f64,
    pub dt: Duration,
}

/// Planned mouse move, optionally including an overshoot segment and corrective return.
#[derive(Debug, Clone, PartialEq)]
pub struct MovePlan {
    pub points: Vec<TrajectoryPoint>,
    pub overshot: bool,
    pub overshoot_pause: Option<Duration>,
    pub correction_points: Vec<TrajectoryPoint>,
}

/// Single wheel scroll burst event and post-event delay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollPulse {
    pub dx: f64,
    pub dy: f64,
    pub delay_after: Duration,
}

/// Samples a target point from a 2D truncated Gaussian (`sigma = W/6, H/6`) clamped to `[15%, 85%]`.
///
/// Safely handles tiny or degenerate boxes without panicking, guaranteeing containment inside
/// `[rect.x, rect.x + rect.width] x [rect.y, rect.y + rect.height]`.
pub fn sample_box_point(rect: Rect, rng: &mut StdRng) -> (f64, f64) {
    let w = if rect.width.is_finite() {
        rect.width.max(0.0)
    } else {
        0.0
    };
    let h = if rect.height.is_finite() {
        rect.height.max(0.0)
    } else {
        0.0
    };
    let base_x = if rect.x.is_finite() { rect.x } else { 0.0 };
    let base_y = if rect.y.is_finite() { rect.y } else { 0.0 };

    let x = sample_truncated_axis(base_x, w, rng);
    let y = sample_truncated_axis(base_y, h, rng);
    (x, y)
}

fn sample_truncated_axis(origin: f64, size: f64, rng: &mut StdRng) -> f64 {
    if size <= 0.0 {
        return origin;
    }

    let min_v = origin + size * 0.15;
    let max_v = origin + size * 0.85;
    let center = origin + size * 0.5;
    let sigma = size / 6.0;

    if let Ok(normal) = Normal::new(center, sigma) {
        for _ in 0..16 {
            let candidate = normal.sample(rng);
            if candidate.is_finite() && candidate >= min_v && candidate <= max_v {
                return candidate.clamp(origin, origin + size);
            }
        }
        let fallback = normal.sample(rng);
        if fallback.is_finite() {
            return fallback.clamp(min_v, max_v).clamp(origin, origin + size);
        }
    }

    center.clamp(origin, origin + size)
}

/// Computes Fitts's Law duration in milliseconds: `a + b * log2(1 + D / max(W, 12))`.
pub fn fitts_duration_ms(
    distance: f64,
    target_width: f64,
    fitts_scale: f64,
    attention_mult: f64,
) -> f64 {
    let d = distance.max(0.0);
    let w = if target_width.is_finite() {
        target_width.max(12.0)
    } else {
        12.0
    };
    (FITTS_A_MS + FITTS_B_MS * (1.0 + d / w).log2()) * fitts_scale * attention_mult
}

fn is_finite_point(p: (f64, f64)) -> bool {
    p.0.is_finite() && p.1.is_finite()
}

/// Generates a Minimum-Jerk (`10t^3 - 15t^4 + 6t^5`) trajectory with perpendicular arc and decaying tremor.
pub fn generate_minimum_jerk_segment(
    from: (f64, f64),
    to: (f64, f64),
    target_width: f64,
    pace: &PaceParams,
    attention_mult: f64,
    rng: &mut StdRng,
) -> Vec<TrajectoryPoint> {
    if !is_finite_point(from) || !is_finite_point(to) {
        return Vec::new();
    }

    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    let dist = dx.hypot(dy);

    if !dist.is_finite() {
        return Vec::new();
    }

    if dist < 1.0 {
        return vec![
            TrajectoryPoint {
                x: from.0,
                y: from.1,
                dt: Duration::ZERO,
            },
            TrajectoryPoint {
                x: to.0,
                y: to.1,
                dt: Duration::from_millis(rng.random_range(10..=16)),
            },
        ];
    }

    let total_ms = fitts_duration_ms(dist, target_width, pace.mouse_fitts_scale, attention_mult);
    let nominal_step_ms = rng.random_range(10.0..=16.0);
    let steps = (total_ms / nominal_step_ms).round().max(4.0) as usize;
    let step_dt = Duration::from_secs_f64((total_ms / steps as f64) / 1000.0);

    // Perpendicular unit vector for gentle quadratic arc (3-10% of distance).
    let nx = -dy / dist;
    let ny = dx / dist;
    let arc_sign = if rng.random_bool(0.5) { 1.0 } else { -1.0 };
    let arc_mag = rng.random_range(0.03..=0.10) * dist * arc_sign;

    let mut points = Vec::with_capacity(steps + 1);
    points.push(TrajectoryPoint {
        x: from.0,
        y: from.1,
        dt: Duration::ZERO,
    });

    for i in 1..steps {
        let tau = i as f64 / steps as f64;
        let t2 = tau * tau;
        let t3 = t2 * tau;
        let s = 10.0 * t3 - 15.0 * t3 * tau + 6.0 * t3 * t2;
        let arc = 4.0 * s * (1.0 - s) * arc_mag;
        let tremor_amp = rng.random_range(0.4..=1.2) * (1.0 - tau);
        let jitter_x = rng.random_range(-tremor_amp..=tremor_amp);
        let jitter_y = rng.random_range(-tremor_amp..=tremor_amp);

        points.push(TrajectoryPoint {
            x: from.0 + dx * s + nx * arc + jitter_x,
            y: from.1 + dy * s + ny * arc + jitter_y,
            dt: step_dt,
        });
    }

    points.push(TrajectoryPoint {
        x: to.0,
        y: to.1,
        dt: step_dt,
    });
    points
}

/// Plans a mouse movement from `from` to `to`, triggering overshoot + correction on long moves.
pub fn plan_move(
    from: (f64, f64),
    to: (f64, f64),
    target_width: f64,
    pace: &PaceParams,
    attention_mult: f64,
    rng: &mut StdRng,
) -> MovePlan {
    if !is_finite_point(from) || !is_finite_point(to) {
        return MovePlan {
            points: Vec::new(),
            overshot: false,
            overshoot_pause: None,
            correction_points: Vec::new(),
        };
    }

    let dx = to.0 - from.0;
    let dy = to.1 - from.1;
    let dist = dx.hypot(dy);

    if !dist.is_finite() {
        return MovePlan {
            points: Vec::new(),
            overshot: false,
            overshoot_pause: None,
            correction_points: Vec::new(),
        };
    }

    if dist > OVERSHOOT_MIN_DIST && rng.random_bool(pace.overshoot_prob) {
        let ux = dx / dist;
        let uy = dy / dist;
        let nx = -uy;
        let ny = ux;
        let overshoot_ratio = rng.random_range(0.04..=0.11);
        let lateral = rng.random_range(-0.02..=0.02) * dist;
        let overshoot_pt = (
            to.0 + ux * dist * overshoot_ratio + nx * lateral,
            to.1 + uy * dist * overshoot_ratio + ny * lateral,
        );

        let points = generate_minimum_jerk_segment(
            from,
            overshoot_pt,
            target_width,
            pace,
            attention_mult,
            rng,
        );
        let overshoot_pause = Some(Duration::from_millis(rng.random_range(40..=100)));
        let correction_points = generate_minimum_jerk_segment(
            overshoot_pt,
            to,
            target_width,
            pace,
            attention_mult,
            rng,
        );

        MovePlan {
            points,
            overshot: true,
            overshoot_pause,
            correction_points,
        }
    } else {
        MovePlan {
            points: generate_minimum_jerk_segment(
                from,
                to,
                target_width,
                pace,
                attention_mult,
                rng,
            ),
            overshot: false,
            overshoot_pause: None,
            correction_points: Vec::new(),
        }
    }
}

/// Breaks `(dx, dy)` wheel scroll into human-like bursts of 2-4 events (`80-180px` each).
///
/// On long scrolls (`hypot(dx, dy) > 600px`), appends a small reverse-scroll adjustment
/// (`30-90px`) with 10% probability.
pub fn plan_scroll_pulses(dx: f64, dy: f64, rng: &mut StdRng) -> Vec<ScrollPulse> {
    let raw_total = dx.hypot(dy);
    if !raw_total.is_finite() || raw_total < 1e-6 {
        return Vec::new();
    }

    let ux = dx / raw_total;
    let uy = dy / raw_total;
    let total = raw_total.clamp(-MAX_SCROLL_DISTANCE_PX, MAX_SCROLL_DISTANCE_PX);
    let mut remaining = total;
    let mut pulses = Vec::new();

    while remaining > 0.0 {
        let burst_size = rng.random_range(2..=4);
        for i in 0..burst_size {
            if remaining <= 0.0 {
                break;
            }
            let step = rng.random_range(80.0_f64..=180.0_f64).min(remaining);
            remaining -= step;
            let delay_after = if remaining <= 0.0 {
                Duration::ZERO
            } else if i + 1 < burst_size {
                Duration::from_millis(rng.random_range(45..=120))
            } else {
                Duration::from_millis(rng.random_range(250..=650))
            };
            pulses.push(ScrollPulse {
                dx: ux * step,
                dy: uy * step,
                delay_after,
            });
        }
    }

    if total > 600.0 && rng.random_bool(0.10) {
        if let Some(last) = pulses.last_mut() {
            last.delay_after = Duration::from_millis(rng.random_range(180..=380));
        }
        let rev = rng.random_range(30.0..=90.0);
        pulses.push(ScrollPulse {
            dx: -ux * rev,
            dy: -uy * rev,
            delay_after: Duration::ZERO,
        });
    }

    pulses
}

#[cfg(test)]
mod tests {
    use rand::SeedableRng;
    use rand::rngs::StdRng;

    use crate::config::PacePreset;
    use crate::human::cognitive::PaceParams;
    use crate::human::driver::{RecordedEvent, RecordingDriver, Rect};
    use crate::human::{HumanEngine, motor};

    #[test]
    fn test_minimum_jerk_trajectory_properties() {
        let pace = PaceParams::for_preset(PacePreset::Natural);
        let from = (100.0, 100.0);
        let to = (600.0, 100.0); // D = 500px

        let mut rng = StdRng::seed_from_u64(7);
        let single = motor::generate_minimum_jerk_segment(from, to, 80.0, &pace, 1.0, &mut rng);
        assert!(single.len() >= 10);
        assert_eq!((single.first().unwrap().x, single.first().unwrap().y), from);
        assert_eq!((single.last().unwrap().x, single.last().unwrap().y), to);

        let displacements: Vec<f64> = single
            .windows(2)
            .map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y))
            .collect();
        let (peak_idx, _) = displacements
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap();
        let len = displacements.len();
        assert!(
            peak_idx >= len / 3 && peak_idx <= (2 * len) / 3,
            "expected peak displacement idx {peak_idx} in middle third of {len}"
        );

        let mut overshoots = 0usize;
        let trials = 200usize;
        for seed in 0..trials as u64 {
            let mut trial_rng = StdRng::seed_from_u64(1000 + seed);
            let plan = motor::plan_move(from, to, 80.0, &pace, 1.0, &mut trial_rng);
            assert_eq!(
                (
                    plan.points.first().unwrap().x,
                    plan.points.first().unwrap().y
                ),
                from
            );
            let final_pt = if plan.overshot {
                overshoots += 1;
                assert!(plan.overshoot_pause.is_some());
                assert!(!plan.correction_points.is_empty());
                plan.correction_points.last().unwrap()
            } else {
                plan.points.last().unwrap()
            };
            assert_eq!((final_pt.x, final_pt.y), to);
        }

        let rate = overshoots as f64 / trials as f64;
        assert!(
            (0.04..=0.20).contains(&rate),
            "expected overshoot rate in [0.04, 0.20], got {rate:.3} ({overshoots}/{trials})"
        );
    }

    #[test]
    fn test_gaussian_box_sampling_bounds_and_tiny_box() {
        let mut engine = HumanEngine::new(PacePreset::Natural, 99);
        let rect = Rect {
            x: 100.0,
            y: 200.0,
            width: 200.0,
            height: 40.0,
        };
        let center = (rect.x + rect.width * 0.5, rect.y + rect.height * 0.5);
        let min_x = rect.x + rect.width * 0.15;
        let max_x = rect.x + rect.width * 0.85;
        let min_y = rect.y + rect.height * 0.15;
        let max_y = rect.y + rect.height * 0.85;

        let mut prev_was_center = false;
        for _ in 0..500 {
            let (x, y) = engine.sample_box_point(rect);
            assert!(
                (min_x..=max_x).contains(&x),
                "x={x} out of [{min_x}, {max_x}]"
            );
            assert!(
                (min_y..=max_y).contains(&y),
                "y={y} out of [{min_y}, {max_y}]"
            );
            let is_center = (x, y) == center;
            assert!(
                !(prev_was_center && is_center),
                "sampled exact center twice in a row"
            );
            prev_was_center = is_center;
        }

        for tiny in [
            Rect {
                x: 10.0,
                y: 20.0,
                width: 1.0,
                height: 1.0,
            },
            Rect {
                x: 10.0,
                y: 20.0,
                width: 0.5,
                height: 0.5,
            },
        ] {
            for _ in 0..50 {
                let (x, y) = engine.sample_box_point(tiny);
                assert!(
                    (tiny.x..=tiny.x + tiny.width).contains(&x),
                    "tiny x={x} out of [{}, {}]",
                    tiny.x,
                    tiny.x + tiny.width
                );
                assert!(
                    (tiny.y..=tiny.y + tiny.height).contains(&y),
                    "tiny y={y} out of [{}, {}]",
                    tiny.y,
                    tiny.y + tiny.height
                );
            }
        }
    }

    #[tokio::test]
    async fn test_seeded_determinism() {
        let mut e1 = HumanEngine::new(PacePreset::Natural, 42);
        let mut e2 = HumanEngine::new(PacePreset::Natural, 42);
        let d1 = RecordingDriver::new();
        let d2 = RecordingDriver::new();

        e1.ensure_cursor_initialized(1280.0, 800.0);
        e2.ensure_cursor_initialized(1280.0, 800.0);
        let rect = Rect {
            x: 500.0,
            y: 300.0,
            width: 120.0,
            height: 40.0,
        };
        let p1 = e1.sample_box_point(rect);
        let p2 = e2.sample_box_point(rect);
        assert_eq!(p1, p2);

        e1.click_point(&d1, p1, rect, Some((420.0, 260.0)))
            .await
            .unwrap();
        e2.click_point(&d2, p2, rect, Some((420.0, 260.0)))
            .await
            .unwrap();
        e1.type_text(&d1, "Deterministic typing 123!", false)
            .await
            .unwrap();
        e2.type_text(&d2, "Deterministic typing 123!", false)
            .await
            .unwrap();
        e1.scroll_pulsed(&d1, 0.0, 900.0).await.unwrap();
        e2.scroll_pulsed(&d2, 0.0, 900.0).await.unwrap();

        assert_eq!(d1.events(), d2.events());
        assert_eq!(e1.attention(), e2.attention());
        assert_eq!(e1.cursor(), e2.cursor());
    }

    #[tokio::test]
    async fn test_scroll_pulses_net_delta() {
        let mut engine = HumanEngine::new(PacePreset::Natural, 42);
        engine.ensure_cursor_initialized(1280.0, 720.0);
        let driver = RecordingDriver::new();

        engine.scroll_pulsed(&driver, 0.0, 900.0).await.unwrap();
        let wheel_events: Vec<f64> = driver
            .events()
            .into_iter()
            .filter_map(|e| match e {
                RecordedEvent::MouseWheel { dy, .. } => Some(dy),
                _ => None,
            })
            .collect();

        assert!(
            wheel_events.len() >= 5,
            "expected multiple wheel bursts, got {}",
            wheel_events.len()
        );
        let net_dy: f64 = wheel_events.iter().sum();
        assert!(
            (800.0..=910.0).contains(&net_dy),
            "expected net dy near 900 (allowing optional 30-90px reverse adjustment), got {net_dy}"
        );
    }

    #[test]
    fn test_non_finite_coordinates_do_not_panic_or_emit_invalid_points() {
        let pace = PaceParams::for_preset(PacePreset::Natural);
        let invalid_pairs = [
            ((f64::NAN, 0.0), (100.0, 100.0)),
            ((0.0, 0.0), (f64::NAN, 100.0)),
            ((0.0, 0.0), (100.0, f64::NAN)),
            ((f64::INFINITY, 0.0), (100.0, 100.0)),
            ((0.0, 0.0), (f64::NEG_INFINITY, 100.0)),
            ((-f64::MAX, 0.0), (f64::MAX, 0.0)),
        ];

        for (idx, (from, to)) in invalid_pairs.into_iter().enumerate() {
            let mut seg_rng = StdRng::seed_from_u64(10 + idx as u64);
            let seg =
                motor::generate_minimum_jerk_segment(from, to, 80.0, &pace, 1.0, &mut seg_rng);
            assert!(
                seg.is_empty(),
                "expected empty segment for {from:?} -> {to:?}"
            );
            assert!(seg.iter().all(|p| p.x.is_finite() && p.y.is_finite()));

            let mut plan_rng = StdRng::seed_from_u64(20 + idx as u64);
            let plan = motor::plan_move(from, to, 80.0, &pace, 1.0, &mut plan_rng);
            assert!(plan.points.is_empty());
            assert!(!plan.overshot);
            assert!(plan.overshoot_pause.is_none());
            assert!(plan.correction_points.is_empty());
            assert!(
                plan.points
                    .iter()
                    .chain(plan.correction_points.iter())
                    .all(|p| p.x.is_finite() && p.y.is_finite())
            );
        }
    }

    #[test]
    fn test_plan_scroll_pulses_clamps_extreme_finite_distances() {
        let max_pulses = (motor::MAX_SCROLL_DISTANCE_PX / 80.0).ceil() as usize + 1;
        let cases = [
            (0.0, 1e20, 1.0_f64),
            (0.0, -1e20, -1.0_f64),
            (1e20, 0.0, 1.0_f64),
            (-1e20, 0.0, -1.0_f64),
        ];

        for (idx, (dx, dy, sign)) in cases.into_iter().enumerate() {
            let mut rng = StdRng::seed_from_u64(42 + idx as u64);
            let pulses = motor::plan_scroll_pulses(dx, dy, &mut rng);
            assert!(!pulses.is_empty());
            assert!(
                pulses.len() <= max_pulses,
                "expected at most {max_pulses} pulses, got {}",
                pulses.len()
            );
            assert!(pulses.iter().all(|p| p.dx.is_finite() && p.dy.is_finite()));
            let net = if dx.abs() > dy.abs() {
                pulses.iter().map(|p| p.dx).sum::<f64>()
            } else {
                pulses.iter().map(|p| p.dy).sum::<f64>()
            };
            let min_mag = motor::MAX_SCROLL_DISTANCE_PX - 90.0;
            assert!(
                (min_mag..=motor::MAX_SCROLL_DISTANCE_PX + 1e-6).contains(&(net * sign)),
                "expected bounded net scroll for ({dx}, {dy}), got {net}"
            );
        }

        let mut inf_rng = StdRng::seed_from_u64(99);
        assert!(motor::plan_scroll_pulses(f64::MAX, f64::MAX, &mut inf_rng).is_empty());
        assert!(motor::plan_scroll_pulses(f64::INFINITY, 0.0, &mut inf_rng).is_empty());
        assert!(motor::plan_scroll_pulses(f64::NAN, 0.0, &mut inf_rng).is_empty());
    }
}
