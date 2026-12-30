---
layout: home

hero:
  name: manual-browser
  text: Browser automation that acts manual.
  tagline: Human-paced CLI for AI agents on your local Chrome.
  image:
    light: /logo-light.svg
    dark: /logo-dark.svg
    alt: manual-browser
  actions:
    - theme: brand
      text: Get Started
      link: /guide/getting-started
    - theme: alt
      text: CLI Reference
      link: /reference/cli
    - theme: alt
      text: GitHub
      link: https://github.com/litingyes/manual-browser

features:
  - title: Clean Local Chrome
    details: Attaches to your running Chrome via Chrome 144+ DevToolsActivePort or launches isolated profiles. Operates strictly on owned targets using pure CDP with zero Runtime.enable or page script injection.
  - title: L1 & L2 Human Pacing
    details: Persistent daemon keeps a continuous virtual cursor, Minimum-Jerk trajectories, Fitts's Law timings, LogNormal typing with QWERTY typos, pulsed wheel scrolling, reading dwell, and a 3-state attention HMM.
  - title: Agent-First Snapshots
    details: Compact @eN accessibility trees across main frames and cross-origin OOPIFs, --delta diffs, pure-CDP drift and occlusion checks, offscreen PNG annotations, --json envelopes, and embedded skills.
---

## See It Act Manual {#demo}

<PromoVideo />

## Install in Seconds

::: code-group

```bash [npm]
npm install -g manual-browser
```

```bash [cargo]
cargo install manual-browser
```

:::

Both `manual-browser` and the short alias `mb` are installed.

## First Agent Loop

```bash
# 1. Check local Chrome & remote debugging readiness
manual-browser doctor

# 2. Open a page (or add --isolated for a clean ephemeral browser)
manual-browser open https://example.com

# 3. Inspect interactive elements
manual-browser snapshot -i

# 4. Interact with human-paced cursor & typing
manual-browser click @e1
manual-browser snapshot -i --delta

# 5. Clean up owned tabs & session daemon
manual-browser close
```
