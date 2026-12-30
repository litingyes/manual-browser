# manual-browser Site Preset Authoring Skill

Site presets pair declarative runtime guardrails (`preset.toml`) with structured, agent-ready workflow guides (`guide.md`) and optional sharing metadata (`meta.toml`). They keep navigation scoped to intended domains, enforce polite write budgets and cooldowns, and pause cleanly via `handoff_required` for login, 2FA, checkout, or verification steps.

## Discovery & Precedence

Presets are discovered from two roots (project-local presets shadow user-global presets of the same name):

1. Project root: `<repo>/.manual-browser/presets/<name>/`
2. User root: `$MANUAL_BROWSER_HOME/presets/<name>/` (defaults to `~/.manual-browser/presets/<name>/`)

Each preset directory contains:
- `preset.toml` — validated schema (`schema_version = 1`), domain allowlists, URL deny/handoff rules, write budgets, and `[[action_rules]]`
- `guide.md` — concise, site-specific instructions read by agents via `manual-browser preset guide <name>`, structured into five standard `##` headings:
  - `## Entrypoints & Routes`
  - `## Core Workflows`
  - `## Interactive Landmarks & Pitfalls`
  - `## Reliable Wait Signals`
  - `## Handoff & Safety Boundaries`
- `meta.toml` (optional locally, required with `--strict`) — `meta_version = 1`, SemVer `version`, GitHub `maintainers`, SPDX `license` (`MIT` | `Apache-2.0` | `CC0-1.0` | `CC-BY-4.0`), `tags`, optional `min_cli_version`, `last_verified_at` (`YYYY-MM-DD`), and optional `https://` `repository_url`

Preset names must match `^[a-z0-9][a-z0-9_-]{0,63}$`.

## Dual-Track Workflow: Explore + Manual Capture -> Draft -> Verify

1. **Explore the site cleanly** with `--explore` enabled:
   - `manual-browser --explore open https://example.com`
   - Or toggle recording on an active session: `manual-browser preset explore start --fresh`, `preset explore status`, `preset explore stop`.
   - Agent actions (`open`, `click`, `dblclick`, `fill`, `type`, `press`, `wait --text`) automatically append monotonic `seq` numbers, post-action redacted route changes, lightweight AX landmark deltas, and wait outcomes to `$MANUAL_BROWSER_HOME/explore/<session>.jsonl`.
   - Exploration journals are privacy-safe: they strip query strings, fragments, ID/token path segments, invisible/BiDi characters, and concrete secret patterns, and never record typed input text, passwords, cookies, or `value` strings.

2. **Capture deep or human-navigated states** when needed:
   - Ask the user to navigate manually in Chrome to a login page, nested menu, or dialog, then run:
     `manual-browser preset explore capture --note "Export confirmation dialog"`
   - `explore capture` uses pure read-only CDP AX inspection without disturbing active `@eN` refs. When the session is paused on `handoff_required`, it safely appends only the redacted `Capture` event without flipping session pacing or `daemon.meta.json`.

3. **Review structured evidence**:
   - Run `manual-browser preset explore summary --json` to inspect `steps` (ordered timeline with consecutive same-route scrolls folded), `route_landmarks`, `wait_signals`, and `signals`.

4. **Synthesize a starter preset** from the journal (or start from scratch):
   - From exploration: `manual-browser preset draft <name> [--from-session <session>] [--project | --user] [--with-meta] [--force]`
   - Blank template: `manual-browser preset init <name> --domain <host> [--project | --user] [--with-meta] [--force]`

5. **Refine `preset.toml`, `guide.md`, and optional `meta.toml`**:
   - **`domains`**: host patterns used for automatic host-to-preset matching (`*.example.com` wildcards supported).
   - **`default_pace`**: optional `"brisk" | "natural" | "careful"` fallback when `--pace` is omitted.
   - **`[access]`**: `allow_domains`, `deny_urls`, `handoff_urls`, `handoff_text_patterns`, `handoff_text_regex` (checked across main frames and OOPIFs).
   - **`[budget]`**: `min_write_interval_ms`, `on_min_interval` (`"sleep"` or `"reject"`), `max_writes_per_minute`, `max_writes_per_hour`, `max_writes_per_session`, `persist_windows`.
   - **`[[action_rules]]`**: per-action AX-tree rules (`mode = "cooldown" | "handoff" | "deny"`) matching `commands`, `match_role`, `match_name_regex`, `match_key`, and `match_url_glob`.
   - **`guide.md`**: keep all five standard sections populated with real entrypoints, verified workflows, landmark gotchas, stable `wait --text` signals, and handoff boundaries. Replace `your-github-handle` in `meta.toml` before sharing.

6. **Validate and verify**:
   - Fast schema check: `manual-browser preset validate [<name>]` (exits `2` on schema or regex errors).
   - Static hygiene, privacy, symlink, and security check: `manual-browser preset verify [<name>] [--strict]` (`--strict` enforces community CI rules: required `meta.toml`, required non-empty `## Core Workflows` and `## Handoff & Safety Boundaries`, no `.source.json`, and zero PII/local paths).
   - Live page rule audit (pure read-only, zero pacing delay): `manual-browser preset verify <name> --live` reports `domain_match`, `allow_domains_ok`, main/subframe URL and text hits, `rule_overbroad` (`> 5` matches), and `rule_unmatched_on_route`. Re-run `--live` while collapsed menus or dialogs are open, or capture multiple UI states with `preset explore capture` and audit them together offline via `manual-browser preset verify <name> --from-session <session>`.
   - Inspect compiled rules and metadata with `manual-browser preset show <name>` and `manual-browser preset list`.

## Handoff & Resume Discipline

When a preset triggers `handoff_required` (sign-in, 2FA, checkout, or a human verification challenge), mutating commands pause until the user completes the step in Chrome directly. Never attempt to automate past authentication or verification gates; inform the user, wait for confirmation, and run `manual-browser preset resume` to re-verify all owned tabs before continuing.
