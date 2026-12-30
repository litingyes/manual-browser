---
title: "Modeling a Human Hand and Mind: L1 Kinematics & L2 Attention"
description: "Inside manual-browser's decoupled pacing engine: Minimum-Jerk trajectories, Fitts's Law, LogNormal typing with QWERTY typos, content-aware reading dwell, and the 3-state attention HMM."
date: "2026-12-30"
blogPost: true
seriesOrder: 3
readingTime: "9 min read"
tags:
  - Human Pacing
  - Kinematics
  - Attention HMM
  - Rust
sidebar: false
prev: false
next: false
pageClass: blog-post-page
head:
  - - meta
    - property: og:type
      content: article
  - - meta
    - property: article:published_time
      content: "2026-12-30"
---

# Modeling a Human Hand and Mind: L1 Kinematics & L2 Attention

> This is Part 3 of a four-part series on `manual-browser`. In [Part 2](/blog/clean-cdp-boundary), we locked down the CDP transport so nothing touches `Runtime.*` or the page DOM. Now let's look at the other half of acting manual: **why `sleep(random(500, 2000))` still looks synthetic, and how `src/human/` models motion and attention instead.**

## Why Uniform Random `sleep` Still Looks Synthetic

When a human reaches for a button or types a sentence, timing is never flat white noise.

A hand speeds up smoothly, peaks near the middle of the movement, slows down as it approaches the target, and occasionally nudges past a long jump before pulling back. Typing speeds up on familiar pairs like `th` and `er`, pauses briefly at spaces and punctuation, and occasionally hits a neighboring key. Between actions, reading a dense page takes longer than glancing at a login form, and focus drifts up and down over a session.

A uniform random sleep before a dead-center teleport click fixes none of those shapes—it just produces a slower robot.

Before writing a single curve, though, we enforced two architectural rules inside `src/human/`:

1. **Hard read/write split:** Read commands (`snapshot`, `get`, `screenshot`, `status`, `tab list`, `doctor`, `skills`) bypass the pacing engine completely and return with zero artificial delay. Agents should never pay a "human tax" just to look at the page. Write commands (`open`, `click`, `dblclick`, `hover`, `fill`, `type`, `press`, `scroll`) always go through `HumanEngine`.
2. **Zero CDP or network dependency:** `HumanEngine` talks exclusively through the async `InputDriver` trait (`mouse_move`, `mouse_down`, `mouse_up`, `mouse_wheel`, `key_down`, `key_up`, `insert_text`, `sleep`). That single boundary lets unit tests swap in an in-memory `RecordingDriver` with `--seed` determinism (`StdRng::seed_from_u64`), and leaves a clean socket for future native OS drivers.

<ArchifyDiagram
  name="human-pacing-pipeline"
  alt="L1 & L2 Human Pacing Pipeline"
  caption="Read commands bypass pacing with zero delay, navigation triggers bounded reading dwell, and write commands flow through visual scan, Minimum-Jerk paths, sensitive-input typo suppression, InputDriver, and HMM attention updates."
/>

## L1 Mouse Kinematics (`src/human/motor.rs`)

### A Cursor That Remembers Where It Was

A stateless CLI that starts every move from `(0, 0)` teleports on every command. Because `manual-browser` runs a persistent daemon per session, `HumanEngine` keeps a continuous virtual cursor `(x, y)` initialized once inside `[20%, 80%]` of the viewport (`ensure_cursor_initialized`). Every subsequent click, hover, or scroll starts from wherever the hand last rested.

### Minimum-Jerk Paths & Fitts's Law

In biomechanics, point-to-point human reaches closely minimize jerk (the derivative of acceleration). `generate_minimum_jerk_segment()` parametrizes progress along a fifth-order polynomial:

<div class="formula-block">
  s(τ) = 10τ<sup>3</sup> − 15τ<sup>4</sup> + 6τ<sup>5</sup>, &nbsp; τ ∈ [0, 1]
</div>

A straight line using `s(τ)` already has a natural bell-shaped velocity profile (slow start, peak velocity near the middle third, smooth deceleration). On top of that, we add two subtle imperfections:

- A gentle perpendicular quadratic arc (`4 · s · (1 − s) · arc_mag`) offset by `3–10%` of the distance.
- Decaying hand micro-tremor (`±0.4–1.2 px` scaled by `1 − τ`), which fades cleanly to zero at the exact endpoint so clicks never miss.

Total movement duration comes from **Fitts's Law**, scaled by the active pace preset and attention state:

<div class="formula-block">
  T = (80 + 115 · log<sub>2</sub>(1 + D / max(W, 12))) · k<sub>pace</sub> · k<sub>attention</sub> &nbsp;ms
</div>

Points are sampled roughly every `10–16 ms` (`~60–100 Hz`), with at least 4 steps per segment.

### Overshoot, Gaussian Click Points & Separate Holds

Three small details keep long sequences from feeling uncanny:

- **Overshoot and correction:** When distance `D > 180 px`, the move overshoots by `4–11%` (with `±2%` lateral drift) at `4%` / `10%` / `14%` probability depending on preset, pauses `40–100 ms`, and executes a short Minimum-Jerk return onto the target.
- **No dead-center precision:** Click points are sampled from a 2D truncated Gaussian (`σ_x = W / 6`, `σ_y = H / 6`) clamped to the safe inner `[15%, 85%]` rectangle of the element's visible clipped box. Degenerate `1×1 px` targets are clamped safely without panicking.
- **Real press duration:** `mousedown` and `mouseup` fire as separate events separated by a `45–170 ms` hold (and `dblclick` adds a `60–140 ms` inter-click gap before sending `clickCount: 2`).

## L1 Keyboard & Wheel Mechanics (`src/human/typing.rs`, `src/human/cdp_driver.rs`)

### Right-Skewed LogNormal Cadence

Human inter-key intervals are right-skewed: most keys arrive quickly, with a long tail of brief hesitations. `inter_key_delay()` samples from `LogNormal(ln(median), 0.35)` (clamped to `[0.4×, 3.2×]` of the preset median, with a `15 ms` floor), then applies context multipliers:

- **Common English bigrams** (`th`, `he`, `in`, `er`, `an`, `re`, `on`, `at`, `en`, `nd`): `0.78×`
- **Spaces:** `1.20×`
- **Digits, uppercase letters, and punctuation:** `1.35×–1.60×`

Each key holds down for `35–95 ms` between `rawKeyDown` and `keyUp`.

### QWERTY Typos (and When to Turn Them Off)

On ASCII letters, `type_text()` occasionally hits a real neighboring key on a US QWERTY layout (`qwerty_neighbor`), preserves case, pauses `160–320 ms` as if noticing the slip, taps `Backspace`, pauses `70–150 ms`, and types the intended letter.

Of course, mistyping into a password box or a numeric amount field is miserable—and sometimes triggers extra validation. Before typing, `src/snapshot/guard.rs` checks the live input type via `DOM.describeNode` and **automatically suppresses typos** on `password`, `number`, `email`, `url`, `tel`, `date`, and `spinbutton` controls.

For non-ASCII text (Chinese, Japanese, Korean, emoji), contiguous runs are chunked into `1–4` Unicode scalar bursts sent via `Input.insertText` with `180–450 ms` pauses between bursts—mirroring IME candidate commits without mangling graphemes.

### Two Real Chromium/macOS Quirks in `CdpInputDriver`

Putting a pure motor engine in front of real Chrome surfaced two platform bugs worth sharing:

1. **macOS ignores synthetic `Meta` editing chords:** Sending `Meta+a` (`rawKeyDown` + `keyUp`) alone does not select text in macOS Chrome. `CdpInputDriver` attaches explicit CDP `"commands"` to `rawKeyDown` on macOS (`selectAll`, `copy`, `paste`, `cut`, `undo`, `redo`, `moveToEndOfDocument`, `moveToBeginningOfDocument`) so `fill` (select-all + `Backspace` + type) and `type` (jump to end + append) work identically across OSes.
2. **Hidden windows stall `BeginMainFrame`:** On macOS, if a Chrome window is minimized or tucked behind another Space, `Input.dispatchMouseEvent` for `mouseMoved` or `mouseWheel` can hang indefinitely. `CdpInputDriver` applies a `2 s` timeout, calls `Page.bringToFront`, waits `150 ms`, and retries once before returning a clear `connect_timeout` hint.

### Pulsed Wheel Scrolling

Rather than jumping `900 px` in one wheel event, `plan_scroll_pulses()` splits scrolls (hard-capped at `100,000 px`) into bursts of `2–4` events (`80–180 px` each, `45–120 ms` intra-burst gap, `250–650 ms` inter-burst pause). On scrolls longer than `600 px`, there is a `10%` chance of pausing `180–380 ms` and nudging back `30–90 px`—just like rolling slightly past the paragraph you wanted.

