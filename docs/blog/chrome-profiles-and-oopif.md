---
title: "Real Chrome 144+, Owned-Tab Isolation, and Cross-Origin OOPIFs"
description: "How manual-browser attaches to Chrome 144+ DevToolsActivePort without touching personal tabs, coordinates daemon IPC safely, and verifies cross-origin iframe clicks with a two-stage hit-test guard."
date: "2026-12-30"
blogPost: true
seriesOrder: 4
readingTime: "9 min read"
tags:
  - Chrome 144+
  - Owned Tabs
  - OOPIF
  - Daemon IPC
sidebar: false
prev: false
next: false
pageClass: blog-post-page
head:
  - - meta
    - property: og:type
      content: article
  - - meta
    - property: article:published_time
      content: "2026-12-30"
---

# Real Chrome 144+, Owned-Tab Isolation, and Cross-Origin OOPIFs

> This is Part 4—the finale—of our series on `manual-browser`. After [motivation](/blog/why-manual-browser), [the clean CDP boundary](/blog/clean-cdp-boundary), and [the L1/L2 pacing engine](/blog/human-pacing-engine), we tackle the systems work that makes everyday local Chrome safe to automate: **Chrome 144+ remote debugging, strict owned-tab privacy, and cross-origin OOPIFs.**

## The Three Problems You Hit the Moment You Reuse Your Real Browser

Attaching to the Google Chrome already open on your laptop solves the biggest environmental tell overnight: your browser carries real history, preferences, and signed-in sessions.

It also immediately hands you three engineering headaches that disposable headless browsers hide:

1. **Chrome 144+ changed the handshake:** Enabling `chrome://inspect/#remote-debugging` exposes a WebSocket-only endpoint—HTTP `/json/version` and `/json` return `404`.
2. **Your personal tabs live in the same browser:** One sloppy `Target.getTargets` loop or aggressive `close` command could read your email tabs, hijack the wrong window, or kill your work browser.
3. **Modern sites embed cross-origin iframes (OOPIFs):** Payment widgets, auth panels, and embedded editors run in separate renderer processes with separate CDP sessions, separate scroll offsets, and clipping boundaries that naive coordinate math gets wrong.

Let's walk through how `manual-browser` handles each one.

## Connecting to Chrome 144+ & Four Mutually Exclusive Modes

When you run `manual-browser` with no connection flags, `src/launcher/active_port.rs` goes straight to the OS default Chrome User Data directory:

- **macOS:** `~/Library/Application Support/Google/Chrome/DevToolsActivePort`
- **Linux:** `$XDG_CONFIG_HOME/google-chrome/DevToolsActivePort` (fallback `~/.config/google-chrome/DevToolsActivePort`)
- **Windows:** `%LOCALAPPDATA%\Google\Chrome\User Data\DevToolsActivePort`

Instead of probing HTTP `/json/version`, `parse_devtools_active_port()` reads line 1 (`port`, rejecting `0`) and line 2 (`ws_path`, requiring a leading `/` with no whitespace) to construct `ws://127.0.0.1:<port><ws_path>`. `verify_active_port_reachable()` opens a raw TCP connection—no HTTP request sent—to confirm Chrome is listening.

Because Chrome 144+ may display a remote-debugging approval dialog, `CdpClient::connect()` (`src/cdp/transport.rs`) fires a `2 s` slow-connect callback (`DEFAULT_SLOW_CONNECT_THRESHOLD`) telling you to click **Allow** if the handshake pauses.

Two strict safety choices govern discovery:

- **Fail closed, never silently blank:** If `DevToolsActivePort` is missing or unreachable, `manual-browser` returns `chrome_remote_debugging_disabled` with setup instructions instead of quietly spawning a fresh empty browser behind your back.
- **Secret redaction in diagnostics:** `doctor --json` (`src/cli/doctor.rs`) never prints the raw `ws_path` token from `DevToolsActivePort`; it reports only `"ws_path_present": true`.

<ArchifyDiagram
  name="connection-session-lifecycle"
  alt="Connection Modes & Daemon Session Lifecycle"
  caption="Lifecycle from mutually exclusive flag validation and flock-serialized daemon cold-spawn through Chrome attach/launch, target pinning, config-drift rejection, and safe detach or cleanup."
/>

When you *do* want separation, four mutually exclusive modes cover the spectrum (mixing flags exits `2` with `invalid_args`):

| Mode | Flag | Chrome Ownership | Key Implementation Detail |
| --- | --- | --- | --- |
| Live Chrome | *(none)* | External | Reads `DevToolsActivePort` directly; opens a dedicated window |
| Persistent Profile | `--profile <name\|path>` | Daemon | `$MANUAL_BROWSER_HOME/profiles/<name>`; checks `SingletonLock`/`lockfile` via `symlink_metadata` (catches dangling symlinks on macOS/Linux) |
| Ephemeral Isolated | `--isolated` | Daemon | Temp dir under `$MANUAL_BROWSER_HOME/tmp/<session>-<uuid>`; removed on `close` |
| Explicit CDP | `--cdp <port\|url>` | External | `ws://`/`wss://` connects straight through; port or `http://` fetches `/json/version` (handles keep-alive & chunked replies) |

