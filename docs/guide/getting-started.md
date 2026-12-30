---
description: Install manual-browser (mb), connect to local Chrome 144+ or launch an isolated profile, and run your first AI agent loop.
---

# Getting Started

`manual-browser` and its short alias `mb` are identical binaries that drive your real local Google Chrome over a clean, human-paced Rust daemon.

## Installation

### Option 1: npm (Node.js >= 18)

```bash
npm install -g manual-browser
```

Or run directly without a global install:

```bash
npx manual-browser --help
```

The `manual-browser` package installs the prebuilt native binary for your platform (`@manual-browser/darwin-arm64`, `@manual-browser/darwin-x64`, `@manual-browser/linux-x64-gnu`, `@manual-browser/linux-arm64-gnu`, or `@manual-browser/win32-x64-msvc`) via `optionalDependencies`.

### Option 2: Cargo (Rust >= 1.85)

```bash
cargo install manual-browser
```

Verify installation:

```bash
manual-browser --version
mb --version
```

---

## Choose a Connection Mode

| Mode | Command Prefix | Best For |
| --- | --- | --- |
| **Default (Live Chrome)** | *(none)* | Reusing your existing logins on Chrome 144+ in a dedicated owned window |
| **Ephemeral Isolated** | `--isolated` | Quick clean runs with no remote debugging toggle; deleted on `close` |
| **Persistent Profile** | `--profile <name\|path>` | Dedicated automation profiles persisted across sessions |
| **Explicit CDP** | `--cdp <port\|url>` | Attaching to a pre-started debugging port, HTTP, or WebSocket endpoint |

See [Chrome Profiles & Tabs](/guide/chrome-profiles) for full ownership, isolation, and session-stickiness rules.

---

## Connect to Local Chrome (Chrome 144+)

Modern Chrome (136+) ignores `--remote-debugging-port` on the default User Data directory. Instead, Chrome 144+ provides a built-in toggle that writes `DevToolsActivePort` and opens a local WebSocket debugger endpoint.

1. Open Google Chrome and navigate to:
   ```text
   chrome://inspect/#remote-debugging
   ```
2. Enable remote debugging on that page.
3. Run diagnostics:
   ```bash
   manual-browser doctor
   ```

When `manual-browser` connects for the first time, Chrome displays a remote debugging approval dialog. If the WebSocket handshake takes more than 2 seconds while waiting for confirmation, `manual-browser` prints:

```text
Waiting for Chrome remote debugging approval dialog...
```

Once approved, `manual-browser` opens a single shared dedicated automation window (reused across `tab new`, multiple sessions, and `close --keep-tab` restarts) and pins its `targetId`, leaving your personal tabs untouched.

---

## Quickstart with `--isolated`

If you prefer a clean, ephemeral Chrome profile without enabling `chrome://inspect/#remote-debugging`:

```bash
mb --isolated open https://example.com
mb snapshot -i
mb close
```

- `--isolated` launches a fresh Chrome instance using a temporary `--user-data-dir` under `$MANUAL_BROWSER_HOME/tmp/<session>-<uuid>`.
- When you run `mb close` (or when the daemon shuts down after its idle timeout), the Chrome instance is closed and the temporary directory is deleted automatically.

---

## Your First AI Agent Loop

```bash
# Navigate and pause naturally for page reading dwell
manual-browser open https://news.ycombinator.com

# Capture interactive elements with stable @eN refs
manual-browser snapshot -i

# Capture an annotated screenshot without injecting any DOM/CSS
manual-browser screenshot --annotate

# Click or fill elements via @eN refs
manual-browser click @e3

# Inspect only what changed since the previous snapshot
manual-browser snapshot -i --delta

# Close the session
manual-browser close
```

For machine-readable output on any command, add `--json`:

```bash
manual-browser --json snapshot -i
```

---

## First-Run Troubleshooting

- **`chrome_remote_debugging_disabled`:** Enable remote debugging at `chrome://inspect/#remote-debugging`, confirm Chrome is running, and re-run `manual-browser doctor`. Or switch to `--isolated` / `--profile <name>`.
- **Approval dialog stalls connection:** Look for Chrome's remote debugging confirmation prompt. If you miss it or need longer, pass `--connect-timeout <ms>`.
- **Minimized or occluded Chrome window (macOS):** Hidden Chrome windows suspend rendering frames and can stall screenshots or synthetic pointer/wheel input. `manual-browser` attempts operations silently first and tries `Page.bringToFront` **at most once** when a command genuinely stalls; if it still times out, bring the Chrome window onto the active Space and retry.

---

## Next Steps

- [Chrome Profiles & Tabs](/guide/chrome-profiles) — connection modes, owned-tab privacy, and session isolation.
- [AI Agent Workflows](/guide/ai-agents) — `snapshot -i --delta`, OOPIFs, offscreen annotations, and `--json` error recovery.
- [CLI & Error Codes](/reference/cli) — complete flag reference, environment variables, and exit codes.
