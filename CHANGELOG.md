# Changelog

All notable changes to `manual-browser` are documented in this file.

This file is updated automatically by the release workflow when a `v*` tag is published.

[简体中文](./CHANGELOG.zh-CN.md)

## [v0.2.0] - 2026-12-30

> Introduces declarative Site Presets (`preset.toml` + `guide.md` + optional `meta.toml`) with cross-frame human handoff locks, cross-process rolling write budgets, a privacy-safe exploration & live-verification authoring pipeline, and a GitHub-backed Community Registry & `github:` direct installer CLI, alongside the Gentle Drift brand identity and bilingual engineering blog.

### Features

- **preset:** add declarative `preset.toml` schema validation, canonical URL matching, and `preset_invalid`/`preset_blocked`/`preset_rate_limited`/`handoff_required` error codes ([622e7ca](https://github.com/litingyes/manual-browser/commit/622e7ca8fa656b4d67c0aadb2be5a1288c9d5c97))
- **preset:** implement project/user preset discovery, precedence, hostname auto-matching, and hot-reload ([39e5d84](https://github.com/litingyes/manual-browser/commit/39e5d843e14dab8efbb67a879e4a166f633c9569))
- **preset:** add `flock`-locked cross-process rolling write budget and `[[action_rules]]` cooldown ledger ([062db8c](https://github.com/litingyes/manual-browser/commit/062db8cf24a310f56da7e2777f8858a028ca0c5a))
- **preset:** implement pure `PresetSessionState` policy engine and human handoff state machine ([79296f3](https://github.com/litingyes/manual-browser/commit/79296f33951fea6db28f0f19b9c7f4d9953e28aa))
- **preset:** add privacy-safe `--explore` journal recording and starter preset synthesizer (`preset draft`) ([a30b530](https://github.com/litingyes/manual-browser/commit/a30b5308ec17109fd55c050a8b47911309405b2c))
- **snapshot:** add cross-frame OOPIF handoff signal detection and focused AX collectors ([0997d80](https://github.com/litingyes/manual-browser/commit/0997d801da26b2bda1456a28f9e00bde50e0eb88))
- **daemon:** integrate Site Preset guardrails, handoff pause/resume lock, and exploration journal recorder ([571fcdc](https://github.com/litingyes/manual-browser/commit/571fcdc89297f5c892810ec8e366f237feb3cf58))
- **cli:** add `--preset`, `--explore`, core `preset` subcommands (`list`/`show`/`guide`/`init`/`validate`/`resume`/`draft`/`explore`), and embedded `preset-author` skill ([ac18a05](https://github.com/litingyes/manual-browser/commit/ac18a0577e0c6409dac814318ed966f6a0153837))
- **preset:** add `registry_error`, zero-OpenSSL `reqwest` (`rustls-tls`) + `sha2` dependencies, `meta.toml` v1 schema with 90-day staleness detection, and atomic `0600` `.source.json` provenance tracking ([3a054d7](https://github.com/litingyes/manual-browser/commit/3a054d7b518d8ce10f49ff2e5d6a2323a2976bde))
- **preset:** add privacy, secret/token, invisible/BiDi character, shell-pipe, and prompt-injection linter with report-note scrubbing ([86b0aad](https://github.com/litingyes/manual-browser/commit/86b0aade0f92adb41b3dff7002080c0e9c022118))
- **preset:** add package verifier (`verify_preset_dir`), symlink/allowlist/size-cap guards, 5-section guide checks, and live rule auditor ([572b852](https://github.com/litingyes/manual-browser/commit/572b8529edaac3f3acaa5429b06b7c6f5a0447d1))
- **preset:** upgrade explore journal v2 with sequence numbers, `Capture`/`Wait` events, landmark deltas, scroll folding, and 5-section `--with-meta` drafts ([934998b](https://github.com/litingyes/manual-browser/commit/934998bf4af8c7967de586ad3796cba1a891445a))
- **daemon:** add read-only pure-CDP AX collector, handoff-safe `preset explore capture`, `wait` signal logging, and `preset verify --live` ([f01cd70](https://github.com/litingyes/manual-browser/commit/f01cd7000724c51850fbb3cb3d32d5857f06b8b0))
- **preset:** add GitHub-backed Registry v1 client and `github:` direct installer with SHA-256 verification, `min_cli_version` gating, security lint gating, and atomic rollback ([4268c05](https://github.com/litingyes/manual-browser/commit/4268c05037ebb899403629fb65ce1c6a8d478467))
- **cli:** add `preset explore capture`, `preset verify [--live] [--strict]`, `preset search`, `preset install`, `preset update`, `preset remove`, and `preset report` with non-TTY confirmation gates ([b6523c5](https://github.com/litingyes/manual-browser/commit/b6523c51c37fe57005484765c4aecb5884e4cd31))
- **brand:** add Gentle Drift project logo, adaptive SVG/PNG brand kit assets, favicons, and docs/README branding ([e6fafb4](https://github.com/litingyes/manual-browser/commit/e6fafb4d286cee5de7fe72c24f9728206d00557b))
- **docs:** embed bilingual promo video showcase and enable Vercel `cleanUrls` ([2e75935](https://github.com/litingyes/manual-browser/commit/2e759352bbc3cb8fcd7b94c35bc713991e8600cc))
- **docs:** add bilingual blog section powered by VitePress `createContentLoader`, `BlogIndex`, and `BlogLayout` ([50eab7f](https://github.com/litingyes/manual-browser/commit/50eab7f0a38538cd240e2bc7e36ea1e6f35cc4ca))

### Bug Fixes

- **preset:** stabilize pre-creation profile scope hashing and test real `flock` contention ([6920510](https://github.com/litingyes/manual-browser/commit/69205100f2efa1d252e942d1d735b135023454f7))
- **preset:** preserve rolling ledger history across preset reloads and report the longest active retry delay ([efdf2ca](https://github.com/litingyes/manual-browser/commit/efdf2cae02f801095a6edff90eb5d449cd1ae6c8))
- **preset:** strip control characters from exploration journal `host` and `path_pattern` fields ([a4ba77b](https://github.com/litingyes/manual-browser/commit/a4ba77b7455589b6ebb8d4499d849091ec3d95ee))
- **daemon:** harden handoff gate enforcement, verified resume across live tabs, and pre-navigation URL checks ([91a2c05](https://github.com/litingyes/manual-browser/commit/91a2c0570559f1c79812aaac66e56515f0b9f650))
- **cli:** keep `status` and read-only `preset` queries strictly side-effect free without spawning Chrome or a daemon ([48d3531](https://github.com/litingyes/manual-browser/commit/48d35314f015c33451e004bb376d3610e3249e25))
- **preset:** resolve whole-branch edge cases in preset matching, policy enforcement, and handoff recovery ([9fe3aa5](https://github.com/litingyes/manual-browser/commit/9fe3aa5504e647833652e9f795d81dbdad7e8ea3))
- **blog:** widen blog index to a 2-column grid beside a sticky series rail, fix stretched card/row link overlays, clamp card descriptions cleanly, and fix `#doc-before`/`#doc-after` post header/footer selectors ([30cfdd4](https://github.com/litingyes/manual-browser/commit/30cfdd47baef717f197523eacaa97574605d7727))

### Documentation

- add `AGENTS.md` diagram freshness rule, SVG skeleton loader, and reorganized documentation navigation ([7d80240](https://github.com/litingyes/manual-browser/commit/7d80240ea97f4dcc8db291ad9f29ae9e754b0dd1))
- **preset:** add bilingual Site Presets guides, CLI reference updates, and refreshed Archify diagrams ([b7f0e56](https://github.com/litingyes/manual-browser/commit/b7f0e567642e1951937e6dff3543dd55d19709d2))
- **preset:** replace non-existent `preset status` reference with `preset show` ([0989852](https://github.com/litingyes/manual-browser/commit/0989852b3559c3bb5d2df72b20e137467bf358bd))
- **blog:** publish remaining three posts of the four-part bilingual architecture & engineering series ([2ff6617](https://github.com/litingyes/manual-browser/commit/2ff66174ae83535b4dc31800a46ae4fe55c6ad14))
- **skills:** update embedded `core` and `preset-author` skills for capture, verify, and Registry CLI workflows ([ccb6503](https://github.com/litingyes/manual-browser/commit/ccb65039e4b6186c7f7e9e60a1a41332afc57baf))
- **preset:** update bilingual guides, CLI reference, architecture docs, and refreshed Archify diagrams for authoring and Registry CLI ([647d0b4](https://github.com/litingyes/manual-browser/commit/647d0b49cbb5bcbf8841fa1f9e63ba1ff07d52ed))

### Maintenance & CI

- **docs:** remove GitHub Pages workflow and base path for Vercel hosting ([7ef7f28](https://github.com/litingyes/manual-browser/commit/7ef7f284e5fbbf7d00c4a6ea1a08837f548701ea))
- **docs:** sync `PromoVideo` showcase with global VitePress locale ([7fd5d26](https://github.com/litingyes/manual-browser/commit/7fd5d2644bc42f301fcd5aabadcae3a817a0b7b6))
- ignore local `.worktrees` directory in `.gitignore` ([39a61e3](https://github.com/litingyes/manual-browser/commit/39a61e3950c147f5cce82512259042e1e3e8abb3))
- **preset:** add mock-CDP daemon and CLI integration tests for Site Presets ([c3d07fc](https://github.com/litingyes/manual-browser/commit/c3d07fcc649c97f51585818b5224e05641fdf928))
- **preset:** verify `explicit_pace` restart persistence and replace event sleeps with polling ([e941e53](https://github.com/litingyes/manual-browser/commit/e941e53784aef4743fb046c393818ba6c00efc13))
- apply `rustfmt` formatting and resolve `clippy::bool_assert_comparison` lints ([f0a2ce5](https://github.com/litingyes/manual-browser/commit/f0a2ce5fcf42206afd591446513614252c0e47fa))

**Full Changelog**: https://github.com/litingyes/manual-browser/compare/v0.1.1...v0.2.0

## [v0.1.1] - 2026-12-29

> Live Chrome reliability patch fixing CDP discovery, OOPIF nesting, hit-test scroll offsets, occluded input recovery, navigation settle, and `screenshot --annotate`, alongside a redesigned interactive bilingual changelog and release pre-flight workflow.

### Features

- **docs:** add Chinese `CHANGELOG.zh-CN.md`, bilingual verification script, and interactive VitePress timeline changelog UI with search, category/scope filters, copy buttons, and collapsible maintenance sections ([3eb3840](https://github.com/litingyes/manual-browser/commit/3eb3840c927bbfbc516b487720a51a134fb788bb))

### Bug Fixes

- **cdp:** handle HTTP/1.1 keep-alive `Content-Length` responses during `/json/version` discovery ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **snapshot:** add per-session scroll offsets to `DOM.getNodeForLocation` hit-testing ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **snapshot:** prevent sibling cross-origin OOPIFs from nesting inside same-origin iframes ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **daemon:** activate target tabs on tab switches and screenshots, and bound CDP command timeouts ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **daemon:** recover occluded or minimized `mouseMoved` and `mouseWheel` stalls via `Page.bringToFront` ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **daemon:** settle quickly on same-document (`#hash`/SPA) and bfcache navigations ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **snapshot:** refresh live boxes, document scroll offsets, and wide-page DPR for `screenshot --annotate` ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **snapshot:** fix same-origin iframe AX lookups, empty input values, removed-node `stale_ref` checks, and `wait --text` ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **human:** move caret to end before typing in `type` and support macOS `Meta` editing commands ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **launcher:** hash overly long Unix socket paths to stay within `SUN_LEN` and avoid startup error races ([411d5bf](https://github.com/litingyes/manual-browser/commit/411d5bfc4e55c757527b9cedae009dcb448a8867))
- **npm:** read expected version from `Cargo.toml` in `test-npm-shim.mjs` instead of hardcoding `0.1.0` ([3eb3840](https://github.com/litingyes/manual-browser/commit/3eb3840c927bbfbc516b487720a51a134fb788bb))

### Documentation

- add bilingual changelog pages and 6 dual-theme Archify architecture diagrams across docs and `README` ([cd719bd](https://github.com/litingyes/manual-browser/commit/cd719bd63a852ad5f4e63bc1158d1c509c9056f6))

### Maintenance & CI

- **skills:** add workspace `releasing-manual-browser` pre-flight skill under `.agents/skills/` ([fbe6e2d](https://github.com/litingyes/manual-browser/commit/fbe6e2d5208229a9965a61b90dc6c16913dfbc02))
- **ci:** enforce bilingual changelog parity, preserve curated notes via `--prefer-existing`, and exclude `.agents/` from crate packaging checks ([3eb3840](https://github.com/litingyes/manual-browser/commit/3eb3840c927bbfbc516b487720a51a134fb788bb))
- **docs:** configure GitHub Pages deployment workflow ([461cd9d](https://github.com/litingyes/manual-browser/commit/461cd9d611c41310475153fc6bd87a81f4920431))

**Full Changelog**: https://github.com/litingyes/manual-browser/compare/v0.1.0...v0.1.1

## [v0.1.0] - 2026-12-29

> Initial release of `manual-browser`: clean zero-`Runtime` CDP client, persistent human-paced daemon, OOPIF-aware AX snapshots, CLI with embedded agent skills, and multi-platform npm/crates.io packaging.

### Features

- **npm:** add manual-browser wrapper, @manual-browser platform manifests, and sync scripts ([6c98d94](https://github.com/litingyes/manual-browser/commit/6c98d947f00350b3b78c76fc3106b80cbc2d237e))
- **cli:** implement CLI commands, doctor, embedded skills, and live Chrome smoke test ([2dece9f](https://github.com/litingyes/manual-browser/commit/2dece9fa962175268f07633955808f7dd04a9213))
- **daemon:** add persistent IPC daemon, owned-tab tracking, and session runtime ([d38ea70](https://github.com/litingyes/manual-browser/commit/d38ea70301c8ca2c09fa96e167f0848db3c6927d))
- **snapshot:** add OOPIF-aware AX snapshot, drift/occlusion guard, and offscreen annotator ([f7c48f2](https://github.com/litingyes/manual-browser/commit/f7c48f220d3b292f308122b4567cf2145aeb7c6d))
- **human:** implement L1 motor kinematics, L2 cognitive pacing, and InputDriver ([f28f689](https://github.com/litingyes/manual-browser/commit/f28f689eeac7ab40da142eaa056c7a04ea53284e))
- **cdp:** add clean zero-Runtime multiplexed CDP client and OOPIF session tree ([fd0c91a](https://github.com/litingyes/manual-browser/commit/fd0c91a9d6503e40ed0c62cd9996136864887041))
- **launcher:** add DevToolsActivePort discovery and isolated Chrome launcher ([d4052b9](https://github.com/litingyes/manual-browser/commit/d4052b96a355e05bf1cf9eacdf4ff316a722c59f))

### Bug Fixes

- avoid spawning daemon on status/close and cap scroll distance ([51f8b91](https://github.com/litingyes/manual-browser/commit/51f8b91b3b77c7ff9668488abf720cc70add203c))
- **cargo:** anchor package include patterns to repo root ([a2fb4b0](https://github.com/litingyes/manual-browser/commit/a2fb4b05591c1586d6c73ffeb91508c15b0befb9))
- **cli:** omit raw DevTools ws_path UUID from doctor JSON output ([cad3566](https://github.com/litingyes/manual-browser/commit/cad3566293658eec195c2927dd7efcf6080ff0c6))
- **daemon:** gate cold-start readiness on daemon.ready marker ([f5343a3](https://github.com/litingyes/manual-browser/commit/f5343a3281e9d652f58984969c88cd082aacd928))
- **daemon:** prevent busy respawn, use flock locking, bound IPC reads, and map TabGone ([16e351c](https://github.com/litingyes/manual-browser/commit/16e351c79b26fcc81774b7e8c807d93af9b70458))
- **snapshot:** preserve ignored AX subtrees, scroll clipped OOPIF targets, and harden nav/detach/splicing ([27c6653](https://github.com/litingyes/manual-browser/commit/27c6653439582e64c0abd5e3de3c813fe10965e4))
- **human:** guard non-finite coordinates in minimum-jerk trajectory planner ([817aa37](https://github.com/litingyes/manual-browser/commit/817aa370895dd352ef0b5fe97e04f61d78baa80d))
- **cdp:** eliminate TOCTOU shutdown deadlock race in CdpClient::send ([607d413](https://github.com/litingyes/manual-browser/commit/607d413d3020b4074fbf2e430da351e9ef4a896c))
- **launcher:** handle coarse mtime, reap failed Chrome launches, and support Windows PATH names ([5a76694](https://github.com/litingyes/manual-browser/commit/5a76694c77c27bfa2788dfe18758a3a266f01c06))
- replace let_chains in config for Rust 1.85 MSRV compatibility ([c1ae064](https://github.com/litingyes/manual-browser/commit/c1ae0644681b23a4020c31b844c7514978df9430))

### Documentation

- add bilingual VitePress documentation site and README ([a20cf5e](https://github.com/litingyes/manual-browser/commit/a20cf5e81fbc956f5cf72a8356117f906faaaaa4))

### Maintenance & CI

- make release workflow npm and crates.io publishing idempotent ([496eb3f](https://github.com/litingyes/manual-browser/commit/496eb3f93da65142868d391dc59d73ee99fe0a14))
- switch release workflow to OIDC trusted publishing and auto-update CHANGELOG ([80c0653](https://github.com/litingyes/manual-browser/commit/80c06539a1d33634c201f721556fb256fac5dee7))
- scope release workflow permissions and gate crates.io publish ([028e728](https://github.com/litingyes/manual-browser/commit/028e728002d250eb0ad9af63d2b853d061d2c876))
- add CI and multi-platform crates.io/npm release workflows ([e0b7d35](https://github.com/litingyes/manual-browser/commit/e0b7d354bef74ab341e772c3d12f15259dbcf8a4))
- initialize manual-browser crate and core domain types ([663ed0b](https://github.com/litingyes/manual-browser/commit/663ed0b67d90fe29ad1096c4777efe5bf3e6ec1f))

**Commits**: https://github.com/litingyes/manual-browser/commits/v0.1.0
