# manual-browser Site Preset Authoring Skill

Site presets pair declarative runtime guardrails (`preset.toml`) with site-specific agent workflow notes (`guide.md`). They keep navigation scoped to intended domains, enforce polite write budgets and cooldowns, and pause cleanly via `handoff_required` for login, 2FA, checkout, or verification steps.

## Discovery & Precedence

Presets are discovered from two roots (project-local presets shadow user-global presets of the same name):

1. Project root: `<repo>/.manual-browser/presets/<name>/`
2. User root: `$MANUAL_BROWSER_HOME/presets/<name>/` (defaults to `~/.manual-browser/presets/<name>/`)

Each preset directory contains:
- `preset.toml` — validated schema, domain allowlists, URL deny/handoff rules, write budgets, and `[[action_rules]]`
- `guide.md` — concise, site-specific instructions read by agents via `manual-browser preset guide <name>`

Preset names must match `^[a-z0-9][a-z0-9_-]{0,63}$`.

## Workflow: Explore -> Draft -> Refine -> Validate

1. **Explore the site cleanly** with `--explore` enabled:
   - `manual-browser --explore open https://example.com`
   - Or toggle recording on an active session: `manual-browser preset explore start --fresh`, `preset explore status`, `preset explore stop`.
   - Inspect what was captured at any time: `manual-browser preset explore summary [--from-session <session>]`.
   - Exploration journals (`$MANUAL_BROWSER_HOME/explore/<session>.jsonl`) are privacy-safe: they log redacted route patterns, host counts, AX roles/labels, signals, and inter-write timing, while never recording typed values, passwords, cookies, query strings, or URL fragments.

2. **Synthesize a starter preset** from the journal (or start from scratch):
   - From exploration: `manual-browser preset draft <name> [--from-session <session>] [--project | --user] [--force]`
   - Blank template: `manual-browser preset init <name> --domain <host> [--project | --user] [--force]`

3. **Refine `preset.toml` and `guide.md`**:
   - **`domains`**: host patterns used for automatic host-to-preset matching (supports `*.example.com` wildcards).
   - **`default_pace`**: optional `"brisk" | "natural" | "careful"` fallback when `--pace` is not explicitly passed.
   - **`[access]`**:
     - `allow_domains`: permitted hosts while the preset is active (defaults to `domains` union any explicit host prefixes extracted from `handoff_urls`).
     - `deny_urls`: URL globs blocked with `preset_blocked`.
     - `handoff_urls`, `handoff_text_patterns`, `handoff_text_regex`: patterns (checked across main frames and OOPIFs) that pause automation with `handoff_required`.
   - **`[budget]`**: `min_write_interval_ms`, `on_min_interval` (`"sleep"` or `"reject"`), `max_writes_per_minute`, `max_writes_per_hour`, `max_writes_per_session`, and `persist_windows`.
   - **`[[action_rules]]`**: per-action AX-tree rules (`mode = "cooldown" | "handoff" | "deny"`) matching `commands`, `match_role`, `match_name_regex`, `match_key`, and `match_url_glob`, with optional `min_interval_secs`, `max_per_hour`, and `max_per_session`.
   - **`guide.md`**: document login expectations, key flows, safe retry rules, and known handoff boundaries.

4. **Validate and inspect**:
   - Run `manual-browser preset validate [<name>]` (exits `2` on any schema or regex error).
   - Run `manual-browser preset show <name>` to verify compiled rules, paths, and live session usage.
   - Run `manual-browser preset list` to check discovery and shadowing across project and user roots.

## Handoff & Resume Discipline

When a preset triggers `handoff_required` (e.g. sign-in, 2FA, checkout, or a human verification challenge), the session pauses all mutating commands until the user completes the step in Chrome directly. Never attempt to automate past authentication or verification gates; instead, inform the user, wait for confirmation, and run `manual-browser preset resume` to re-verify all owned tabs before continuing.
