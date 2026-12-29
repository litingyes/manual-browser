# CLI Reference & Error Codes

Both `manual-browser` and `mb` expose the exact same CLI surface.

## Global Options

| Flag | Env Var | Default | Description |
| --- | --- | --- | --- |
| `--session <name>` | `MANUAL_BROWSER_SESSION` | `default` | Session name isolating daemon state, pinned tab, and cursor (`[a-zA-Z0-9_-]{1,64}`) |
| `--pace <preset>` | `MANUAL_BROWSER_PACE` | `natural` (new session) | Sticky pace preset: `brisk`, `natural`, or `careful` |
| `--profile <name\|path>` | `MANUAL_BROWSER_PROFILE` | — | Launch a persistent isolated Chrome profile |
| `--isolated` | — | `false` | Launch an ephemeral isolated Chrome profile deleted on `close` |
| `--cdp <port\|url>` | — | — | Connect to an explicit CDP port, `http://` URL, or `ws://`/`wss://` URL |
| `--chrome-path <path>` | `MANUAL_BROWSER_CHROME_PATH` | auto-discovered | Explicit path to the Google Chrome executable |
| `--connect-timeout <ms>` | — | `30000` | Timeout while connecting to or launching Chrome |
| `--timeout <ms>` | — | `30000` | Timeout for command execution and `wait --text` |
| `--seed <u64>` | — | OS entropy | Deterministic RNG seed bound at session creation |
| `--json` | — | `false` | Emit machine-readable JSON `{ ok, data, meta }` / `{ ok: false, error }` |

---

## Commands

### Navigation (L2 Reading Dwell)

- `open <url>` (alias `goto <url>`) — Navigate the pinned tab to `<url>` and apply content-aware reading dwell.
- `back` — Navigate back in tab history.
- `forward` — Navigate forward in tab history.
- `reload [--ignore-cache]` — Reload the pinned tab (pass `--ignore-cache` to ignore browser cache).

### Observation (Zero Artificial Delay)

- `snapshot [-i|--interactive] [--delta] [--max-depth <n>]` — Capture a compact accessibility-tree snapshot with stable `@eN` refs.
  - `-i`, `--interactive`: Include only interactive elements plus structural context/iframe nodes.
  - `--delta`: Return only line diffs relative to the previous snapshot.
  - `--max-depth <n>`: Limit traversal depth.
- `get <kind> [@ref] [attr]` — Inspect page or element properties:
  - `get url` — Current pinned tab URL.
  - `get title` — Current page title.
  - `get text <@ref>` — Accessible text/name for `@ref`.
  - `get value <@ref>` — Current accessible value for `@ref`.
  - `get attr <@ref> <attr>` — Specific DOM attribute via `DOM.describeNode`.
  - `get box <@ref>` — Translated top-level viewport bounding box (`x`, `y`, `width`, `height`).
- `screenshot [path] [--full-page] [--annotate]` — Capture a PNG screenshot without DOM/CSS injection.
  - `[path]`: Destination PNG path (defaults to `$MANUAL_BROWSER_HOME/screenshots/<session>-<timestamp>.png`).
  - `--full-page`: Capture beyond the current viewport.
  - `--annotate`: Render `@eN` bounding boxes and labels offscreen directly on the PNG buffer.

### Interaction (Full L1 + L2 Humanizer)

- `click <@ref>` — Scroll into view if needed, verify visibility/occlusion, move smoothly, hesitate, and left-click.
- `dblclick <@ref>` — Verify visibility/occlusion, move smoothly, and double-click.
- `hover <@ref>` — Verify visibility/occlusion, move smoothly, and settle hover state.
- `fill <@ref> <text>` — Click `@ref`, select all (`Meta+a` on macOS, `Control+a` elsewhere), clear, and human-type `text`.
- `type <@ref> <text>` — Click `@ref` and append `text` with human typing cadence.
- `press <key>` — Press a key or modifier chord (e.g., `Enter`, `Tab`, `Escape`, `Control+a`, `Meta+Shift+k`).
- `scroll <up|down|left|right> [px]` — Emit pulsed wheel scroll bursts (`px` defaults to `500`).
- `wait <ms> | wait --text <substr>` — Wait a fixed duration in milliseconds, or poll the AX tree until `<substr>` appears (bounded by `--timeout`).

### Tabs & Lifecycle (Zero Delay)

- `tab list` — List live tabs owned by the current session.
- `tab new [url]` — Open a new owned tab (using `newWindow: true` when attached to external Chrome) and pin it.
- `tab use <targetId|index>` — Switch the pinned tab to an owned `targetId` or index from `tab list`.
- `tab close [targetId]` — Close an owned tab (defaults to the active pinned tab).
- `status` — Show active daemon PID, version, connection mode, pace, attention state, pinned `target_id`, `last_url`, `seed`, and cursor `(x, y)`.
- `close [--all] [--keep-tab]` — Close the current session (or all active sessions with `--all`). Pass `--keep-tab` (without `--all`) to leave externally owned tabs open when detaching.

### Diagnostics & Embedded Skills

- `doctor` — Inspect `home_dir`, Chrome binary discovery, default `DevToolsActivePort` readiness (with `ws_path_present` redaction), and active sessions.
- `skills list` — List embedded agent skills.
- `skills get <name>` — Print an embedded skill document (e.g., `manual-browser skills get core`).

---

## Environment Variables

| Variable | Default | Purpose |
| --- | --- | --- |
| `MANUAL_BROWSER_HOME` | `~/.manual-browser` | State directory for sessions, profiles, temporary isolated dirs, and default screenshots |
| `MANUAL_BROWSER_SESSION` | `default` | Default `--session` name |
| `MANUAL_BROWSER_PACE` | `natural` | Default `--pace` preset |
| `MANUAL_BROWSER_PROFILE` | — | Default `--profile` name or directory |
| `MANUAL_BROWSER_CHROME_PATH` | — | Explicit Google Chrome executable path |
| `MANUAL_BROWSER_IDLE_TIMEOUT_SECS` | `1800` | Daemon idle shutdown timeout in seconds (`0` disables idle shutdown) |
| `MANUAL_BROWSER_BIN` | — | Optional native binary override for the npm wrapper script |

---

## Error Codes & Exit Codes

| Code | Exit Code | Meaning |
| --- | --- | --- |
| `chrome_remote_debugging_disabled` | `1` | `DevToolsActivePort` missing, malformed, or unreachable in default Chrome profile |
| `chrome_not_found` | `1` | Google Chrome executable could not be found |
| `profile_in_use` | `1` | `--profile` directory is already locked by another session or running Chrome instance |
| `session_config_mismatch` | `2` | Running session is bound to a different connection mode or `--seed` |
| `connect_timeout` | `1` | Timed out connecting to or launching Chrome (`--connect-timeout`) |
| `tab_gone` | `1` | Pinned `targetId` was closed or detached |
| `tab_not_owned` | `1` | Requested tab is not in this session's `owned_targets` |
| `unknown_ref` | `1` | `@ref` does not exist in the current snapshot |
| `stale_ref` | `1` | Element or ancestor iframe detached, became hidden, or clipped to zero area |
| `occluded` | `1` | Target element is covered by another element during `DOM.getNodeForLocation` verification |
| `cdp_error` | `1` | Chrome DevTools Protocol transport or command error |
| `daemon_error` | `1` | Local daemon startup or IPC failure |
| `invalid_args` | `2` | Invalid CLI flags, arguments, or session ID |
