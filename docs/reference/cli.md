---
description: Complete CLI flag, command, environment variable, JSON envelope, error code, and exit code reference for manual-browser (mb).
---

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
| `--timeout <ms>` | — | `30000` (daemon) / `15000` (registry, max `60000`) | Timeout for command execution, `wait --text`, and Registry HTTP requests (auto-extends for long `fill`/`type` inputs and longer `wait <ms>` unless explicitly set) |
| `--seed <u64>` | — | OS entropy | Deterministic RNG seed bound at session creation |
| `--json` | — | `false` | Emit machine-readable JSON `{ ok, data, meta }` / `{ ok: false, error, meta }` |
| `--preset <name>` | `MANUAL_BROWSER_PRESET` | — | Bind an explicit site preset by name (overrides host auto-matching) |
| `--explore` | — | `false` | Record a sanitized exploration journal (`$MANUAL_BROWSER_HOME/explore/<session>.jsonl`) and default pace to `careful` |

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
- `fill <@ref> <text>` — Click `@ref`, select all (`Meta+a` on macOS, `Control+a` elsewhere), clear, and human-type `text` (accepts hyphen-prefixed values like `-42`).
- `type <@ref> <text>` — Click `@ref`, move the caret to the end, and append `text` with human typing cadence (accepts hyphen-prefixed values like `-42`).
- `press <key>` — Press a key or modifier chord (e.g., `Enter`, `Tab`, `Escape`, `Control+a`, `Meta+Shift+k`).
- `scroll <up|down|left|right> [px]` — Emit pulsed wheel scroll bursts (`px` defaults to `500`, valid range `0–100,000`).
- `wait <ms> | wait --text <substr>` — Wait a fixed duration in milliseconds, or poll the AX tree until `<substr>` appears (bounded by `--timeout`).

### Tabs & Lifecycle (Zero Delay)

- `tab list` — List live tabs owned by the current session.
- `tab new [url] [--focus]` — Open a new owned tab in the shared dedicated `manual-browser` window (background by default; pass `--focus` to bring it forward) and pin it.
- `tab use <targetId|index> [--focus]` — Switch the pinned tab to an owned `targetId` or index from `tab list` without stealing focus unless `--focus` is set.
- `tab close [targetId]` — Close an owned tab (defaults to the active pinned tab).
- `status` — Show active daemon PID, version, connection mode, pace, attention state, pinned `target_id`, optional `window_id`, `last_url`, `seed`, and cursor `(x, y)`. Never cold-spawns a daemon if no session is running.
- `close [--all] [--keep-tab]` — Close the current session (or all active sessions with `--all`). Pass `--keep-tab` (without `--all`) to leave externally owned tabs open when detaching. Never cold-spawns a daemon if no session is running.

### Site Presets & Exploration

- `preset list` — List discovered project (`.manual-browser/presets/`) and user-global (`$MANUAL_BROWSER_HOME/presets/`) presets, including invalid entries.
- `preset show <name>` — Inspect compiled rules, file paths, validation state, and live session usage when a matching daemon is running.
- `preset guide <name>` — Print the preset's `guide.md` agent playbook.
- `preset init <name> [--domain <host>] [--project | --user] [--with-meta] [--force]` — Initialize a starter `preset.toml` + `guide.md` (and optional `meta.toml`) directory (`--domain` defaults to `example.com`).
- `preset validate [name]` — Validate one preset or all discovered presets (`preset.toml` schema); exits `2` (`preset_invalid`) on any error.
- `preset verify [name] [--live] [--from-session <session>] [--strict]` — Run static package/symlink/meta/heading/privacy lint verification; add `--live` (requires `<name>`) to audit rules against the active tab, `--from-session <session>` (requires `<name>`) to audit rules offline across multi-state captures/interactions in an exploration journal, or `--strict` for community CI checks.
- `preset resume` — Re-check all live owned tabs and resume after a `handoff_required` pause (fails without spawning a daemon if the session is stopped).
- `preset explore start [--fresh]` — Enable exploration journal recording on the active session (`--fresh` truncates any existing journal first).
- `preset explore stop` — Stop exploration recording on the active session.
- `preset explore status` — Show live exploration recording state, journal path, event count, and effective pace.
- `preset explore capture [--note <text>]` — Capture a read-only pure-CDP landmark snapshot into the journal without disturbing `@eN` refs (safe during `handoff_required`).
- `preset explore summary [--from-session <session>]` — Summarize a recorded exploration journal with timeline steps, route landmarks, and wait signals.
- `preset draft <name> [--from-session <session>] [--project | --user] [--with-meta] [--force]` — Synthesize a 5-section starter preset from a sanitized exploration journal.
- `preset search [query] [--domain <host>] [--tag <tag>] [--status <healthy|suspect|broken>] [--registry <url>] [--limit <n>]` — Search the GitHub-backed community Registry.
- `preset install <spec> [--as <name>] [--project | --user] [--registry <url>] [--yes] [--dry-run] [--force]` — Install a preset from the Registry (`<name>[@<rev>]`) or `github:<owner>/<repo>[/<subdir>][@<ref>]` (no npm/crates sources).
- `preset update [<name> | --all] [--project | --user] [--registry <url>] [--yes] [--force]` — Check and update externally installed presets (refuses overwriting local edits without `--force`).
- `preset remove <name> [--project | --user] [--yes]` — Remove a local or installed preset directory while preserving rolling budget ledgers.
- `preset report <name> --status <working|broken> [--reason <...>] [--note <text>] [--registry <url>] [--token <tok>]` — Submit a sanitized health report (or return web report URL when no token is configured).

### Diagnostics & Embedded Skills

