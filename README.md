# manual-browser

> **Browser automation that acts manual. Human-paced CLI for AI agents on your local Chrome.**

[English Docs](./docs/index.md) · [简体中文文档](./docs/zh/index.md) · [CLI Reference](./docs/reference/cli.md)

`manual-browser` (short alias `mb`) is a Rust CLI and persistent session daemon that drives your real local Google Chrome over a clean Chrome DevTools Protocol (CDP) client—combining natural L1 motor kinematics, L2 cognitive reading dwell, and compact `@eN` accessibility snapshots without `Runtime.enable` or page script injection.

---

## Why `manual-browser`?

- **Real Local Chrome, Zero Friction:** Attaches to your running Chrome default profile via Chrome 144+ `chrome://inspect/#remote-debugging` (`DevToolsActivePort`) and opens a dedicated window (`newWindow: true`), keeping your personal tabs untouched—or launches isolated profiles via `--profile` and `--isolated`.
- **Human-Paced by Default:** All write interactions (`open`, `click`, `dblclick`, `hover`, `fill`, `type`, `press`, `scroll`) flow through a stateful engine implementing Minimum-Jerk cursor trajectories, Fitts's Law timing, LogNormal keystroke cadence with QWERTY typo correction, pulsed wheel scrolling, and a 3-state attention HMM. Read commands (`snapshot`, `get`, `screenshot`, `status`, `tab list`) execute with zero artificial delay.
- **Clean CDP Invariant:** Uses only `Target`, `Page`, `Accessibility`, `DOM`, `Input`, `Network`, `Emulation`, and `Browser` CDP domains. Never calls `Runtime.*` or `Page.addScriptToEvaluateOnNewDocument`.
- **Built for AI Agents:** Stable cross-frame `@eN` refs (including cross-origin OOPIFs), `--delta` snapshot diffs, pure-CDP pre-action drift and occlusion checks, offscreen PNG `@eN` annotation (`screenshot --annotate`), `--json` output envelopes, and embedded version-matched `skills`.

---

## Installation

### npm (Node.js >= 18)

```bash
npm install -g manual-browser
```

The `manual-browser` npm package installs the matching prebuilt native binary (`@manual-browser/darwin-arm64`, `@manual-browser/darwin-x64`, `@manual-browser/linux-x64-gnu`, `@manual-browser/linux-arm64-gnu`, or `@manual-browser/win32-x64-msvc`) via `optionalDependencies`, exposing both `manual-browser` and `mb`.

### Cargo (Rust >= 1.85)

```bash
cargo install manual-browser
```

---

## Quick Start

### Option A: Attach to Your Running Chrome (Default)

1. Open `chrome://inspect/#remote-debugging` in Google Chrome and enable remote debugging.
2. Run diagnostics to verify `DevToolsActivePort` and Chrome discovery:

```bash
manual-browser doctor
```

3. Start an agent loop (accept the Chrome permission dialog on first attach if prompted):

```bash
manual-browser open https://example.com
manual-browser snapshot -i
manual-browser click @e1
manual-browser snapshot -i --delta
manual-browser close
```

### Option B: Launch an Isolated Chrome Instance

No `chrome://inspect/#remote-debugging` setup required:

```bash
# Ephemeral profile deleted on close
mb --isolated open https://example.com

# Named persistent profile under ~/.manual-browser/profiles/work
mb --profile work open https://example.com
```

---

## Pace Presets

`--pace` is sticky per `--session` (`natural` by default for new sessions):

| Preset | Profile |
| --- | --- |
| `brisk` | Faster kinematics (`0.65x` Fitts scale, `55 ms` median typing, `0.2–1.0 s` dwell, `Idle` pause disabled) |
| `natural` | Default balanced human pacing (`1.00x` Fitts scale, `95 ms` median typing, `0.6–3.5 s` dwell) |
| `careful` | Deliberate confirmation pauses (`1.35x` Fitts scale, `135 ms` median typing, `1.2–6.0 s` dwell) |

Read operations (`snapshot`, `get`, `screenshot --annotate`, `status`, `tab list`, `doctor`, `skills`) always run with zero artificial delay.

---

## Core Commands

| Category | Commands |
| --- | --- |
| **Navigation** | `open <url>` (`goto`), `back`, `forward`, `reload [--ignore-cache]` |
| **Observation** | `snapshot [-i] [--delta] [--max-depth <n>]`, `get <url\|title\|text\|value\|attr\|box> [@ref] [attr]`, `screenshot [path] [--full-page] [--annotate]` |
| **Interaction** | `click <@ref>`, `dblclick <@ref>`, `hover <@ref>`, `fill <@ref> <text>`, `type <@ref> <text>`, `press <key>`, `scroll <up\|down\|left\|right> [px]`, `wait <ms> \| wait --text <substr>` |
| **Tabs & Session** | `tab list`, `tab new [url]`, `tab use <targetId\|index>`, `tab close [targetId]`, `status`, `close [--all] [--keep-tab]` |
| **Diagnostics & Skills** | `doctor`, `skills list`, `skills get core` |

---

## Documentation

- [Documentation Home (English)](./docs/index.md)
- [Getting Started](./docs/guide/getting-started.md)
- [Chrome Profiles & Tabs](./docs/guide/chrome-profiles.md)
- [Human Pacing Engine](./docs/guide/human-pacing.md)
- [AI Agent Workflows](./docs/guide/ai-agents.md)
- [CLI Reference & Error Codes](./docs/reference/cli.md)
- [Architecture & Clean CDP](./docs/reference/architecture.md)
- [简体中文文档](./docs/zh/index.md)

### Local Docs Preview

```bash
pnpm install
pnpm docs:dev
pnpm docs:build
```

---

## License

[MIT](./LICENSE)
