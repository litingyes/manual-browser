# Agent Development Guidelines

Repository-specific rules for AI agents contributing to `manual-browser`.

## 1. Keep Architecture & Workflow Diagrams Fresh (`/archify`)

Whenever a change modifies features, CLI commands or flags, error codes, daemon/session lifecycle, Chrome connection modes, L1/L2 human pacing behavior, snapshot/OOPIF guard logic, or system architecture, **audit the freshness of all architecture and workflow diagrams before finishing**.

### Where Diagrams Live

- Committed, served artifacts live under `docs/public/diagrams/{en,zh}/` (`<slug>.html`, `<slug>-light.svg`, `<slug>-dark.svg`).
- `.archify/` is gitignored and holds local authoring candidates and finalize receipts only.

### Diagram-to-Source Mapping

| Slug | Archify Type | Source Paths to Audit | Referenced In |
| --- | --- | --- | --- |
| `system-architecture` | `architecture` | `src/cli/`, `src/daemon/`, `src/cdp/`, `src/human/`, `src/snapshot/`, `src/launcher/` | `README.md`, `docs/reference/architecture.md`, `docs/zh/reference/architecture.md` |
| `connection-session-lifecycle` | `workflow` | `src/config.rs`, `src/cli/args.rs`, `src/daemon/{client,server,ipc,runtime}.rs`, `src/launcher/` | `docs/guide/chrome-profiles.md`, `docs/zh/guide/chrome-profiles.md` |
| `human-pacing-pipeline` | `workflow` | `src/human/`, `src/daemon/runtime.rs`, `src/snapshot/guard.rs` | `docs/guide/human-pacing.md`, `docs/zh/guide/human-pacing.md` |
| `attention-hmm-lifecycle` | `lifecycle` | `src/human/{cognitive,mod}.rs`, `src/daemon/runtime.rs` | `docs/guide/human-pacing.md`, `docs/zh/guide/human-pacing.md` |
| `ai-agent-loop` | `workflow` | `src/cli/`, `src/snapshot/`, `src/daemon/runtime.rs`, `skills/core.md` | `docs/guide/ai-agents.md`, `docs/zh/guide/ai-agents.md` |
| `oopif-pre-action-guard` | `sequence` | `src/cdp/session.rs`, `src/snapshot/{tree,guard}.rs`, `src/human/cdp_driver.rs` | `docs/reference/architecture.md`, `docs/zh/reference/architecture.md` |

### When a Diagram Is Stale

If any diagram's nodes, edges, guards, labels, error paths, or source citations no longer match `src/`:

1. Use the `/archify` skill to redesign/update **both** `en` and `zh` candidates under `.archify/{en,zh}/<slug>/` with verified `src/` citations, and run `finalize` with `--repo-root . --quality showcase`.
2. Export both `light` and `dark` static SVGs via `/archify`'s `export-svg.mjs` (`<slug>-light.svg`, `<slug>-dark.svg`).
3. Copy `<slug>.html`, `<slug>-light.svg`, and `<slug>-dark.svg` into `docs/public/diagrams/{en,zh}/`.
4. Run `pnpm run docs:build` to confirm diagram metadata loading and VitePress build succeed.