- `doctor` — Inspect `home_dir`, Chrome binary discovery, default `DevToolsActivePort` readiness (with `ws_path_present` redaction), and active sessions.
- `skills list` — List embedded agent skills.
- `skills get <name>` — Print an embedded skill document (`core` or `preset-author`).

---

## JSON Output Contract

Passing `--json` outputs a single envelope per command:

- **Success:** `{ "ok": true, "data": <payload>, "meta": { session, target_id, pace, attention_state, elapsed_ms, preset?, preset_binding?, preset_guide_hint?, handoff_required?, exploring?, warnings? } }`
- **Error:** `{ "ok": false, "error": { code, message, hint?, details? }, "meta": { ... } }`

See [AI Agent Workflows](/guide/ai-agents#json-envelope-format) for full request/response examples.

---

## Environment Variables

| Variable | Default | Purpose |
| --- | --- | --- |
| `MANUAL_BROWSER_HOME` | `~/.manual-browser` | State directory for sessions, profiles, temporary isolated dirs, screenshots, user presets, rolling ledgers, and exploration journals |
| `MANUAL_BROWSER_SESSION` | `default` | Default `--session` name |
| `MANUAL_BROWSER_PACE` | `natural` | Default `--pace` preset |
| `MANUAL_BROWSER_PRESET` | — | Default `--preset` name |
| `MANUAL_BROWSER_PROFILE` | — | Default `--profile` name or directory |
| `MANUAL_BROWSER_CHROME_PATH` | — | Explicit Google Chrome executable path |
| `MANUAL_BROWSER_IDLE_TIMEOUT_SECS` | `1800` | Daemon idle shutdown timeout in seconds (`0` disables idle shutdown) |
| `MANUAL_BROWSER_BIN` | — | Optional native binary override for the npm wrapper script |
| `MANUAL_BROWSER_REGISTRY_URL` | `https://presets.manual-browser.dev` | Override community Registry base URL (HTTPS required except loopback) |
| `MANUAL_BROWSER_REGISTRY_TOKEN` | — | Bearer token for `preset report` |
| `GITHUB_TOKEN` | — | Optional token for `github:` direct installs (sent only to GitHub hosts, never stored) |

---

## Error Codes & Exit Codes

| Code | Exit | Meaning | Recommended Action |
| --- | --- | --- | --- |
| `chrome_remote_debugging_disabled` | `1` | `DevToolsActivePort` missing, malformed, or unreachable in default Chrome profile | Enable `chrome://inspect/#remote-debugging`, run `doctor`, or use `--isolated` / `--profile` |
| `chrome_not_found` | `1` | Google Chrome executable could not be found | Install Google Chrome or pass `--chrome-path` / `MANUAL_BROWSER_CHROME_PATH` |
| `profile_in_use` | `1` | `--profile` directory is already locked by another session or running Chrome instance | Close the other session/Chrome process or pick a different `--profile` / `--session` |
| `session_config_mismatch` | `2` | Running session is bound to a different connection mode or `--seed` | Omit connection flags to reuse the session, switch `--session`, or run `close` first |
| `connect_timeout` | `1` | Timed out connecting to Chrome, launching, or dispatching input to a hidden window | Approve the Chrome dialog, bring Chrome to the active Space, or increase `--connect-timeout` |
| `tab_gone` | `1` | Pinned `targetId` was closed or detached | Run `tab new`, `tab use <ownedId>`, or `close` |
| `tab_not_owned` | `1` | Requested tab is not in this session's `owned_targets` | List owned tabs via `tab list` and target only owned IDs |
| `unknown_ref` | `1` | `@ref` does not exist in the current snapshot | Run `snapshot -i` and use a valid `@eN` ref |
| `stale_ref` | `1` | Element or ancestor iframe detached, became hidden, or clipped to zero area | Re-run `snapshot -i` to refresh refs |
| `occluded` | `1` | Target element is covered by another element during `DOM.getNodeForLocation` verification | Inspect `snapshot -i` or `screenshot --annotate`, dismiss the overlay, and retry |
| `cdp_error` | `1` | Chrome DevTools Protocol transport or command error | Inspect `error.message` / `details`; retry or restart the session with `close` |
| `daemon_error` | `1` | Local daemon startup or IPC failure | Run `doctor`, check permissions under `$MANUAL_BROWSER_HOME`, or run `close` |
| `invalid_args` | `2` | Invalid CLI flags, arguments, or session ID | Check command usage with `--help` and fix conflicting/out-of-range arguments |
| `preset_not_found` | `2` | Requested site preset (or its `guide.md`) does not exist | Run `preset list` to inspect discovered project and user presets |
| `preset_invalid` | `2` | Invalid preset name, `preset.toml` syntax/schema/regex error, or broken hot-reload | Run `preset validate [name]` and fix the reported errors |
| `preset_ambiguous` | `2` | Multiple discovered presets match the target hostname | Pass `--preset <name>` explicitly to select one preset |
| `preset_blocked` | `1` | Target URL, scheme, domain, or action is blocked by active preset policy | Stay within `allow_domains`, `deny_urls`, and `[[action_rules]]` boundaries |
| `preset_rate_limited` | `1` | Write budget or `[[action_rules]]` cooldown/cap exceeded | Wait at least `error.details.retry_after_ms` or respect session limits |
| `handoff_required` | `1` | Human-only gate (login, 2FA, checkout, or verification) or destructive rule active | Complete the step manually in Chrome, then run `preset resume` |
| `registry_error` | `1` | Registry/GitHub request failed, SHA-256 mismatch, size/lint/version gate failure, or missing report token | Inspect `error.message` / `details` (e.g., web `report_url` or `--dry-run` summary) |
