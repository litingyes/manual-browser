# Changelog

All notable changes to `manual-browser` are documented in this file.

This file is updated automatically by the release workflow when a `v*` tag is published.

[简体中文](./CHANGELOG.zh-CN.md)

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
