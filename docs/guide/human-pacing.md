---
description: L1 motor kinematics (Minimum-Jerk trajectories, Fitts's Law, LogNormal typing, pulsed scroll) and L2 cognitive pacing (reading dwell, 3-state attention HMM).
---

# Human Pacing Engine

`manual-browser` pairs a stateful Rust daemon with an L1/L2 behavioral engine (`src/human/`) that has zero dependency on networking or CDP. All write/interaction commands flow through `InputDriver`, while read commands (`snapshot`, `get`, `screenshot`, `status`, `tab list`, `doctor`, `skills`) execute with zero artificial delay.

---

## Pace Presets (`--pace`)

`--pace` is sticky per `--session` and defaults to `natural` when a new session starts:

| Parameter | `brisk` | `natural` (default) | `careful` |
| --- | --- | --- | --- |
| Mouse Fitts scale | `0.65x` | `1.00x` | `1.35x` |
| Overshoot probability (`D > 180px`) | `4%` | `10%` | `14%` |
| Click hold (`mousedown -> mouseup`) | `45–95 ms` | `60–140 ms` | `85–170 ms` |
| Typing median inter-key interval | `55 ms` | `95 ms` | `135 ms` |
| Adjacent-key typo rate | `0.5%` | `2.0%` | `2.5%` |
| Pre-click confirmation hesitation | `60–150 ms` | `150–400 ms` | `250–600 ms` |
| Page reading dwell clamp | `0.2–1.0 s` | `0.6–3.5 s` | `1.2–6.0 s` |
| `Idle` state pause clamp | disabled (`0 s`) | `2.0–5.0 s` | `4.0–9.0 s` |

There is no CLI flag to turn off human pacing on write commands. For reproducible tests, pass `--seed <u64>` when creating a session.

<ArchifyDiagram
  name="human-pacing-pipeline"
  alt="L1 & L2 Human Pacing Pipeline"
  caption="Zero-delay read commands bypass the pacing engine, navigation triggers bounded reading dwell, and write commands flow through visual scan, Minimum-Jerk trajectories, sensitive-input typo suppression, InputDriver, and HMM attention updates."
  eager
/>

---

## L1: Motor Kinematics

### Continuous Virtual Cursor & Minimum-Jerk Trajectory

The daemon tracks a persistent virtual cursor `(x, y)` per session (initialized inside `[20%, 80%]` of the viewport on first action) so subsequent commands never teleport from `(0, 0)`.

Mouse movements follow a fifth-order Minimum-Jerk trajectory:

<div class="formula-block">
  s(τ) = 10τ<sup>3</sup> − 15τ<sup>4</sup> + 6τ<sup>5</sup>, &nbsp; τ ∈ [0, 1]
</div>

- Modulated by a gentle perpendicular quadratic arc (`3–10%` of distance) and decaying micro-tremor noise (`±0.4–1.2 px`, zeroed at the target).
- Movement duration follows **Fitts's Law** scaled by pace and attention multipliers:

<div class="formula-block">
  T = (80 + 115 · log<sub>2</sub>(1 + D / max(W, 12))) · k<sub>pace</sub> · k<sub>attention</sub> &nbsp;ms
</div>

- Sampled at ~60–100 Hz (`10–16 ms` per step).
- **Overshoot & Correction:** On moves longer than `180 px`, the cursor occasionally overshoots by `4–11%`, pauses `40–100 ms`, and executes a short Minimum-Jerk correction back onto the target.

### Target Sampling & Click Mechanics

- Click targets are sampled from a 2D truncated Gaussian (σ<sub>x</sub> = W / 6, σ<sub>y</sub> = H / 6) clamped to `[15%, 85%]` of the element's visible clipped bounding box.
- `mousedown` and `mouseup` are dispatched as separate events separated by a pace-dependent hold dwell (`45–170 ms`).

### LogNormal Typing, QWERTY Typos & IME Chunks

- **Inter-key cadence:** Sampled from `LogNormal(ln(median), 0.35)` and weighted by character context:
  - Common English bigrams (`th`, `he`, `in`, `er`, `an`, `re`, `on`, `at`, `en`, `nd`): `0.78x`
  - Spaces: `1.20x`
  - Digits, uppercase letters, and punctuation: `1.35x–1.60x`
- **Key press hold:** `35–95 ms` between `keyDown` and `keyUp`.
- **QWERTY Typo Simulation:** On ASCII letters, occasional adjacent-key typos emit a neighboring key -> pause `160–320 ms` -> `Backspace` -> pause `70–150 ms` -> intended character. Typo simulation is automatically suppressed on `password`, `number`, `email`, `url`, `tel`, and `date` inputs.
- **Non-ASCII / CJK Input:** Non-ASCII grapheme runs are segmented into 1–4 character bursts sent via `Input.insertText` with realistic composition pauses (`180–450 ms`).
- **`fill` vs `type`:** `fill` clicks to focus, selects all (`Meta+a` on macOS, `Control+a` elsewhere), presses `Backspace`, and human-types the replacement text. `type` clicks to focus, moves the caret to the end before appending, and types without clearing existing content. On macOS, `Meta` editing shortcuts map to explicit CDP editing commands (`selectAll`, `copy`, `paste`, `cut`, `undo`, `redo`, `moveToEndOfDocument`, `moveToBeginningOfDocument`).

### Pulsed Wheel Scrolling

`scroll <direction> [px]` (default `500 px`, validated range `0–100,000 px`) splits the total distance into bursts of `2–4` wheel events (`80–180 px` each, `45–120 ms` intra-burst gap, `250–650 ms` inter-burst pause), with a `10%` chance of a small reverse correction (`30–90 px`) on scrolls longer than `600 px`.

---

## L2: Cognitive Pacing & Attention HMM

<ArchifyDiagram
  name="attention-hmm-lifecycle"
  alt="Attention HMM Lifecycle"
  caption="3-state attention Markov chain transitioning after each action: brisk disables Idle and folds its probabilities into Browsing, while natural/careful enforce a single-shot bounded pause before returning to Browsing or Focused."
/>

- **Content-Aware Reading Dwell:** After `open` (and scaled down on `back`, `forward`, and `reload`), `manual-browser` counts readable words directly from the accessibility tree (Latin words plus CJK characters at `chars / 1.8`), divides by `260–420 WPM`, scales by pace and attention, and clamps to the preset bounds (`0.2–1.0 s`, `0.6–3.5 s`, or `1.2–6.0 s`).
- **Pre-Click Visual Scan & Hesitation:** In `natural` (`30%` probability) and `careful` (`40%` probability), moves longer than `200 px` may briefly glance near a nearby heading before settling on the target and pausing before `mousedown`.
- **3-State Attention HMM:**
  - `Focused` (`0.85x` delay multiplier): `75%` stay `Focused`, `22%` -> `Browsing`, `3%` -> `Idle` (`Browsing` in `brisk`).
  - `Browsing` (`1.15x` delay multiplier): `30%` -> `Focused`, `60%` stay `Browsing`, `10%` -> `Idle` (`Browsing` in `brisk`).
  - `Idle`: injects one bounded pause (`2.0–5.0 s` in `natural`, `4.0–9.0 s` in `careful`), then immediately transitions (`55%` -> `Browsing`, `45%` -> `Focused`) so consecutive commands never stall repeatedly.

---

## Related

- [Architecture & Clean CDP](/reference/architecture) — how `HumanEngine` decouples from `CdpInputDriver` and handles occluded/minimized recovery.
- [CLI & Error Codes](/reference/cli) — `--pace`, `--seed`, `scroll`, `fill`, and `type` reference.
