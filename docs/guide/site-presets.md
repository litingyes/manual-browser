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
└── guide.md      # Concise site playbook read via `manual-browser preset guide <name>`
```

`guide.md` is optional for schema validity, though `preset validate` emits a warning when it is missing.

---

## Discovery, Precedence & Binding

`manual-browser` discovers presets from two roots:

1. **Project root:** `<repo>/.manual-browser/presets/<name>/` (walks upward from the current working directory, excluding `$MANUAL_BROWSER_HOME/presets`)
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
- Only **inspection** (`snapshot`, `get`, `screenshot`, `status`, `tab list`, `preset status`, `preset explore status`), **cleanup** (`close`), and **`manual-browser preset resume`** remain allowed.
- After the user completes the step in Chrome directly, run `manual-browser preset resume`. The daemon re-scans **every live owned tab** (main URL strictly; subframe URLs and AX texts non-strictly) and clears the pause only when all owned tabs are clear.

---

## Authoring Workflow: `--explore` → `preset draft` → `preset validate`

Use the built-in privacy-safe exploration recorder to bootstrap presets from real workflows on authorized sites:

```bash
# 1. Load the embedded authoring skill for agents (optional)
manual-browser skills get preset-author

# 2. Explore with recording enabled (defaults pace to `careful` unless --pace is passed)
manual-browser --explore open https://app.example.com
manual-browser snapshot -i
manual-browser click @e1
manual-browser preset explore status

# Or toggle recording on an already-running session
manual-browser preset explore start --fresh
manual-browser preset explore stop

# 3. Review the sanitized summary
manual-browser preset explore summary

# 4. Synthesize a starter preset into project (.manual-browser/presets/) or user root
manual-browser preset draft example-app --project

# 5. Refine preset.toml and guide.md, then validate and inspect
manual-browser preset validate example-app
manual-browser preset show example-app
manual-browser preset list
```

To start from a blank template without an exploration journal, run:

```bash
manual-browser preset init example-app --domain app.example.com --project
```

### Privacy Guarantees of Exploration Journals

Exploration journals are written to `$MANUAL_BROWSER_HOME/explore/<session>.jsonl` (`0700` directory, `0600` file on Unix):

- Strips all `?query` strings and `#fragment` payloads.
- Replaces UUIDs, pure numeric path segments, and `>= 16`-character hex/token segments with `*`.
- Truncates titles, AX labels, and signal strings to `120` characters and strips control characters.
- Never records typed form values (`fill`/`type`), `get value` outputs, cookies, or authentication headers.

---

## Related

- [CLI Reference & Error Codes](/reference/cli#site-presets-exploration) — full command syntax, env vars, and preset error codes.
- [AI Agent Workflows](/guide/ai-agents) — using `skills get preset-author` and handling `handoff_required` in agent loops.
- [Architecture & Clean CDP](/reference/architecture#site-presets-handoff-boundary-src-preset) — `src/preset/` module structure and runtime guard ordering.
