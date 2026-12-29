# manual-browser Core Agent Skill

Browser automation that acts manual. Human-paced CLI for AI agents on your local Chrome.

## Standard Workflow

1. **Navigate**: `manual-browser open <url>` (alias `goto`)
2. **Observe**: `manual-browser snapshot -i` to inspect interactive `@eN` refs and page structure
3. **Act**: `manual-browser click @e1`, `fill @e2 "query"`, `press Enter`, `scroll down 400`
4. **Re-observe**: `manual-browser snapshot -i --delta` to inspect only what changed

Prefer `--json` for structured machine output (`{ ok, data, meta }` / `{ ok: false, error }`).

## Chrome Connection Modes

- **Default (no flags)**: attaches to your running local Chrome via `chrome://inspect/#remote-debugging` (`DevToolsActivePort`) and opens a dedicated owned tab/window without touching personal tabs.
- **`--profile <name|path>`**: launches an isolated local Chrome instance with a persistent profile directory.
- **`--isolated`**: launches an ephemeral Chrome profile cleaned up on `close`.
- **`--cdp <port|url>`**: connects to an explicit CDP endpoint.

## Pace Presets (`--pace`)

- `brisk`: faster human pacing for trusted/local workflows.
- `natural` (default): balanced Fitts's Law kinematics, log-normal typing, and reading dwell.
- `careful`: slower confirmation pauses and cautious pacing.

`--pace` is sticky per `--session`. Use `snapshot`, `get`, `screenshot --annotate`, and `tab list` freely — read commands incur zero artificial delay.

## Error Recovery

- `chrome_remote_debugging_disabled`: ask the user to enable `chrome://inspect/#remote-debugging` in Chrome, or use `--profile` / `--isolated`, or run `manual-browser doctor`.
- `stale_ref` / `unknown_ref`: the element moved, detached, or became hidden. Re-run `manual-browser snapshot -i`.
- `occluded`: another element (e.g., modal or banner) covers the target. Inspect `snapshot -i` or `screenshot --annotate`, dismiss the overlay, and retry.
- `tab_gone`: the pinned tab was closed. Open or select another owned tab with `tab new` / `tab use`, or run `close` to reset the session.
