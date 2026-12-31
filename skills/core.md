# manual-browser Core Agent Skill

Browser automation that acts manual. Human-paced CLI for AI agents on your local Chrome.

Commands are available as both `manual-browser` and the short alias `mb`.

## Standard Workflow

1. **Navigate**: `manual-browser open <url>` (alias `goto`)
2. **Observe**: `manual-browser snapshot -i` to inspect interactive `@eN` refs and page structure
3. **Act**: `manual-browser click @e1`, `fill @e2 "query"`, `type @e2 " more"`, `press Enter`, `scroll down 400`
4. **Re-observe**: `manual-browser snapshot -i --delta` to inspect only what changed

`fill` clicks to focus, selects all, clears existing text, and human-types the replacement. `type` clicks to focus and appends text.

Prefer `--json` for structured machine output (`{ ok, data, meta }` / `{ ok: false, error }`).

## Chrome Connection Modes

- **Default (no flags)**: attaches to your running local Chrome via `chrome://inspect/#remote-debugging` (`DevToolsActivePort`) and shares a single dedicated `manual-browser` window across tabs/sessions (creating background tabs by default without touching personal tabs; use `tab new --focus` / `tab use --focus` to bring a tab forward).
- **`--profile <name|path>`**: launches an isolated local Chrome instance with a persistent profile directory.
- **`--isolated`**: launches an ephemeral Chrome profile cleaned up on `close`.
- **`--cdp <port|url>`**: connects to an explicit CDP endpoint.

Keep one session cleanly configured; use `manual-browser close` (or `--all`) when finished, or `close --keep-tab` to detach while leaving externally owned tabs open.

## Pace Presets (`--pace`)

- `brisk`: faster human pacing for trusted/local workflows.
- `natural` (default): balanced Fitts's Law kinematics, log-normal typing, and reading dwell.
- `careful`: slower confirmation pauses and cautious pacing.

`--pace` is sticky per `--session` — omit it on subsequent commands to preserve the active pace. Read commands (`snapshot`, `get`, `screenshot --annotate`, `status`, `tab list`, `doctor`, `skills`) incur zero artificial delay.

## Site Presets (`--preset`)

- Sessions auto-match site presets by target hostname or bind explicitly via `--preset <name>` (`MANUAL_BROWSER_PRESET`).
- When a preset attaches, read its playbook with `manual-browser preset guide <name>`. Inspect available presets with `manual-browser preset list` and `preset show <name>` (watch for 90-day `stale_warning` notices).
- Community discovery & reuse (GitHub-backed Registry and `github:` direct installs only; npm/crates sources are unsupported):
  - `manual-browser preset search [query] [--domain <host>] [--tag <tag>] [--status <healthy|suspect|broken>]`
  - `manual-browser preset install <name[@rev]|github:owner/repo[/subdir][@ref]> --dry-run` — inspect the security audit summary first, get user approval, then re-run with `--yes`.
  - `manual-browser preset verify [<name>] [--live] [--from-session <session>] [--strict]` — audit schema, privacy/security lint rules, live page rule matches, and offline multi-state exploration journals.
  - `manual-browser preset update [<name> | --all]` and `manual-browser preset remove <name> --yes`.
  - `manual-browser preset report <name> --status <working|broken> [--reason <...>] [--note <text>]` — report broken or working presets cleanly without secrets/PII.
- If a session pauses for human sign-in, 2FA, or verification (`handoff_required`), ask the user to complete it in the browser and then run `manual-browser preset resume`.

## Error Recovery

- `chrome_remote_debugging_disabled`: ask the user to enable `chrome://inspect/#remote-debugging` in Chrome, or use `--profile` / `--isolated`, or run `manual-browser doctor`.
- `profile_in_use`: close the other session or Chrome process holding the profile, or choose a different `--profile` / `--session`.
- `session_config_mismatch`: the running session is bound to another connection mode or `--seed`; switch `--session` or run `close` first.
- `stale_ref` / `unknown_ref`: the element moved, detached, or became hidden. Re-run `manual-browser snapshot -i`.
- `occluded`: another element (e.g., modal or banner) covers the target. Inspect `snapshot -i` or `screenshot --annotate`, dismiss the overlay, and retry.
- `tab_gone`: the pinned tab was closed. Open or select another owned tab with `tab new` / `tab use`, or run `close` to reset the session.
- `handoff_required`: a human-only gate (login, 2FA, checkout, or verification) is active. Ask the user to complete it in Chrome, then run `manual-browser preset resume`.
- `preset_rate_limited`: a preset write budget or `[[action_rules]]` cooldown was hit; respect the reported retry window before retrying.
- `preset_blocked`: the target URL, domain, or action is disallowed by the active preset policy.
