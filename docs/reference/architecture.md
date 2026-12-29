# Architecture & Clean CDP

`manual-browser` is built as a single Rust crate (`manual-browser`) with strict internal module boundaries, producing both a short-lived CLI client and a persistent session daemon in the same binary (`manual-browser` / `mb`).

<ArchifyDiagram
  name="system-architecture"
  alt="manual-browser System Architecture & Clean CDP Boundary"
  caption="End-to-end process boundaries linking the CLI client, persistent session daemon (__daemon), clean CDP gate (8 allowed domains, zero Runtime.*), local state directory, and owned Chrome tabs."
/>

---

## Client–Daemon Model (`src/daemon`)

- **Auto-Spawn & Version Lockstep:** When no live daemon is reachable for `--session`, the CLI spawns `<current_exe> __daemon --session <name>` detached and waits up to 5 seconds for IPC readiness. Every request carries `client_version`; if the running daemon's version differs, the CLI triggers a clean shutdown (preserving `target_id` and `owned_targets` in `daemon.meta.json` for externally owned Chrome) and spawns an updated daemon.
- **State Layout (`$MANUAL_BROWSER_HOME`):**
  - `sessions/<session>/daemon.sock` (macOS/Linux `0600` Unix socket) or `daemon.endpoint.json` (Windows `127.0.0.1:<port>` + 256-bit random token).
  - `sessions/<session>/daemon.meta.json` (PID, binary version, connection mode, WS URL, `owned_targets`, active `target_id`, `last_url`, pace, seed, owned Chrome PID).
  - `profiles/<name>/` (`--profile` directories) and `tmp/<session>-<uuid>/` (`--isolated` directories).
  - `screenshots/` (default output directory when `screenshot [path]` omits `[path]`).
- **Idle Shutdown:** After `MANUAL_BROWSER_IDLE_TIMEOUT_SECS` (default `1800` = 30 min), externally attached Chrome is detached cleanly while daemon-owned Chrome instances receive `Browser.close` and ephemeral `--isolated` directories are removed.

---

## Clean CDP Invariant (`src/cdp`)

Every outbound CDP call passes through `CdpClient::send()`, which enforces `validate_cdp_method()` before queuing bytes onto the WebSocket:

- **Allowed CDP domains:** `Target`, `Page`, `Accessibility`, `DOM`, `Input`, `Network`, `Emulation`, `Browser`.
- **Blocked:** Any `Runtime.*` method (`Runtime.enable`, `Runtime.evaluate`, etc.) and `Page.addScriptToEvaluateOnNewDocument` are rejected before touching the wire.
- **No Forced Focus Emulation:** `Emulation.setFocusEmulationEnabled(true)` is omitted so background/visible window state remains natural (`newWindow: true` keeps the dedicated automation window genuinely visible).
- **Best-Effort Override:** Calls `Emulation.setAutomationOverride { enabled: false }` (ignoring `-32601 Method not found`).

---

## Cross-Origin OOPIFs & Two-Stage Pre-Action Guard (`src/snapshot`)

<ArchifyDiagram
  name="oopif-pre-action-guard"
  alt="OOPIF Two-Stage Pre-Action Guard & Input Routing"
  caption="Pure-CDP drift resolution, pulsed scrolling into the viewport band, two-stage DOM.getNodeForLocation hit-testing across parent and OOPIF sessions, and top-level pointer routing."
/>

1. **Frame Session Tree:** On target attach, `manual-browser` enables `Page`, `DOM`, `Accessibility`, `Target.setDiscoverTargets`, and recursive `Target.setAutoAttach { autoAttach: true, waitForDebuggerOnStart: false, flatten: true }`. Each `iframe` target reported via `Target.attachedToTarget` gets its own `DOM.enable` and `Accessibility.enable` (never `Runtime.enable`).
2. **Coordinate Translation:** For every child frame, `DOM.getFrameOwner { frameId }` and `DOM.getBoxModel` on the parent session compute cumulative `(offset_x, offset_y)` and clipping bounds up to the top-level viewport.
3. **Two-Stage Hit-Test (`DOM.getNodeForLocation`):**
   - Stage 1 checks parent sessions at parent-relative coordinates to ensure no outer overlay covers the `<iframe>` owner element.
   - Stage 2 checks the target's owning `session_id` at frame-local coordinates to verify the target node (or descendant) receives the hit.
4. **Top-Level Input Routing:** `CdpInputDriver` dispatches pointer events to the main page session in top-level CSS viewport coordinates; Chromium's input router delivers events across OOPIF boundaries while preserving a single continuous virtual cursor.

---

## Extension Boundaries & Roadmap

Because `src/human/` depends only on the async `InputDriver` trait (`mouse_move`, `mouse_down`, `mouse_up`, `mouse_wheel`, `key_down`, `key_up`, `insert_text`, `sleep`), future additions plug in cleanly without changing kinematics or pacing logic:

- **OS-Level Input Drivers:** `CGEvent` (macOS), `SendInput` (Windows), and `uinput` (Linux) implementations of `InputDriver`.
- **MCP Server Surface:** Wrapping `SessionRuntime` / IPC commands behind a Model Context Protocol server (`manual-browser mcp`).
- **L3 Behavioral Entropy:** Higher-level session scheduling and multi-step navigation workflows built above the L1/L2 engine.
