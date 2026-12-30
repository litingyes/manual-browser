---
description: Process architecture, client-daemon IPC lifecycle, clean zero-Runtime CDP gate, OOPIF two-stage pre-action guard, and extension boundaries.
---

# Architecture & Clean CDP

`manual-browser` is built as a single Rust crate (`manual-browser`) with strict internal module boundaries, producing both a short-lived CLI client and a persistent session daemon in the same binary (`manual-browser` / `mb`).

<ArchifyDiagram
  name="system-architecture"
  alt="manual-browser System Architecture & Clean CDP Boundary"
  caption="End-to-end process boundaries linking the CLI client, persistent session daemon (__daemon), declarative Site Preset & Handoff boundary (src/preset), clean CDP gate (8 allowed domains, zero Runtime.*), local state directory, and owned Chrome tabs."
  eager
/>

---

## Client–Daemon Model (`src/daemon`)

- **Auto-Spawn, Readiness Gate & Version Lockstep:** When no live daemon is reachable for `--session`, the CLI acquires `daemon.lock` (advisory `flock`), spawns `<current_exe> __daemon --session <name>` detached, and waits up to 5 seconds for IPC readiness gated on `daemon.ready`. Read-only lifecycle probes (`status` and `close`) never cold-spawn a daemon. Every request carries `client_version`; if the running daemon's version differs, the CLI triggers a clean shutdown (preserving `target_id` and `owned_targets` in `daemon.meta.json` for externally owned Chrome) and spawns an updated daemon.
- **State Layout (`$MANUAL_BROWSER_HOME`):**
  - `sessions/<session>/daemon.sock` (macOS/Linux `0600` Unix socket; automatically hashes to `$MANUAL_BROWSER_HOME/s/<hash>.sock` or temp dir when the path exceeds `SUN_LEN`) or `daemon.endpoint.json` (Windows `127.0.0.1:<port>` + 256-bit random token).
  - `sessions/<session>/daemon.lock` and `sessions/<session>/daemon.ready` (cold-start coordination).
  - `sessions/<session>/daemon.meta.json` (PID, binary version, connection mode, WS URL, `window_id`, `owned_targets`, active `target_id`, `last_url`, pace, `explicit_pace`, seed, owned Chrome PID, preset binding, `handoff_pending`, and `exploring` state).
  - `state/external-windows.json` (and `state/external-windows.lock`; maps `sha256(ws_url)` to the single shared dedicated window anchor targets for external Chrome, never storing raw `ws_url` secrets).
  - `presets/<name>/` (user-global site presets shadowed by `<repo>/.manual-browser/presets/<name>/`).
  - `state/presets/<name>--<scope-hash>.json` (and `.lock` for cross-process rolling write/cooldown ledgers; skipped for `--isolated` and `persist_windows = false`).
  - `explore/<session>.jsonl` (privacy-safe exploration journal with `0700` dir / `0600` file permissions on Unix).
  - `profiles/<name>/` (`--profile` directories) and `tmp/<session>-<uuid>/` (`--isolated` directories).
  - `screenshots/` (default output directory when `screenshot [path]` omits `[path]`).
- **Navigation Settle & Idle Shutdown:** Navigation settles promptly on same-document (`#hash`/SPA) and bfcache navigations as well as full page loads. After `MANUAL_BROWSER_IDLE_TIMEOUT_SECS` (default `1800` = 30 min), externally attached Chrome is detached cleanly while daemon-owned Chrome instances receive `Browser.close` and ephemeral `--isolated` directories are removed.

---

## Site Presets & Handoff Boundary (`src/preset`)

`src/preset/` isolates declarative site-preset parsing, access matching, rolling budget persistence, and exploration synthesis from daemon transport logic:

- **`schema.rs` & `matcher.rs`:** Validates `preset.toml` (`deny_unknown_fields`, slug IDs, size-limited regexes) and canonicalizes HTTP(S) URLs and host patterns (`*.example.com` subdomain-only).
- **`loader.rs`:** Discovers project-over-user presets (never falling back to user on a broken project preset), skips unrelated broken presets during auto-match with `preset_invalid_skipped` warnings, and performs fail-closed `(mtime, len)` hot-reload.
- **`ledger.rs`:** Persists 24-hour-pruned rolling write and cooldown timestamps under `$MANUAL_BROWSER_HOME/state/presets/<name>--<scope-hash>.json` using advisory locking (`flock` on Unix) and atomic `0600` writes. `--isolated` and `persist_windows = false` stay purely in memory.
- **`policy.rs`:** Pure synchronous `PresetSessionState` engine evaluating `allow_domains`, `deny_urls`, `handoff_urls`, cross-frame AX text signals, `[[action_rules]]`, and session/rolling caps. `SessionRuntime::handle_request()` enforces the handoff gate *before* mutating `exploring`, `explicit_pace`, preset bindings, or `daemon.meta.json`.
- **`explore.rs` & `draft.rs`:** Append-only sanitized JSONL v2 exploration recording (query/fragment/ID redaction, `Cf`/BiDi & secret scrubbing, monotonic `seq`, post-action route deltas, `Capture` and `Wait` events, timeline scroll folding) plus 5-section `preset init` and `preset draft` synthesis with optional `meta.toml`.
- **`meta.rs`, `lint.rs`, `verify.rs` & `registry.rs`:** Optional `meta.toml` + `.source.json` provenance (`ipc::write_json_atomic`), privacy/secret/invisible-char/prompt-injection linter, symlink-safe static package verifier + read-only live rule auditor (`collect_live_page_audit_snapshot` using pure `Page.getFrameTree` + `Accessibility.getFullAXTree`), and pure-Rust TLS (`reqwest` `rustls-tls` + `sha2`) GitHub-backed Registry v1 / `github:` installer.