## L2 Cognitive Pacing & the 3-State Attention HMM (`src/human/cognitive.rs`)

Motor physics cover what happens *during* an action. L2 covers what happens *between* them.

<ArchifyDiagram
  name="attention-hmm-lifecycle"
  alt="Attention HMM Lifecycle"
  caption="Three-state attention Markov chain updated after each write command: brisk disables Idle, while natural/careful emit one bounded pause before returning to Browsing or Focused."
/>

### Content-Aware Reading Dwell

After `open` (and at `0.5×` scale after `back`, `forward`, and `reload`), `manual-browser` counts readable words directly from the accessibility tree via `count_readable_words()` (`src/snapshot/tree.rs`): whitespace-delimited Latin words plus CJK ideographs/kana/hangul converted at `ceil(cjk_chars / 1.8)`. It divides by a sampled `260–420 WPM`, multiplies by the pace and attention scales, and clamps to the preset bounds (`0.2–1.0 s`, `0.6–3.5 s`, or `1.2–6.0 s`).

### Pre-Click Visual Scan & Hesitation

On moves longer than `200 px`, `natural` (`30%`) and `careful` (`40%`) may briefly drift toward a nearby anchor (`20–280 px` from the target center via `find_nearby_scan_hint()`), pause `80–200 ms`, then move onto the button and hesitate (`60–600 ms`) before `mousedown`.

### A 3-State Attention HMM That Never Chain-Stalls

After each write action, `step_attention()` advances a compact Markov chain:

- **`Focused` (`0.85×` delay):** `75%` stay `Focused`, `22%` → `Browsing`, `3%` → `Idle` (folds to `Browsing` in `brisk`).
- **`Browsing` (`1.15×` delay):** `30%` → `Focused`, `60%` stay `Browsing`, `10%` → `Idle` (folds to `Browsing` in `brisk`).
- **`Idle`:** Injects **one** bounded pause (`2.0–5.0 s` in `natural`, `4.0–9.0 s` in `careful`), then immediately transitions out (`55%` → `Browsing`, `45%` → `Focused`). Consecutive commands can never chain into infinite idle stalls.

## Presets, Reproducibility & Honest Boundaries

Every preset bundles these knobs together—with **no CLI flag to disable pacing on write commands**:

| Parameter | `brisk` | `natural` (default) | `careful` |
| --- | --- | --- | --- |
| Fitts timing scale | `0.65×` | `1.00×` | `1.35×` |
| Overshoot rate (`D > 180 px`) | `4%` | `10%` | `14%` |
| Click hold (`down → up`) | `45–95 ms` | `60–140 ms` | `85–170 ms` |
| Typing median interval | `55 ms` | `95 ms` | `135 ms` |
| QWERTY typo rate | `0.5%` | `2.0%` | `2.5%` |
| Visual scan probability (`D > 200 px`) | `0%` | `30%` | `40%` |
| Pre-click hesitation | `60–150 ms` | `150–400 ms` | `250–600 ms` |
| Reading dwell bounds | `0.2–1.0 s` | `0.6–3.5 s` | `1.2–6.0 s` |
| `Idle` pause bounds | Disabled | `2.0–5.0 s` | `4.0–9.0 s` |

When Site Presets are active, pace precedence is `--pace` > `--explore` (`careful`) > `preset.default_pace` > `natural`. And whenever you need repeatable CI or unit tests, pass `--seed <u64>` when starting a session to freeze the entire RNG stream—same cursor start, same curve, same typo placements, same attention walk.

What L1/L2 intentionally does *not* claim: it is not L3 session-level behavioral entropy (multi-hour visit schedules or organic browsing habits), and it is not a replacement for polite rate limits. For explicit per-site write budgets and cooldowns, that job belongs to declarative [Site Presets](/guide/site-presets).

## Continue the Series

- **Part 1:** [Why I Built manual-browser: When AI Agents Hit Bot Detection](/blog/why-manual-browser)
- **Part 2:** [The Clean CDP Boundary: Zero Runtime.enable and Zero Injection](/blog/clean-cdp-boundary)
- **Part 3 (You are here):** *Modeling a Human Hand and Mind: L1 Kinematics & L2 Attention*
- **Part 4:** [Real Chrome 144+, Owned-Tab Isolation, and Cross-Origin OOPIFs](/blog/chrome-profiles-and-oopif)

For the full parameter reference, check [Human Pacing Engine](/guide/human-pacing) and [CLI & Error Codes](/reference/cli).