For daemon-launched instances (`build_chrome_args` in `src/launcher/chrome.rs`), flags stay minimal: `--remote-debugging-port=0`, `--disable-blink-features=AutomationControlled`, `--no-first-run`, and `--no-default-browser-check`—and `--enable-automation` is **never** passed.

## Daemon IPC & the Owned-Tab Privacy Boundary

Behind the CLI sits a lightweight persistent daemon (`__daemon`), one per `--session`, coordinated by `src/daemon/ipc.rs` and `src/daemon/client.rs`:

- **Serialized cold-spawn:** Concurrent CLI calls acquire `daemon.lock` via advisory `flock(2)` (never unlinking the inode or stealing a live lock) plus an in-process `tokio::sync::Mutex`, then wait on `daemon.ready` (PID liveness verified on Unix). Read-only probes (`status` and `close`) never cold-spawn a daemon.
- **Hardened local IPC:** On Unix, sockets are chmod `0600`. When a long `MANUAL_BROWSER_HOME` pushes the path past the `103`-byte `sun_path` limit, `socket_path()` hashes `(home, session)` with 64-bit FNV-1a into `$MANUAL_BROWSER_HOME/s/<hash>.sock` (or temp dir). On Windows, IPC binds `127.0.0.1:0` with a 256-bit random hex token checked via `constant_time_eq()`.
- **Version lockstep:** Every request sends `client_version`. If the running daemon is older or newer, the CLI gracefully asks it to shut down with `retain_target: true`—preserving `target_id` and `owned_targets` inside `daemon.meta.json`—and spawns the matching binary.
- **Immutable session config:** Connection mode and `--seed` lock when a session starts. Follow-up commands omit them to reuse the session; passing a *different* mode or seed exits `2` with `session_config_mismatch`.

On top of that daemon boundary sits the privacy contract for external Chrome (`src/daemon/runtime.rs`):

- **Dedicated window (`newWindow: true`):** When attaching to an external Chrome, the daemon creates its starting target with `Target.createTarget { url: "about:blank", newWindow: true }`. Your existing window stays undisturbed while the automation window remains genuinely visible.
- **Strict `owned_targets` allowlist:** Every target created by the session is recorded in `owned_targets`. `tab list`, `tab use`, and `tab close` only ever see and touch those IDs. Aiming at a personal tab returns `tab_not_owned`.
- **Strict `targetId` pinning (`tab_gone`):** If you close the agent's tab manually, the daemon refuses to silently jump into another tab. The next page command returns `tab_gone` carrying `targetId` and `lastUrl`, letting you recover deliberately with `tab new`, `tab use`, or `close`.
- **Safe disconnect:** `close` closes only `owned_targets` and never terminates your personal Chrome. Add `close --keep-tab` to detach the daemon while leaving the tab open for manual inspection.

## Cross-Origin OOPIFs: Flattened Sessions, Splicing & Coordinate Math

Once inside an owned tab, cross-origin iframes run out-of-process with their own CDP session IDs.

In `src/cdp/session.rs`, `attach_and_init_page()` turns on recursive `Target.setAutoAttach { autoAttach: true, waitForDebuggerOnStart: false, flatten: true }`. Whenever Chromium emits `Target.attachedToTarget` for an `iframe`, `init_child_iframe_session()` enables only `DOM`, `Accessibility`, and nested `Target.setAutoAttach`—again, zero `Runtime.enable`.

Two subtle details keep the unified accessibility tree and coordinate math correct (`src/snapshot/tree.rs`):

### 1. The `is_session_root` Guard

Same-origin subframes share the main page's `session_id`, whereas cross-origin OOPIFs have their own `session_id`. While splicing unmatched child OOPIFs into the snapshot tree, forgetting to check `ax_tree.is_session_root` causes a sibling cross-origin OOPIF owned by the main document to get nested *inside* an unrelated same-origin iframe. Guarding fallback splicing on `is_session_root` anchors every OOPIF under its real parent session.

### 2. Cumulative Offset & Clipping Transform

`resolve_frame_transform()` walks the frame's `owner_chain` from outermost (main page) to innermost (immediate parent):

- For each hop, it calls `DOM.getFrameOwner { frameId }` and `DOM.getBoxModel` on the parent session using the **`content` quad** (for interactive target elements themselves, it prefers the **`border` quad**).
- It accumulates `(offset_x, offset_y)` into top-level CSS viewport coordinates.
- It intersects every ancestor iframe's box into `iframe_clip` so elements scrolled out of view inside a frame are recognized as clipped instead of clicked through the frame border.

