---
description: Agent-ready browser loop with embedded skills, compact cross-frame @eN snapshots, --delta diffs, offscreen PNG annotations, and --json errors.
---

# AI Agent Workflows

`manual-browser` is built for tool-calling AI agents: compact accessibility snapshots, stable cross-frame `@eN` refs, structured `--json` responses, and an embedded skill document matched to the installed binary version.

---

## Embedded Agent Skills

Load the embedded workflow guide directly from the CLI:

```bash
manual-browser skills list
manual-browser skills get core
```

Using `skills get core` keeps your agent's prompt synchronized with the exact CLI commands, error codes, and flags of the installed binary.

---

## Recommended Agent Loop

<ArchifyDiagram
  name="ai-agent-loop"
  alt="AI Agent Browser Loop"
  caption="Core agent observe–act–delta cycle with optional zero-DOM annotated screenshots and structured recovery paths for tab_gone, stale_ref, and occluded errors."
  eager
/>

1. **Navigate:** `manual-browser --json open <url>`
2. **Observe:** `manual-browser --json snapshot -i`
3. **Act:** `manual-browser --json click @e1` or `manual-browser --json fill @e2 "query"`
4. **Re-observe with delta:** `manual-browser --json snapshot -i --delta`

### Why `snapshot -i --delta`?

- `-i` (`--interactive`) filters the accessibility tree down to interactive roles (`button`, `link`, `textbox`, `searchbox`, `combobox`, `checkbox`, `radio`, `switch`, `tab`, `menuitem`, `option`, `slider`, `spinbutton`) plus structural landmarks (`heading`, `navigation`, `main`, `form`, `dialog`, `alertdialog`, `region`, `banner`, `contentinfo`, `complementary`, `iframe`).
- `@eN` refs are assigned **stably** by `(session_id, frame_id, backend_dom_node_id)` within the current top-level navigation generation—surviving nodes keep their `@eN`, newly appearing nodes get the next unused `@eN`, and removed nodes are never recycled until a main-frame navigation resets the generation.
- `--delta` returns only line diffs against the previous snapshot, keeping LLM context compact.

---

## Cross-Origin Iframes (OOPIFs)

`manual-browser` automatically tracks cross-origin `<iframe>` targets (`Target.setAutoAttach { flatten: true }`), resolves ancestor iframe offsets and clipping rectangles via `DOM.getFrameOwner` + `DOM.getBoxModel`, and splices iframe subtrees directly under `[iframe url="..."]` in the unified snapshot.

Agents interact with elements inside cross-origin iframes using the exact same `@eN` commands (`click @e12`, `fill @e13 "..."`)—no manual frame switching required. See [Architecture & Clean CDP](/reference/architecture#cross-origin-oopifs-two-stage-pre-action-guard-src-snapshot) for how coordinate translation and two-stage hit-testing work under the hood.

---

## Zero-DOM Annotated Screenshots

When visual context helps (e.g., resolving layout ambiguity or inspecting an occlusion):

```bash
manual-browser --json screenshot --annotate
```

- Captures a raw PNG via `Page.captureScreenshot`.
- Refreshes live element bounding boxes, document scroll offsets, and wide-page DPR before drawing `@eN` boxes and pixel-font badges directly onto the offscreen RGBA buffer—**zero CSS or DOM nodes are injected into the page**.
- When `[path]` is omitted, saves the PNG under `$MANUAL_BROWSER_HOME/screenshots/<session>-<timestamp>.png` and returns `{ "path", "width", "height", "annotated" }` instead of flooding agent context with raw base64.

---

## Pre-Action Guard & Error Recovery

Before every `@ref` interaction (`click`, `dblclick`, `hover`, `fill`, `type`), `manual-browser` re-queries `DOM.getBoxModel` and runs a two-stage `DOM.getNodeForLocation` hit-test:

- **`stale_ref` / `unknown_ref`:** The element detached, moved outside its iframe clip, or has zero area. Re-run `snapshot -i` to refresh refs.
- **`occluded`:** Another element (such as a modal or cookie banner) covers all sampled points on the target. Run `snapshot -i` or `screenshot --annotate`, dismiss the covering element, and retry.
- **`tab_gone`:** The pinned tab was closed externally. Recover with `tab new`, `tab use <ownedId>`, or `close`.
- **`session_config_mismatch`:** The running session uses another connection mode or `--seed`. Use a different `--session` or run `close` first.

For the full list of error codes and exit codes, see [CLI & Error Codes](/reference/cli#error-codes-exit-codes). For how pacing affects action duration, see [Human Pacing Engine](/guide/human-pacing).

### `--json` Envelope Format

Success:

```json
{
  "ok": true,
  "data": { "ref_id": "@e1", "x": 412.4, "y": 218.7 },
  "meta": {
    "session": "default",
    "target_id": "A1B2C3...",
    "pace": "natural",
    "attention_state": "focused",
    "elapsed_ms": 842
  }
}
```

Error:

```json
{
  "ok": false,
  "error": {
    "code": "occluded",
    "message": "target element is covered by another element",
    "hint": "Inspect `snapshot -i` or `screenshot --annotate`, dismiss the overlay, and retry."
  },
  "meta": {
    "session": "default",
    "target_id": "A1B2C3...",
    "pace": "natural",
    "attention_state": "focused",
    "elapsed_ms": 48
  }
}
```
