---
title: "The Clean CDP Boundary: Zero Runtime.enable and Zero Injection"
description: "How a single outbound CDP domain gate keeps Runtime.* and injected scripts off the wire—and how accessibility snapshots, DPR derivation, and offscreen bitmap rendering replace them cleanly."
date: "2026-12-30"
blogPost: true
seriesOrder: 2
readingTime: "8 min read"
tags:
  - Clean CDP
  - Accessibility Tree
  - Offscreen Rendering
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

# The Clean CDP Boundary: Zero Runtime.enable and Zero Injection

> This is Part 2 of a four-part series on `manual-browser`. In [Part 1](/blog/why-manual-browser), we looked at why letting an AI agent drive your own Chrome often looks robotic. Here I want to zoom into the first structural constraint: **refusing to run JavaScript or inject a single byte into the target page.**

## The Temptation of `Runtime.evaluate`

If you sit down to build a browser automation tool, `Runtime.evaluate` feels like a superpower.

Need the current URL or document title? Evaluate `location.href` and `document.title`. Need to know an input's `type` before typing into it? Query the DOM with JS. Need bounding boxes for every button, or colored numbered badges so a vision model can click `@e12`? Inject a stylesheet and a handful of absolutely positioned `<div>` elements via `Page.addScriptToEvaluateOnNewDocument` or `Runtime.evaluate`.

For end-to-end tests on your own staging server, that convenience is hard to beat. On real websites protecting user accounts, it creates two problems immediately:

1. **Debugger domain footprint:** Turning on `Runtime.enable` activates Chrome's JS execution context instrumentation—one of the oldest signals anti-bot scripts probe for through console/serialization side channels.
2. **Page mutation:** Injecting helper globals, CSS rules, or Set-of-Mark overlays mutates the live DOM of a page you do not own. Even a "harmless" wrapper element changes layout, hit-testing, and mutation observer logs.

Early on, I noticed a softer trap too: **enforcing "no `Runtime.enable`" by discipline alone does not hold.** Sooner or later, a quick bug fix or new feature reaches for a tiny one-line JS snippet "just this once." The only reliable rule is one the transport layer refuses to break.

## One Outbound Gate Before Bytes Hit the Wire

In `manual-browser`, every CDP command—whether triggered by navigation, snapshotting, input routing, or site-preset handoff checks—flows through a single method: `CdpClient::send_with_timeout()` in `src/cdp/transport.rs`.

Before allocating a JSON-RPC request ID, checking the pending map, or queuing a single byte onto the WebSocket, it calls `validate_cdp_method(method)` (`src/cdp/types.rs`):

```rust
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

pub const FORBIDDEN_CDP_METHODS: &[&str] = &[
    "Page.addScriptToEvaluateOnNewDocument",
];
```

The rules are intentionally blunt:

- Only those **8 CDP domains** are allowed. `Runtime.*`, `Debugger.*`, `Console.*`, and anything unknown fail immediately with `cdp_error` before touching the wire.
- Even inside the allowed `Page` domain, `Page.addScriptToEvaluateOnNewDocument` is explicitly blocked because its whole purpose is injecting scripts before page load.
- Strings without a dot, or with empty domain/command segments, are rejected too.

The same hygiene carries into target initialization (`attach_and_init_page` in `src/cdp/session.rs`). When `manual-browser` attaches to a tab, it enables only `Page`, `DOM`, and `Accessibility`, turns on `Target.setDiscoverTargets` and recursive `Target.setAutoAttach { autoAttach: true, waitForDebuggerOnStart: false, flatten: true }`, and sends a best-effort `Emulation.setAutomationOverride { enabled: false }` (safely ignoring `-32601 Method not found` on older builds).

Notice what it deliberately *skips*: **`Emulation.setFocusEmulationEnabled(true)`**. Instead of lying to the page about window focus, attaching to your live Chrome opens a dedicated visible window (`newWindow: true`) so `document.visibilityState` stays genuinely `"visible"`.

## Replacing Everyday `Runtime.evaluate` Hacks with Pure CDP

Banning `Runtime.*` forced us to find clean protocol-native answers for every job people normally solve with JavaScript:

| Everyday Task | Conventional JS Shortcut | Pure CDP in `manual-browser` |
| --- | --- | --- |
| Read URL, title & history | `location.href`, `document.title`, `history.back()` | `Page.getNavigationHistory`, `Page.navigateToHistoryEntry`, `Page.getFrameTree` |
| Discover interactive controls | `document.querySelectorAll(...)` | `Accessibility.getFullAXTree` across main frame, same-origin subframes & OOPIFs |
| Detect `input[type]` (typo guard) | `el.type` | `DOM.describeNode` with `DOM.getAttributes` fallback |
| Find the currently focused control | `document.activeElement` | `collect_focused_ax_node` scanning AX nodes where `focused` is `true` |
| Measure boxes & check occlusion | `getBoundingClientRect()`, `elementFromPoint()` | Batched `DOM.getBoxModel` (`16` concurrent) & `DOM.getNodeForLocation` |
| Scan text for handoff gates | `document.body.innerText` | `collect_page_signals` reading AX roles (`StaticText`, `alert`, `dialog`, `heading`, `checkbox`) |

Most of these swaps turned out cleaner than the JS version—because Chromium's accessibility tree already flattens labels, roles, values, and states the browser computes for screen readers.

### A Real Bug Story: The Retina DPR Trap

One replacement did bite us hard in testing: **`window.devicePixelRatio`**.

When drawing bounding boxes onto a captured PNG screenshot, you have to convert CSS viewport coordinates from `DOM.getBoxModel` into physical PNG pixels. Normally you would read `window.devicePixelRatio` and multiply. Without `Runtime.evaluate`, we read `devicePixelRatio` from `Page.getLayoutMetrics`.

On real Chrome, however, `Page.getLayoutMetrics` routinely **omits** `devicePixelRatio`, so our parser silently fell back to `1.0`. On a 2× Retina MacBook, every single annotation box and `@eN` badge ended up drawn in the top-left quarter of the image at half scale.

The fix in `src/daemon/runtime.rs` needs zero JavaScript: the PNG header itself already tells us the exact physical pixel width (`png_width`), and `Page.getLayoutMetrics` gives us `cssVisualViewport.clientWidth` (or `max(cssContentSize.width, cssVisualViewport.clientWidth)` for `--full` captures). Dividing them recovers the true render scale:

```rust
let effective_dpr = if expected_css_width > 0.0 {
    png_width as f64 / expected_css_width
} else {
    layout_dpr
};
```

Even wide-page full screenshots where Chrome scales down the captured bitmap stay pixel-aligned with zero script execution.

## Compact Cross-Frame `@eN` Snapshots & `--delta` Diffs

With `Runtime.*` off the table, the primary way an AI agent sees a page is `snapshot -i --delta`, built in `src/snapshot/tree.rs`.

<ArchifyDiagram
  name="ai-agent-loop"
  alt="AI Agent Browser Loop"
  caption="Observe–act–delta cycle pairing clean-CDP accessibility snapshots, site-preset handoff and rate-limit checks, optional offscreen PNG annotations, and structured recovery."
/>

Three design choices make those snapshots practical inside tight LLM context windows:

### 1. Aggressive Noise Filtering with `-i`

Raw accessibility trees are noisy—full of wrapper `generic`, `none`, `paragraph`, `rootwebarea`, `webarea`, and duplicate `inlinetextbox` nodes. Passing `-i` (`--interactive`) strips the tree down to **13 interactive roles** (`button`, `link`, `textbox`, `searchbox`, `combobox`, `checkbox`, `radio`, `switch`, `tab`, `menuitem`, `option`, `slider`, `spinbutton`) plus **11 structural landmarks** (`heading`, `navigation`, `main`, `form`, `dialog`, `alertdialog`, `region`, `banner`, `contentinfo`, `complementary`, `iframe`) that carry a non-empty name.

Meanwhile, `StaticText` nodes are still accumulated separately behind the scenes so our L2 pacing engine can count readable words for reading dwell without bloating the agent's output.

### 2. Stable, Non-Recycled `@eN` Identities

Nothing confuses an agent faster than renumbering every button after a dropdown opens. Inside `SnapshotStore`, each interactive element is keyed by a cross-frame identity tuple:

```rust
pub struct RefKey {
    pub session_id: String,
    pub frame_id: String,
    pub backend_dom_node_id: i64,
}
```

Within a single `main_nav_generation`:

- Surviving elements **keep** their existing `@eN` across snapshots.
- Newly appearing elements receive the next monotonic ID (`@e1`, `@e2`, ...).
- Disappeared elements retire their ID and are **never recycled** until a main-frame navigation resets the generation back to `@e1`.

Box models for all discovered refs are fetched in parallel with `buffer_unordered(16)` so snapshots stay snappy even on dense apps.

### 3. Line-Level `--delta` Diffs

After acting on `@eN`, an agent rarely wants the entire page tree repeated back. `--delta` feeds the previous and current snapshots into `diff_lines()`:

- Identical output collapses to `(no changes)`.
- Shared prefixes and suffixes are trimmed first so the diff matrix stays small.
- Exact LCS dynamic programming runs whenever the trimmed matrix fits within `250,000` cells (`m * n <= 250_000`), falling back cleanly to emitting `-` and `+` blocks on massive page rewrites so latency never spikes.

A typical post-click check looks like this:

```text
- - button "Save draft" [@e4]
+ - button "Saved" [@e4]
+ - dialog "Draft saved"
+   - link "View preview" [@e19]
```

## Zero-DOM Offscreen `@eN` Annotation

Sometimes text alone is not enough—a canvas toolbar, an ambiguous icon button, or an `occluded` error calls for a picture. Traditional agent stacks draw Set-of-Mark overlays directly onto the live page DOM. `manual-browser screenshot --annotate` does the entire pass **offscreen in a Rust memory buffer** (`src/snapshot/annotate.rs`).

Here is what happens when you run it:

1. Capture the raw screenshot via `Page.captureScreenshot` (PNG).
2. Re-query live element bounding boxes, scroll offsets, and `effective_dpr` so labels match the exact captured frame (automatically capturing an interactive snapshot first if none exists yet).
3. Decode the PNG bytes to RGBA in memory with the `png` crate (`EXPAND | STRIP_16`).
4. For each visible `@eN` ref, draw a DPR-scaled outline (`1..=3 px` thick) cycling through a 6-color high-contrast palette (crimson, cobalt, emerald, amber, violet, teal), and paint a solid badge immediately above the top-left corner (or tucked inside when close to the top edge).
5. Render the `@eN` text using a **zero-dependency embedded 5×7 pixel bitmap font** in `src/snapshot/font.rs`—covering `0–9`, `A–Z`, `@`, `-`, `_`, `.`, `:`, `/`, and space (with a hollow rectangle fallback for unsupported glyphs). No system font lookup, no Cairo/Skia dependency, identical output on macOS, Linux, and Windows.
6. Re-encode as an 8-bit RGBA PNG, write to `$MANUAL_BROWSER_HOME/screenshots/<session>-<timestamp>-<suffix>.png` when `[path]` is omitted, and return compact JSON metadata (`path`, `width`, `height`, `annotated`) instead of flooding agent context with megabytes of base64.

The target webpage never sees a single injected node, class, style rule, or script.

## Honest Tradeoffs

Keeping `Runtime.*` strictly off the wire is a deliberate engineering trade, not a free lunch:

- **No arbitrary JS evaluation:** You cannot run custom scripts to scrape shadow JSON blobs or call internal web-app functions. For authorized workflows, reading the rendered UI via AX snapshots and `get` commands is the point.
- **Unlabeled custom UIs need vision:** Heavy `<canvas>` apps or icon buttons lacking `aria-label` will not produce helpful names in `Accessibility.getFullAXTree`, which is exactly why `screenshot --annotate` exists as the clean visual escape hatch.
- **One consistent guardrail:** Even our declarative Site Preset layer (`collect_page_signals` and `collect_focused_ax_node`) inspects URLs, AX texts, and focus exclusively through this same clean-CDP gate. No side doors.

## Continue the Series

- **Part 1:** [Why I Built manual-browser: When AI Agents Hit Bot Detection](/blog/why-manual-browser)
- **Part 2 (You are here):** *The Clean CDP Boundary: Zero Runtime.enable and Zero Injection*
- **Part 3:** [Modeling a Human Hand and Mind: L1 Kinematics & L2 Attention](/blog/human-pacing-engine)
- **Part 4:** [Real Chrome 144+, Owned-Tab Isolation, and Cross-Origin OOPIFs](/blog/chrome-profiles-and-oopif)

For the module-level diagram and IPC details, see [Architecture & Clean CDP](/reference/architecture) and [AI Agent Workflows](/guide/ai-agents).
