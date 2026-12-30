---
title: "Why I Built manual-browser: When AI Agents Hit Bot Detection"
description: "Why mainstream browser automation makes legitimate local AI agent workflows look like malicious scripts—and why building a tool that acts manual first beats fragile patches."
date: "2026-12-30"
blogPost: true
seriesOrder: 1
readingTime: "6 min read"
tags:
  - AI Agents
  - Browser Automation
  - Clean CDP
  - Human Pacing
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

# Why I Built manual-browser: When AI Agents Hit Bot Detection

> This is Part 1 of a four-part series on `manual-browser`. Before diving into equations, protocol gates, and Rust internals, I want to start with the real reason this repo exists: **why letting an AI agent drive your own browser keeps turning normal workflows into bot-detection headaches.**

## The Awkward Paradox

Over the past year, delegating browser chores to AI agents has become completely ordinary: gathering notes across web apps, filling repetitive internal forms, or walking through the same dashboard flow you already click through every day.

The intent could not be more mundane. It is **my computer, my Chrome, my own signed-in account**. I just want an agent to take the tedious steps off my plate.

Then you actually run it—and two seconds after the page loads, you hit a verification challenge. A few clicks later, the site flags "unusual activity" or forces a logout. You were not scraping aggressively or trying to abuse anything, yet to the site's risk engine, the session looked indistinguishable from a hostile bot.

If you step back for a minute, the risk engine is not even being irrational. **The automation tools we hand to agents simply perform normal tasks like scripts.**

## Why Conventional Browser Tools Look Robotic Immediately

Most agent browser wrappers today sit directly on top of Playwright, Puppeteer, or WebDriver. Those are remarkable pieces of engineering for **end-to-end testing and high-throughput scraping**. Their design goals are speed, determinism, parallel isolation, and easy assertions—not acting like a human using Chrome.

When pointed at sites with anti-bot checks, their mechanical tells tend to leak from three layers at once:

### 1. Environment: Born Looking Like Automation

Many setups spin up a brand-new blank profile, launch headless, or pass automation flags like `--enable-automation`. A real person's browser carries history, preferences, and an established signed-in session. A freshly hatched, zero-history instance waving an automation flag starts in a low-trust bucket before it clicks a single button.

### 2. Protocol and Page: Leaving Fingerprints Just by Looking

This layer is the easiest to overlook. Out of the box, many automation libraries enable `Runtime.enable` to run JavaScript, or use `Page.addScriptToEvaluateOnNewDocument` to inject helper code before the page loads. To help vision models pick targets, some agent stacks even inject colored badge overlays and bounding boxes straight into the live DOM.

That makes prototyping convenient, but it also advertises active debugger instrumentation and page mutation before the user workflow even begins.

### 3. Interaction: Impossible Physics

Even when the environment looks ordinary, actual input gives the game away almost instantly:

- **Teleporting cursors:** Pointer events fire with no prior path, effectively jumping straight to the target coordinates from `(0, 0)` or nowhere at all.
- **Dead-center precision:** Ten out of ten clicks land squarely at `50% × 50%` of the button's width and height with zero spread.
- **Metronome typing:** Every keystroke shares nearly the same timing—no speedup on familiar bigrams, no hesitation around capitals or punctuation, no typos.
- **Zero-millisecond reactions:** The instant navigation resolves, the next click fires—as if nobody ever glanced at the heading or read the page before deciding what to do.

A detection model rarely needs a single smoking gun. Stack all three layers together and the session stands out effortlessly.

## Why Stealth Plugins and Random `sleep` Fall Short

When teams hit this wall, the reflex is usually to stack a stealth plugin on top of Puppeteer and sprinkle `sleep(random(500, 2000))` between calls.

Both help briefly, and both hit a ceiling quickly:

- **Stealth plugins are an endless cat-and-mouse game.** Overriding JavaScript properties in-page only holds until the next browser release or detection signal—and poorly matched patches can turn into anomalies of their own.
- **Uniform random sleeps just create a slower robot.** Human timing is not flat noise. Hand movements accelerate and decelerate smoothly, occasionally overshoot long distances, and settle back onto the target. Typing speeds up on common bigrams and pauses around shifts or punctuation. Reading dwell scales with how much text is on screen. A random timer around teleporting center-clicks still looks synthetic.

If the foundation is still "run a test harness as fast as possible, then tape disguises on the outside," you spend forever chasing leaks.

## A Different Starting Point: Act Manual First

When building `manual-browser` (short alias `mb`), I flipped the premise: **instead of bolting disguises onto a high-speed script runner, make human-like operation the structural default from day one.**

The architecture rests on three pillars:

<ArchifyDiagram
  name="system-architecture"
  alt="manual-browser System Architecture & Clean CDP Boundary"
  caption="Process boundaries linking the CLI client, persistent session daemon (__daemon), clean CDP gate (8 allowed domains, zero Runtime.*), and strictly isolated owned Chrome tabs."
/>

### 1. Real Local Chrome, Strictly Owned Tabs

By default, `manual-browser` attaches to your running Google Chrome via Chrome 144+ `chrome://inspect/#remote-debugging` (`DevToolsActivePort`) instead of spawning a disposable blank browser. Your everyday signed-in environment stays right where it is.