## The Two-Stage Pre-Action Guard (`src/snapshot/guard.rs`)

Even a crisp snapshot can go stale milliseconds later when a cookie banner appears, a lazy list shifts layout, or a user scrolls the page. Before *every* `@ref` interaction (`click`, `dblclick`, `hover`, `fill`, `type`), `resolve_and_guard_target()` runs a pure-CDP guard sequence:

<ArchifyDiagram
  name="oopif-pre-action-guard"
  alt="OOPIF Two-Stage Pre-Action Guard & Input Routing"
  caption="Pure-CDP drift resolution, humanized pulsed scrolling, live scroll-offset lookup, two-stage DOM.getNodeForLocation occlusion checks across parent and child sessions, and top-level input routing."
/>

1. **Liveness & generation checks:** Verify the target is not `tab_gone`, `main_nav_generation` still matches the snapshot (`stale_ref`), and the element's owning session is still attached.
2. **Fresh box & humanized scroll:** Re-query `DOM.getBoxModel` and apply `resolve_frame_transform()`. If the target is clipped outside an ancestor iframe, call `DOM.scrollIntoViewIfNeeded`. If it sits outside the vertical `[20%, 75%]` reading band, scroll toward `45%` height using `human.scroll_pulsed()` (up to `8` bursts, capped at `±600 px` per burst; if `2` consecutive bursts move `< 1 px`, fall back once to `DOM.scrollIntoViewIfNeeded`).
3. **The viewport-vs-document coordinate trap:** Here is the nastiest CDP mismatch in the codebase: **`DOM.getBoxModel` returns viewport-relative coordinates, while `DOM.getNodeForLocation` expects document-relative coordinates.** So *after* scrolling settles, the guard queries live per-session scroll offsets via `Page.getLayoutMetrics` for every ancestor parent session and the owning session, adding `(scroll_x, scroll_y)` to each hit-test lookup.
4. **Two-stage `DOM.getNodeForLocation` hit-test:** The guard samples up to `3` Gaussian points inside the safe inner `[15%, 85%]` box and checks each one in two stages:
   - **Stage 1 (`outer`):** On every ancestor parent session, confirm the hit lands on the `<iframe>` owner node (or a descendant)—catching modals or floating headers sitting *over* the frame.
   - **Stage 2 (`inner`):** On the target's owning session, confirm the hit lands on the target node or one of its descendants/shadow roots via `DOM.describeNode { depth: -1, pierce: true }`.
5. **Actionable `occluded` errors:** If all 3 sampled points are blocked, the guard stops before moving the mouse and reports whether occlusion happened at `outer` or `inner` stage, along with the obstructing element's tag, `#id`, `[role=...]`, and `aria-label`.

Once verified, `CdpInputDriver` dispatches mouse events to the **main page session** in top-level CSS viewport coordinates. Chromium's own input router delivers those events seamlessly across OOPIF boundaries while `manual-browser` preserves one continuous virtual cursor.

## Series Wrap-Up & Where Things Go From Here

Put all four pieces together and the whole architecture reads cleanly:

1. **[Motivation](/blog/why-manual-browser):** Stop layering disguises onto high-speed test runners—act manual from day one.
2. **[Clean CDP Boundary](/blog/clean-cdp-boundary):** One outbound 8-domain gate, zero `Runtime.*`, zero DOM injection, offscreen bitmap annotation.
3. **[Human Pacing Engine](/blog/human-pacing-engine):** Minimum-Jerk curves, Fitts's Law, LogNormal typing with safe typo suppression, reading dwell, and a bounded 3-state HMM.
4. **Chrome 144+, Owned Tabs & OOPIFs (this post):** Reuse your real browser safely behind strict `owned_targets` isolation and two-stage cross-frame hit-testing.

Built directly on top of these four pillars, **`manual-browser` now also ships declarative [Site Presets](/guide/site-presets)** (`preset.toml` + `guide.md`)—adding domain allowlists, cross-process rolling write budgets, cross-frame `handoff_required` pauses for sign-in/2FA/verification gates, and privacy-safe `--explore` preset drafting.

And staying honest about what is *not* built yet: because `src/human/` speaks only through `InputDriver`, future work remains focused on OS-level native input drivers (`CGEvent`, `SendInput`, `uinput`), an MCP server surface (`manual-browser mcp`), and L3 session-level behavioral entropy.

Thanks for reading through the series. Explore the docs ([Chrome Profiles & Tabs](/guide/chrome-profiles), [Site Presets](/guide/site-presets), [Architecture & Clean CDP](/reference/architecture)), try it on your own machine, and share the rough edges you hit on [GitHub](https://github.com/litingyes/manual-browser).
