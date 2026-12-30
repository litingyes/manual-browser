---
description: Declarative site presets (preset.toml + guide.md), discovery precedence, rolling write budgets, cross-frame handoff gating, and privacy-safe exploration drafting.
---

# Site Presets

Site presets pair declarative runtime guardrails (`preset.toml`) with concise site-specific agent notes (`guide.md`). They keep navigation scoped to intended domains, enforce polite write budgets and per-action cooldowns, and pause cleanly with `handoff_required` whenever a user-only step appears (sign-in, 2FA, checkout, or verification).

> **Compliance & Boundaries:** Site presets exist for polite, authorized workflows — never to automate past authentication, 2FA, payment, or human verification gates. Never store credentials, cookies, tokens, or personal data in `preset.toml` or `guide.md`, and do not expect `manual-browser` to bundle or endorse third-party site presets.

---

## Directory Layout

Each preset lives in its own directory named with a validated slug matching `^[a-z0-9][a-z0-9_-]{0,63}$`:

```text
<preset-name>/
├── preset.toml   # Validated schema, allowlists, budgets, and [[action_rules]]
├── guide.md      # Concise site playbook read via `manual-browser preset guide <name>`
├── meta.toml     # Optional locally, required in `--strict`: version, maintainers, license, tags, last_verified_at
└── .source.json  # Written locally by `preset install`/`update` only (forbidden in community packages)
```

`guide.md` is optional for schema validity, though `preset validate` warns when it is missing. For shareable/community presets, organize `guide.md` into the five standard `##` headings: `Entrypoints & Routes`, `Core Workflows`, `Interactive Landmarks & Pitfalls`, `Reliable Wait Signals`, and `Handoff & Safety Boundaries`.

### `meta.toml` & Freshness (90 Days)

Shareable presets include `meta.toml` (`meta_version = 1`, `deny_unknown_fields`, SPDX license allowlist `MIT` / `Apache-2.0` / `CC0-1.0` / `CC-BY-4.0`, up to 8 unique tags, optional `min_cli_version`, UTC `last_verified_at` `YYYY-MM-DD`, and optional `https://` `repository_url`). `preset list`, `preset show`, and `preset guide` surface a non-blocking `stale_warning` when `last_verified_at` is more than 90 days old.

---

## Discovery, Precedence & Binding

`manual-browser` discovers presets from two roots:

1. **Project root:** `<repo>/.manual-browser/presets/<name>/` (walks upward from the current working directory, excluding `$MANUAL_BROWSER_HOME/presets` and `~/.manual-browser/presets`)
2. **User root:** `$MANUAL_BROWSER_HOME/presets/<name>/` (defaults to `~/.manual-browser/presets/<name>/`)

### Precedence Rules

- **Project shadows user:** If a preset name exists in both roots, the project preset always wins — even when the project `preset.toml` is broken (it never silently falls back to the user copy).
- **Auto-match vs explicit `--preset`:**
  - Passing `--preset <name>` (or `MANUAL_BROWSER_PRESET=<name>`) binds that preset explicitly before Chrome attaches or launches.
  - When no preset is bound, navigating to an `http`/`https` URL auto-matches presets whose `domains` patterns match the target hostname. Unrelated broken presets are skipped with a non-fatal `preset_invalid_skipped` warning. If multiple presets match the same host, navigation fails with `preset_ambiguous` (exit `2`).
  - Re-passing `--preset <name>` for an already auto-bound preset upgrades its binding to `explicit`. Passing a *different* preset name to a running session fails with `session_config_mismatch` (exit `2`).
- **Guide hint:** When a preset with `guide.md` first attaches to a session, response metadata sets `preset_guide_hint: true` (and human output prints a stderr hint suggesting `manual-browser preset guide <name>`).
- **Pace precedence:** `--pace` > `--explore` (`careful`) > `preset.default_pace` > `natural`.

### Fail-Closed Hot-Reload

Before handling commands on a bound session, the daemon checks `(mtime, len)` on `preset.toml`. Valid edits reload immediately while preserving in-session and rolling counters; if an edit introduces a syntax or schema error, the daemon fails closed with `preset_invalid` (exit `2`) until the file is fixed.