Privacy stays strict too: attaching opens a dedicated window (`newWindow: true`) so the page is genuinely visible without forced focus emulation, and the daemon only tracks and touches targets it created (`owned_targets`). Your personal tabs are never exposed or touched. When a job does call for separation, you can switch cleanly to `--profile <name>`, `--isolated`, or `--cdp`.

### 2. Clean CDP: Zero `Runtime.enable`, Zero Injection

Every outbound CDP call passes through a single validation gate allowing only eight domains: `Target`, `Page`, `Accessibility`, `DOM`, `Input`, `Network`, `Emulation`, and `Browser`. Any `Runtime.*` method (`Runtime.enable`, `Runtime.evaluate`, and friends) or `Page.addScriptToEvaluateOnNewDocument` is blocked before it ever hits the wire.

If we refuse to run JS or mutate the DOM, how does an agent see the page? Through the **accessibility tree and offscreen rendering**:

- `snapshot -i --delta` extracts compact, cross-frame `@eN` references from the accessibility tree (including cross-origin OOPIFs) and emits line diffs to keep agent context small.
- When visual grounding helps, `screenshot --annotate` captures a raw PNG and draws `@eN` boxes and labels **offscreen in a Rust memory buffer**—never injecting a single CSS rule or DOM node into the target page.

### 3. L1 Kinematics and L2 Cognitive Pacing by Default

`manual-browser` draws a hard line between reading and acting. Read commands (`snapshot`, `get`, `screenshot`, `status`) return with zero artificial delay so the agent never wastes time waiting to observe. Write commands (`open`, `click`, `fill`, `type`, `scroll`) always flow through the daemon's stateful L1/L2 pacing engine:

- **L1 motor kinematics:** The daemon keeps a persistent virtual cursor initialized inside `[20%, 80%]` of the viewport so moves never teleport from `(0, 0)`. Paths follow fifth-order Minimum-Jerk trajectories timed by Fitts's Law, with occasional overshoot and correction on moves over `180 px`. Click points sample from a 2D truncated Gaussian clamped to `[15%, 85%]` of the visible box, with separate `mousedown` and `mouseup` holds. Typing follows a LogNormal cadence with adjacent-key QWERTY typo correction (automatically suppressed on `password`, `number`, `email`, `url`, `tel`, and `date` inputs) and chunked `Input.insertText` bursts for CJK/non-ASCII text. Wheel scrolling runs in pulsed bursts with occasional small reverse corrections on longer scrolls.
- **L2 cognitive pacing:** After navigation, the engine counts readable words directly from the accessibility tree to compute a bounded reading dwell. Long moves before clicks can include a brief visual glance and hesitation pause, and a 3-state attention HMM (`Focused`, `Browsing`, `Idle`) modulates tempo across the session without letting consecutive calls stall forever.

Pacing ships on by default (`--pace` offers `brisk`, `natural`, and `careful`) with **no CLI flag to bypass it on write commands**. For deterministic tests, pass `--seed <u64>` when starting a session.

## Honest Boundaries: What It Is (and Isn't)

I want to be straightforward about what `manual-browser` is—and **I am not claiming it makes automation "100% undetectable."**

Modern risk control is multi-dimensional. Protocol hygiene and mouse/keyboard physics are only one slice of the picture. IP reputation, account history, request volume, and explicit verification challenges all sit well outside a pacing engine.

So here are the clear boundaries:

- **It is not a CAPTCHA solver or access-control bypass.** When a site asks for login, 2FA, or a human verification challenge, the right move is to stop and hand control back to the human—never to bypass or brute-force past it.
- **Its goal is avoiding self-inflicted mechanical tells.** It aims to give user-authorized local agents a clean, human-paced interaction baseline—not a promise to defeat every server-side defense.
- **Several deeper layers remain on the roadmap.** Because `src/human/` depends only on an abstract `InputDriver` trait, future directions include OS-level native input drivers (`CGEvent` on macOS, `SendInput` on Windows, `uinput` on Linux), an MCP server surface (`manual-browser mcp`), and L3 session-level behavioral entropy. None of those are claimed as shipped today.

## What's Next in This Series

Part 1 stayed high-level on purpose. The next three posts unpack each pillar with concrete architecture notes and tradeoffs:

- **Part 2:** [The Clean CDP Boundary](/blog/clean-cdp-boundary) — why we refuse `Runtime.enable` and script injection, and how offscreen `@eN` annotation works.
- **Part 3:** [Modeling a Human Hand and Mind](/blog/human-pacing-engine) — Minimum-Jerk trajectories, Fitts's Law, LogNormal typing, and the 3-state attention HMM.
- **Part 4:** [Real Chrome 144+, Owned-Tab Isolation, and Cross-Origin OOPIFs](/blog/chrome-profiles-and-oopif) — reusing your login state safely and verifying targets across frames.

If you want to try it locally right now:

```bash
npm install -g manual-browser
# or via Cargo
cargo install manual-browser
```

Start with [Getting Started](/guide/getting-started) to run your first loop (add `--isolated` if you want to skip toggling remote debugging first), dig into [Architecture & Clean CDP](/reference/architecture) for the full design boundaries, or browse the source on [GitHub](https://github.com/litingyes/manual-browser).

If you have hit frustrating false-positive bot checks while running legitimate AI agent workflows, open an issue or drop a note—those real-world stories will shape the rest of this series.