---

## Clean CDP Invariant (`src/cdp`)

Every outbound CDP call passes through `CdpClient::send()`, which enforces `validate_cdp_method()` before queuing bytes onto the WebSocket:

- **Allowed CDP domains:** `Target`, `Page`, `Accessibility`, `DOM`, `Input`, `Network`, `Emulation`, `Browser`.
- **Blocked:** Any `Runtime.*` method (`Runtime.enable`, `Runtime.evaluate`, etc.) and `Page.addScriptToEvaluateOnNewDocument` are rejected before touching the wire.
- **No Forced Focus Emulation:** `Emulation.setFocusEmulationEnabled(true)` is omitted so background/visible window state remains natural (a single shared dedicated window keeps automation tabs visible without touching personal windows).
- **Best-Effort Override:** Calls `Emulation.setAutomationOverride { enabled: false }` (ignoring `-32601 Method not found`).

---

## Cross-Origin OOPIFs & Two-Stage Pre-Action Guard (`src/snapshot`)

<ArchifyDiagram
  name="oopif-pre-action-guard"
  alt="OOPIF Two-Stage Pre-Action Guard & Input Routing"
  caption="Pure-CDP drift resolution, pulsed scrolling into the viewport band, two-stage DOM.getNodeForLocation hit-testing across parent and OOPIF sessions, and top-level pointer routing."
/>

1. **Frame Session Tree:** On target attach, `manual-browser` enables `Page`, `DOM`, `Accessibility`, `Target.setDiscoverTargets`, and recursive `Target.setAutoAttach { autoAttach: true, waitForDebuggerOnStart: false, flatten: true }`. Each `iframe` target reported via `Target.attachedToTarget` gets its own `DOM.enable` and `Accessibility.enable` (never `Runtime.enable`). Sibling cross-origin OOPIFs are anchored directly rather than incorrectly nested inside same-origin iframes.
2. **Coordinate Translation:** For every child frame, `DOM.getFrameOwner { frameId }` and `DOM.getBoxModel` on the parent session compute cumulative `(offset_x, offset_y)` and clipping bounds up to the top-level viewport.
3. **Two-Stage Hit-Test (`DOM.getNodeForLocation`):**
   - Stage 1 checks parent sessions at parent-relative coordinates (incorporating per-session scroll offsets) to ensure no outer overlay covers the `<iframe>` owner element.
   - Stage 2 checks the target's owning `session_id` at frame-local coordinates (incorporating per-session scroll offsets) to verify the target node (or descendant) receives the hit.
4. **Top-Level Input Routing & Stall-Only Wake:** `CdpInputDriver` dispatches pointer events to the main page session in top-level CSS viewport coordinates; Chromium's input router delivers events across OOPIF boundaries while preserving a single continuous virtual cursor. `screenshot`, `tab new`, and `tab use` avoid upfront focus stealing (use `--focus` to opt in). If `screenshot`, `mouseMoved`, or `mouseWheel` genuinely stalls on an occluded or minimized window, recovery issues `Page.bringToFront` **at most once** per command and retries once before surfacing `connect_timeout`.

---

## Extension Boundaries & Roadmap

Because `src/human/` depends only on the async `InputDriver` trait (`mouse_move`, `mouse_down`, `mouse_up`, `mouse_wheel`, `key_down`, `key_up`, `insert_text`, `sleep`), future additions plug in cleanly without changing kinematics or pacing logic:

- **OS-Level Input Drivers:** `CGEvent` (macOS), `SendInput` (Windows), and `uinput` (Linux) implementations of `InputDriver`.
- **MCP Server Surface:** Wrapping `SessionRuntime` / IPC commands behind a Model Context Protocol server (`manual-browser mcp`).
- **L3 Behavioral Entropy:** Higher-level session scheduling and multi-step navigation workflows built above the L1/L2 engine.

---

## Related

- [Chrome Profiles & Tabs](/guide/chrome-profiles) — connection modes and owned-tab isolation rules.
- [Site Presets](/guide/site-presets) — declarative `preset.toml` schema, rolling budgets, handoff gating, and exploration drafting.
- [Human Pacing Engine](/guide/human-pacing) — L1 kinematics and L2 cognitive pacing inside `src/human/`.
- [AI Agent Workflows](/guide/ai-agents) — using snapshots, OOPIFs, and error recovery from an agent loop.