---

## `preset.toml` Schema Reference

Unknown TOML keys are rejected (`deny_unknown_fields`). Here is a complete neutral example for `app.example.com`:

```toml
schema_version = 1
name = "example-app"
description = "Scoped workflow guardrails for app.example.com"
domains = ["app.example.com"]
default_pace = "natural"

[access]
allow_domains = ["app.example.com", "auth.example.com"]
deny_urls = ["*/settings/delete-account*"]
handoff_urls = [
  "auth.example.com/*",
  "*/signin*",
  "*.example-verify.test/*",
]
handoff_text_patterns = [
  "Sign in to continue",
  "Two-factor authentication",
  "Verify you are human",
]
handoff_text_regex = ["(?i)security\\s+check"]

[budget]
min_write_interval_ms = 1000
on_min_interval = "sleep"
max_writes_per_minute = 20
max_writes_per_hour = 300
max_writes_per_session = 100
persist_windows = true

[[action_rules]]
id = "confirm-delete"
description = "Pause before destructive account or item deletion"
commands = ["click", "dblclick"]
match_role = ["button"]
match_name_regex = "(?i)(delete|remove)"
match_url_glob = "app.example.com/*"
mode = "handoff"
message = "Confirm deletion manually in Chrome."

[[action_rules]]
id = "heavy-export"
description = "Space out expensive report exports"
commands = ["click"]
match_role = ["button"]
match_name_regex = "(?i)export report"
mode = "cooldown"
min_interval_secs = 120
max_per_hour = 10
max_per_session = 5
message = "Wait before triggering another report export."
```

### Top-Level Fields

| Key | Required | Default | Description |
| --- | --- | --- | --- |
| `schema_version` | Yes | — | Must be `1` |
| `name` | Yes | — | Must match the parent directory name and `^[a-z0-9][a-z0-9_-]{0,63}$` |
| `description` | No | `""` | Short human-readable description |
| `domains` | Yes | — | Non-empty host patterns for auto-matching (supports leading `*.` subdomain-only wildcards; apex domain is not matched by `*.example.com`) |
| `default_pace` | No | `None` | Fallback pace (`"brisk"`, `"natural"`, or `"careful"`) when neither `--pace` nor `--explore` applies |

### `[access]`

| Key | Default | Description |
| --- | --- | --- |
| `allow_domains` | Derived from `domains` + explicit hosts in `handoff_urls` | Hosts permitted while the preset is active. When set explicitly, every entry in `domains` must be covered by `allow_domains`. |
| `deny_urls` | `[]` | URL globs (omit `http://`/`https://`) blocked with `preset_blocked` (exit `1`). |
| `handoff_urls` | `[]` | URL globs that navigate and immediately latch `handoff_required`. |
| `handoff_text_patterns` | `[]` | Case-insensitive literal substrings scanned across main-frame and OOPIF accessibility trees to trigger `handoff_required`. |
| `handoff_text_regex` | `[]` | Case-insensitive size-limited regex patterns (1 MiB compile cap) scanned across AX trees. |

Only `http://`, `https://`, and `about:blank` navigation schemes are permitted while a preset is active. URL glob matching canonicalizes HTTP(S) URLs to `<lowercase-host>[:non-default-port]<path>[?<query>]` with `#fragment` stripped.

### `[budget]`

| Key | Default | Description |
| --- | --- | --- |
| `min_write_interval_ms` | `None` | Minimum spacing in milliseconds between write commands. |
| `on_min_interval` | `"sleep"` | `"sleep"` waits up to `min(5000 ms, timeout / 2)` before proceeding; `"reject"` (or a longer remaining wait) returns `preset_rate_limited`. |
| `max_writes_per_minute` | `None` | Rolling 60-second write cap. |
| `max_writes_per_hour` | `None` | Rolling 60-minute write cap. |
| `max_writes_per_session` | `None` | In-memory cap for the current daemon session. |
| `persist_windows` | `true` | Persist rolling write and cooldown timestamps across sessions for non-isolated modes. |

### `[[action_rules]]`

