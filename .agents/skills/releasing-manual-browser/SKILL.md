---
name: releasing-manual-browser
description: Use when preparing, tagging, or publishing a new version of manual-browser, bumping Cargo or npm versions, or updating bilingual EN/ZH changelogs before a release
---

# Releasing manual-browser

Pre-flight checklist before tagging `vX.Y.Z`. Pushing a `v*` tag triggers `.github/workflows/release.yml`, which builds 5 targets, publishes npm and crates.io via OIDC trusted publishing, and creates the GitHub Release (VitePress docs deploy to `https://manual-browser.litingyes.dev` on Cloudflare Workers via `pnpm run docs:build && npx wrangler deploy`, while `vercel.json` redirects `vercel.app` traffic).

## Pre-flight Checklist

1. **Verify branch, cleanliness, and semver scope**
   - Confirm you are on `release`, clean (`git status`), and synced with `origin/release` (`git pull --ff-only origin release`).
   - Review full commit messages **and bodies** since the previous tag:
     ```bash
     git log "$(git describe --tags --abbrev=0)"..HEAD --format="%H %h %cs%n%s%n%b---"
     ```
   - Pick the semver bump (`patch` for fixes, `minor` for features, `major` for breaking changes) from actual changes, not urgency.

2. **Bump Cargo, lockfile, and all 6 npm manifests**
   - Edit `[package] version` in `Cargo.toml` to `X.Y.Z`.
   - Refresh `Cargo.lock` so CI's `--locked` commands pass:
     ```bash
     cargo update -p manual-browser --offline
     ```
   - Sync `packages/npm/manual-browser/package.json` and all 5 `@manual-browser/*` platform manifests:
     ```bash
     pnpm run sync:npm
     ```

3. **Curate BOTH changelogs (`CHANGELOG.md` and `CHANGELOG.zh-CN.md`)**
   - Prepend matching `## [vX.Y.Z] - YYYY-MM-DD` sections at the top of both files.
   - Include a 1-sentence summary blockquote (`> ...`), categorized bullets (`### Features`/`### 新功能`, `### Bug Fixes`/`### 问题修复`, etc.) with module scopes and commit links, plus the compare URL (`**Full Changelog**: ...` / `**完整变更对比**：...`).
   - Expand multi-fix commit bodies manually; do not rely solely on `generate-changelog.mjs --update`, which only reads commit subjects.
   - `.github/workflows/release.yml` runs `generate-changelog.mjs --prefer-existing`, so your curated `CHANGELOG.md` section becomes the GitHub Release notes verbatim.

4. **Check user-facing docs, diagrams, and embedded CLI skill**
   - If CLI commands, flags, defaults, or error codes changed, update `README.md`, `docs/`, and `skills/core.md`.
   - Audit architecture and workflow diagram freshness per root `AGENTS.md`, and regenerate any stale bilingual diagrams with `/archify`.
   - Keep workspace agent skills under `.agents/skills/`, never `skills/` (`Cargo.toml` packages `skills/**` into the published crate).

5. **Run all CI-parity gates locally**
   ```bash
   cargo fmt --check \
     && cargo clippy --all-targets -- -D warnings \
     && cargo test --locked \
     && cargo build --locked --bin manual-browser \
     && pnpm run test:npm \
     && pnpm run check:npm \
     && pnpm run test:changelog \
     && node scripts/verify-changelogs.mjs --tag vX.Y.Z \
     && pnpm run docs:build
   ```
   Also confirm both hygiene checks return empty output:
   ```bash
   cargo package --locked --list | grep -E '^(docs/|packages/|node_modules/|\.github/|\.superpowers/|\.agents/)' || true
   git ls-files | grep -i superpowers || true
   ```

6. **Commit, push branch, tag, and push tag**
   ```bash
   git add Cargo.toml Cargo.lock packages/npm CHANGELOG.md CHANGELOG.zh-CN.md
   git commit -m "chore(release): prepare vX.Y.Z"
   git push origin release
   git tag vX.Y.Z
   git push origin vX.Y.Z
   ```
   Use the `chore(release):` prefix so `generate-changelog.mjs` filters it out. Verify CI starts with `gh run list --workflow=release.yml -L 3`.

## Common Mistakes & Red Flags

| Mistake / Rationalization | Reality & Fix |
|---|---|
| "Just run `generate-changelog.mjs --update` to save time" | Drops multi-fix commit bodies and skips `CHANGELOG.zh-CN.md`. Curate both files manually. |
| "Skip `Cargo.lock` because it's a tiny version bump" | `release.yml` runs `--locked` for test, package, build, and publish — it fails immediately. |
| "Only bump `packages/npm/manual-browser/package.json`" | Leaves 5 platform packages and `optionalDependencies` out of sync. Always run `pnpm run sync:npm`. |
| "Push tag before pushing `release` branch" | Always push `origin release` first so `release.yml` sees the commit on `release` (and deploy updated docs to Cloudflare Workers via `npx wrangler deploy`). |
| "Skip `skills/core.md` / `docs:build` for a bugfix" | Verify CLI flags/error codes didn't drift and run `pnpm run docs:build` because `CHANGELOG*.md` drives the VitePress data loader. |
| "Put project agent skills in `skills/`" | `skills/**` is embedded into the Rust crate. Put agent skills in `.agents/skills/`. |
| "Skip local gates because CI will catch errors" | Tagging a broken commit burns a release run and requires moving/re-cutting tags. |
