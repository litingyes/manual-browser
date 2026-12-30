---
description: Four mutually exclusive Chrome connection modes, owned-tabs-only privacy, strict targetId pinning, and session isolation.
---

# Chrome Profiles & Tabs

`manual-browser` supports four mutually exclusive connection modes and strictly isolates session-owned tabs from your personal browsing tabs.

## Connection Modes

Passing more than one of `--profile`, `--isolated`, or `--cdp` fails immediately with exit code `2` (`invalid_args`).

| Mode | Flag | Chrome Ownership | Tab Behavior |
| --- | --- | --- | --- |
| **Default (Live Chrome)** | *(none)* | Externally owned | Attaches via `DevToolsActivePort`; shares one dedicated window across sessions/tabs (`background: true` for extra tabs) |
| **Persistent Profile** | `--profile <name\|path>` | Daemon owned | Launches Chrome with `--user-data-dir`; closed on `close` or idle shutdown |
| **Ephemeral Isolated** | `--isolated` | Daemon owned | Launches Chrome with a temporary `--user-data-dir`; deleted on `close` |
| **Explicit CDP** | `--cdp <port\|url>` | Externally owned | Connects to `ws://`/`wss://` directly or resolves `/json/version` from HTTP/port |

<ArchifyDiagram
  name="connection-session-lifecycle"
  alt="Connection Modes & Daemon Session Lifecycle"
  caption="Full lifecycle from CLI flag validation and daemon cold-spawn locking through Chrome attach/launch, target pinning, config drift rejection, tab guards, and safe detach or cleanup."
  eager
/>

### 1. Default Live Profile Reuse

When no connection flags are supplied, `manual-browser` locates `DevToolsActivePort` in your OS default Google Chrome User Data directory:

- **macOS:** `~/Library/Application Support/Google/Chrome/DevToolsActivePort`
- **Linux:** `$XDG_CONFIG_HOME/google-chrome/DevToolsActivePort` (fallback `~/.config/google-chrome/DevToolsActivePort`)
- **Windows:** `%LOCALAPPDATA%\Google\Chrome\User Data\DevToolsActivePort`

Because Chrome 144+ `chrome://inspect/#remote-debugging` exposes a WebSocket-only endpoint (HTTP `/json/version` and `/json` return `404`), `manual-browser` parses line 1 (`port`) and line 2 (`ws_path`) directly from `DevToolsActivePort` and connects to `ws://127.0.0.1:<port><ws_path>`.

If `DevToolsActivePort` is missing or unreachable, `manual-browser` never silently falls back to a blank profile—it returns `chrome_remote_debugging_disabled` with setup instructions.

### 2. Persistent Isolated Profiles (`--profile`)

- If `<name>` contains no path separator (e.g., `--profile work`), it resolves to `~/.manual-browser/profiles/work`.
- If a path is given (e.g., `--profile ./my-profile`), that directory is used directly.
- Chrome is launched with `--remote-debugging-port=0`, `--disable-blink-features=AutomationControlled`, `--no-first-run`, and `--no-default-browser-check` (and explicitly omits `--enable-automation`).
- If the directory is already locked by another session or running Chrome process, `manual-browser` fails cleanly with `profile_in_use`.

### 3. Ephemeral Profiles (`--isolated`)

Uses `~/.manual-browser/tmp/<session>-<uuid>` as `--user-data-dir` and deletes it recursively when the session closes or the daemon exits.

### 4. Explicit CDP Endpoint (`--cdp`)

- Passing `ws://...` or `wss://...` connects directly over WebSocket.
- Passing a port (`9222`) or `http://127.0.0.1:9222` fetches `/json/version` to discover `webSocketDebuggerUrl`.

---

## Owned-Tabs-Only Privacy & Strict `targetId` Pinning

When attached to your live Chrome or an external `--cdp` endpoint:

- **Single Shared Dedicated Window:** On external Chrome (`default` / `--cdp`), `manual-browser` creates at most **one** dedicated automation window (`Target.createTarget { url: "about:blank", newWindow: true }`) and records its hashed browser key (`sha256(ws_url)`) and anchor IDs in `$MANUAL_BROWSER_HOME/state/external-windows.json`. Follow-up `tab new` calls, additional `--session`s, and restarts after `close --keep-tab` reuse that same window via background tabs (`newWindow: false, background: true`) verified with `Browser.getWindowForTarget`—never cluttering your personal Chrome windows or spawning extra windows. If Chrome redirects a new tab into a personal window, `manual-browser` immediately closes the stray tab, focuses the dedicated window anchor once, and retries.
- **Minimal Focus Stealing:** `tab new`, `tab use`, and `screenshot` run silently in the background by default (`tab new --focus` / `tab use --focus` opt in to bringing a tab forward). Only when a silent `screenshot` probe or pointer/wheel event genuinely stalls does `manual-browser` issue `Page.bringToFront` **at most once** to wake the compositor.
- **Owned-Tabs-Only Visibility:** Every created `targetId` is recorded in `owned_targets` inside `daemon.meta.json`. Commands like `tab list`, `tab use`, and `tab close` only inspect and operate on `owned_targets`—your personal Chrome tabs are never listed or modified. Trying to target a non-owned tab returns `tab_not_owned`.
- **Strict Tab Pinning (`tab_gone`):** If the pinned tab is closed externally, `manual-browser` does not silently switch to another tab. Subsequent page commands return `tab_gone` (with `targetId` and `lastUrl`), and you can recover with `tab new`, `tab use <ownedId>`, or `close`.
- **Detaching Safely:** `close` closes only owned tabs (and never terminates your personal Chrome). Pass `close --keep-tab` to detach the daemon while leaving externally owned tabs open.

---

## Session Stickiness & Multi-Session Isolation

- `--session <name>` (default `default`, allowed characters `[a-zA-Z0-9_-]{1,64}`) isolates daemon socket, virtual cursor, attention state, and owned tabs under `$MANUAL_BROWSER_HOME/sessions/<session>/`.
- Connection mode (`default`, `--profile`, `--isolated`, `--cdp`) and `--seed` are bound when a session starts. Follow-up commands that omit connection flags automatically reuse the running session's bound mode; passing a *different* mode or `--seed` exits with code `2` (`session_config_mismatch`).
- `--pace` is sticky per session: omit it on follow-up commands to keep the session's active pace, or pass `--pace <preset>` to update it.
- `status` and `close` never cold-spawn a daemon when no session is currently running.
- In `doctor` JSON output, the raw `ws_path` secret from `DevToolsActivePort` is redacted and reported only as `ws_path_present: true`.

---

## Related

- [AI Agent Workflows](/guide/ai-agents) — use owned tabs with `snapshot -i --delta` and `--json`.
- [Architecture & Clean CDP](/reference/architecture) — daemon lock/ready files, Unix socket path hashing, and version lockstep.
- [CLI & Error Codes](/reference/cli) — flags, environment variables, and recovery actions.