| Key | Required | Description |
| --- | --- | --- |
| `id` | Yes | Unique slug (`^[a-z0-9][a-z0-9_-]{0,63}$`) |
| `description` | No | Optional human summary |
| `commands` | No | Subset of `click`, `dblclick`, `hover`, `fill`, `type`, `press` (defaults to `["click", "dblclick"]`) |
| `match_role` | At least one matcher | Case-insensitive AX roles (e.g., `["button"]`) |
| `match_name_regex` | At least one matcher | Case-sensitive regex (use `(?i)` for case-insensitive) matched against the target AX name |
| `match_key` | Required if `press` is listed | Key names/chords matched on `press` |
| `match_url_glob` | At least one matcher | Canonical URL glob (omit URL scheme) |
| `mode` | Yes | `"cooldown"`, `"handoff"`, or `"deny"` |
| `min_interval_secs` | Cooldown only | Minimum seconds between matched actions |
| `max_per_hour` | Cooldown only | Rolling hourly cap for matched actions |
| `max_per_session` | Cooldown only | In-memory per-session cap for matched actions |
| `message` | No | Custom error message surfaced on cooldown, handoff, or denial |

`mode = "cooldown"` requires at least one of `min_interval_secs`, `max_per_hour`, or `max_per_session` to be greater than `0`. `mode = "handoff"` and `mode = "deny"` forbid those rate-limit fields.

---

## Cross-Session Rolling Budgets (`persist_windows`)

When `persist_windows = true` (default) and the session is **not** `--isolated`, rolling write and cooldown timestamps are stored at:

```text
$MANUAL_BROWSER_HOME/state/presets/<name>--<scope-hash>.json
```

- **Scoped isolation:** `<scope-hash>` is a 16-hex-character FNV-1a digest separating default live Chrome reuse, each canonicalized `--profile` directory path, and each `--cdp` endpoint. Separate browser profiles never share budget history.
- **Cross-process safety:** Updates acquire an advisory lock (`<ledger>.lock`) with `0700` parent directories and atomic `0600` JSON rewrites on Unix, automatically pruning timestamps older than 24 hours.
- **In-memory modes:** Sessions launched with `--isolated` (or presets with `persist_windows = false`) keep all counters purely in memory with zero filesystem writes.
- **Per-session caps:** `max_writes_per_session` and `action_rules[*].max_per_session` always count only the current daemon session.

---

## Cross-Frame Handoff & `preset resume`

After navigation and before every write command, `manual-browser` inspects:

1. The **main frame URL** with strict `allow_domains`, `deny_urls`, and `handoff_urls` checks.
2. **Subframe and cross-origin OOPIF URLs** for `deny_urls` and `handoff_urls` (without rejecting third-party embed domains under `allow_domains`).
3. **Extracted accessibility texts** across the main frame and attached OOPIF sessions against `handoff_text_patterns` and `handoff_text_regex`.

When a handoff signal fires, `handoff_pending` latches on the session (and persists in `daemon.meta.json`):

- Mutating commands, navigation, waits, and tab switching fail immediately with `handoff_required` (exit `1`) and `meta.handoff_required: true` — before changing session state or pace.
- Only **inspection** (`snapshot`, `get`, `screenshot`, `status`, `tab list`, `preset show`, `preset explore status`), **cleanup** (`close`), and **`manual-browser preset resume`** remain allowed.
- After the user completes the step in Chrome directly, run `manual-browser preset resume`. The daemon re-scans **every live owned tab** (main URL strictly; subframe URLs and AX texts non-strictly) and clears the pause only when all owned tabs are clear.

---

## Authoring Workflow: `--explore` + `capture` → `preset draft` → `preset verify`

Use the built-in privacy-safe exploration recorder and manual checkpoint captures to bootstrap structured presets from real workflows on authorized sites:

```bash
# 1. Load the embedded authoring skill for agents (optional)
manual-browser skills get preset-author

# 2. Explore with recording enabled (defaults pace to `careful` unless --pace is passed)
manual-browser --explore open https://app.example.com
manual-browser snapshot -i
manual-browser click @e1
manual-browser wait --text "Saved"
manual-browser preset explore status

# Optional: pause and capture human-navigated states (login wall, nested dialog) without altering @eN refs
manual-browser preset explore capture --note "Export confirmation dialog"

# 3. Review the structured timeline, route landmarks, and wait signals
manual-browser preset explore summary --json

# 4. Synthesize a 5-section starter preset (add --with-meta for community sharing)
manual-browser preset draft example-app --project --with-meta

# 5. Refine files, then validate, verify privacy/security, and audit rules on the live tab
manual-browser preset validate example-app
manual-browser preset verify example-app --live
# Audit multi-state rule coverage offline across captured views, menus, and dialogs
manual-browser preset verify example-app --from-session default
manual-browser preset verify example-app --strict
manual-browser preset show example-app
manual-browser preset list
```

To start from a blank template without an exploration journal, run:

```bash
manual-browser preset init example-app --domain app.example.com --project --with-meta
```

### Privacy Guarantees of Exploration Journals

Exploration journals are written to `$MANUAL_BROWSER_HOME/explore/<session>.jsonl` (`0700` directory, `0600` file on Unix):

- Strips all `?query` strings, `#fragment` payloads, control chars, and invisible/BiDi (`Cf`) characters.
- Replaces UUIDs, pure numeric path segments, and `>= 16`-character hex/token segments with `*`.
- Truncates titles, AX labels, notes, and signal strings to `120` characters and drops concrete secret/token matches.
- Tracks monotonic `seq`, post-action route changes, lightweight AX landmark deltas, and `wait` results without calling `DOM.getBoxModel` or reading input `value` strings.
- Never records typed form values (`fill`/`type`), `get value` outputs, cookies, or authentication headers.

---

## Verification & Community Registry (GitHub-Backed Only)

Remote preset installation supports **only** the GitHub-backed Community Registry HTTP v1 API (`DEFAULT_REGISTRY_URL`: `https://presets.manual-browser.dev`) and direct `github:<owner>/<repo>[/<subdir>][@<ref>]` specs — `npm` and `crates.io` sources are intentionally unsupported.

```bash
# Search community presets
manual-browser preset search docs --tag wiki --status healthy

# Dry-run security audit summary first, then approve and install with --yes (required in non-TTY)
manual-browser preset install example-app --dry-run
manual-browser preset install example-app --yes
manual-browser preset install github:owner/repo/presets/example-app@main --dry-run

# Update installed presets (blocks overwriting local edits unless --force is passed)
manual-browser preset update --all --yes

# Remove a preset (retains rolling budget ledgers; refuses symlinks)
manual-browser preset remove example-app --yes

# Report working or broken health status (requires MANUAL_BROWSER_REGISTRY_TOKEN or shows web report URL)
manual-browser preset report example-app --status broken --reason selector-changed --note "Export button renamed"
```

### Install Security Policies

- **Confirmation Gate:** Interactive TTY sessions prompt `[y/N]` after printing the security summary; non-TTY invocations (including AI agents) must review `--dry-run` and pass `--yes`.
- **`min_cli_version` Gate:** Installing or updating a preset whose `meta.toml` requires a newer `manual-browser` fails with `registry_error` unless `--force` is explicitly passed (which logs a highlighted warning).
- **Static Hygiene & Prompt-Injection Lint:** Concrete secrets, cookies, JWTs, private keys, invisible/BiDi characters, byte-0 BOM (in `--strict`/`install`), and `curl|sh`/`wget|bash` pipes always fail. Prose prompt-injection phrases and instruction-bearing HTML comments fail in `--strict` and emit highlighted warnings during `preset install` for confirmation-gate review.
- **Integrity & Safe Redirects:** Enforces HTTPS (HTTP allowed only for loopback), same-origin/GitHub-origin redirects (no redirects on `POST /reports`), decoded byte caps (`64/128/16 KiB`, `256 KiB` total), and SHA-256 verification before atomic commit with `.tmp-backup-*` rollback.

---

## Related

- [CLI Reference & Error Codes](/reference/cli#site-presets-exploration) — full command syntax, env vars, and preset error codes.
- [AI Agent Workflows](/guide/ai-agents) — using `skills get preset-author` and handling `handoff_required` in agent loops.
- [Architecture & Clean CDP](/reference/architecture#site-presets-handoff-boundary-src-preset) — `src/preset/` module structure and runtime guard ordering.
