#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { extractReleaseBody } from "./parse-changelog.mjs";

const DEFAULT_HEADER = `# Changelog

All notable changes to \`manual-browser\` are documented in this file.

This file is updated automatically by the release workflow when a \`v*\` tag is published.
`;

const SECTION_ORDER = [
  "Breaking Changes",
  "Features",
  "Bug Fixes",
  "Documentation",
  "Maintenance & CI",
  "Other Changes",
];

const CONVENTIONAL_RE = /^(?<type>[a-zA-Z]+)(?:\((?<scope>[^)]+)\))?(?<bang>!)?:\s*(?<desc>.+)$/;

function parseArgs(argv) {
  const opts = {
    tag: "",
    from: "",
    to: "HEAD",
    date: "",
    repo: process.env.GITHUB_REPOSITORY || "litingyes/manual-browser",
    changelog: "CHANGELOG.md",
    notesFile: "",
    update: false,
    preferExisting: false,
    cwd: process.cwd(),
  };

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--update") {
      opts.update = true;
      continue;
    }
    if (arg === "--prefer-existing") {
      opts.preferExisting = true;
      continue;
    }
    const next = argv[i + 1];
    switch (arg) {
      case "--tag":
        opts.tag = next ?? "";
        i += 1;
        break;
      case "--from":
        opts.from = next ?? "";
        i += 1;
        break;
      case "--to":
        opts.to = next ?? "";
        i += 1;
        break;
      case "--date":
        opts.date = next ?? "";
        i += 1;
        break;
      case "--repo":
        opts.repo = next ?? "";
        i += 1;
        break;
      case "--changelog":
        opts.changelog = next ?? "";
        i += 1;
        break;
      case "--notes-file":
        opts.notesFile = next ?? "";
        i += 1;
        break;
      case "--cwd":
        opts.cwd = next ?? "";
        i += 1;
        break;
      default:
        throw new Error(`Unknown argument: ${arg}`);
    }
  }

  if (!opts.tag) {
    throw new Error("--tag <vX.Y.Z> is required");
  }
  return opts;
}

function git(cwd, args, { allowFailure = false } = {}) {
  try {
    return execFileSync("git", args, {
      cwd,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    }).trimEnd();
  } catch (err) {
    if (allowFailure) {
      return "";
    }
    throw err;
  }
}

function resolvePreviousTag(cwd, toRef, currentTag) {
  const candidates = [`${toRef}^`, toRef];
  for (const ref of candidates) {
    const desc = git(
      cwd,
      ["describe", "--tags", "--abbrev=0", ref, "--match", "v*", "--exclude", currentTag],
      { allowFailure: true },
    ).trim();
    if (desc) {
      return desc;
    }
  }
  return "";
}

function resolveReleaseDate(cwd, toRef, explicitDate) {
  if (explicitDate) {
    return explicitDate;
  }
  const commitDate = git(cwd, ["show", "-s", "--format=%cs", toRef], { allowFailure: true }).trim();
  if (/^\d{4}-\d{2}-\d{2}$/.test(commitDate)) {
    return commitDate;
  }
  return new Date().toISOString().slice(0, 10);
}

function collectCommits(cwd, fromRef, toRef) {
  const args = ["log", "--no-merges", "--format=%H%x1f%h%x1f%s%x1f%b%x1e"];
  if (fromRef) {
    args.push(`${fromRef}..${toRef}`);
  } else {
    args.push(toRef);
  }
  const raw = git(cwd, args);
  if (!raw.trim()) {
    return [];
  }

  const parsed = [];
  for (const record of raw.split("\x1e")) {
    const trimmed = record.replace(/^\r?\n/, "");
    if (!trimmed) {
      continue;
    }
    const [full = "", short = "", subject = "", body = ""] = trimmed.split("\x1f");
    if (!full || !subject) {
      continue;
    }
    parsed.push({
      full: full.trim(),
      short: short.trim(),
      subject: subject.trim(),
      body: body.trim(),
    });
  }

  const withoutAutomated = parsed.filter((c) => {
    const lower = c.subject.toLowerCase();
    return !lower.startsWith("docs(changelog):") && !lower.startsWith("chore(release):");
  });
  if (withoutAutomated.length > 1) {
    return withoutAutomated.filter((c) => c.subject !== "Initial commit");
  }
  return withoutAutomated;
}

function classifyCommit(commit) {
  const match = CONVENTIONAL_RE.exec(commit.subject);
  const isBreaking =
    Boolean(match?.groups?.bang) || /^BREAKING[ -]CHANGE:/m.test(commit.body);

  if (!match) {
    return {
      section: isBreaking ? "Breaking Changes" : "Other Changes",
      scope: "",
      desc: commit.subject,
    };
  }

  const type = match.groups.type.toLowerCase();
  const scope = match.groups.scope?.trim() || "";
  const desc = match.groups.desc.trim();

  if (isBreaking) {
    return { section: "Breaking Changes", scope, desc };
  }
  if (type === "feat") {
    return { section: "Features", scope, desc };
  }
  if (type === "fix") {
    return { section: "Bug Fixes", scope, desc };
  }
  if (type === "docs") {
    return { section: "Documentation", scope, desc };
  }
  if (["perf", "refactor", "ci", "build", "chore", "test"].includes(type)) {
    return { section: "Maintenance & CI", scope, desc };
  }
  return { section: "Other Changes", scope, desc };
}

function buildReleaseBody({ tag, fromRef, repo, commits }) {
  const groups = new Map(SECTION_ORDER.map((name) => [name, []]));

  for (const commit of commits) {
    const { section, scope, desc } = classifyCommit(commit);
    const link = `[${commit.short}](https://github.com/${repo}/commit/${commit.full})`;
    const line = scope ? `- **${scope}:** ${desc} (${link})` : `- ${desc} (${link})`;
    groups.get(section).push(line);
  }

  const parts = [];
  for (const section of SECTION_ORDER) {
    const items = groups.get(section);
    if (items.length === 0) {
      continue;
    }
    parts.push(`### ${section}\n\n${items.join("\n")}`);
  }

  if (parts.length === 0) {
    parts.push("- Maintenance release.");
  }

  if (fromRef) {
    parts.push(`**Full Changelog**: https://github.com/${repo}/compare/${fromRef}...${tag}`);
  } else {
    parts.push(`**Commits**: https://github.com/${repo}/commits/${tag}`);
  }

  return `${parts.join("\n\n")}\n`;
}

function escapeRegExp(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function upsertChangelog(existingContent, tag, date, body) {
  const section = `## [${tag}] - ${date}\n\n${body.trimEnd()}\n`;
  const base = existingContent.trim() ? existingContent.replace(/\r\n/g, "\n") : DEFAULT_HEADER;
  const escapedTag = escapeRegExp(tag);
  const existingRe = new RegExp(`^## \\[${escapedTag}\\][^\\n]*\\n[\\s\\S]*?(?=^## \\[|(?![\\s\\S]))`, "m");

  let next;
  if (existingRe.test(base)) {
    next = base.replace(existingRe, section);
  } else {
    const firstSectionIdx = base.search(/^## \[/m);
    if (firstSectionIdx >= 0) {
      const before = base.slice(0, firstSectionIdx).trimEnd();
      const after = base.slice(firstSectionIdx).trimStart();
      next = `${before}\n\n${section}\n${after}`;
    } else {
      next = `${base.trimEnd()}\n\n${section}`;
    }
  }

  return `${next.replace(/\n{3,}/g, "\n\n").trimEnd()}\n`;
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const cwd = path.resolve(opts.cwd);
  const changelogPath = path.resolve(cwd, opts.changelog);
  const existing = fs.existsSync(changelogPath) ? fs.readFileSync(changelogPath, "utf8") : "";

  if (opts.preferExisting) {
    const existingBody = extractReleaseBody(existing, opts.tag);
    if (existingBody) {
      const normalizedBody = `${existingBody}\n`;
      if (opts.notesFile) {
        const notesPath = path.resolve(cwd, opts.notesFile);
        fs.mkdirSync(path.dirname(notesPath), { recursive: true });
        fs.writeFileSync(notesPath, normalizedBody, "utf8");
      }
      if (opts.update) {
        console.log(`Preserving existing ${opts.tag} section in ${opts.changelog}`);
      }
      if (!opts.notesFile && !opts.update) {
        process.stdout.write(normalizedBody);
      }
      return;
    }
  }

  const fromRef = opts.from || resolvePreviousTag(cwd, opts.to, opts.tag);
  const date = resolveReleaseDate(cwd, opts.to, opts.date);
  const commits = collectCommits(cwd, fromRef, opts.to);
  const body = buildReleaseBody({ tag: opts.tag, fromRef, repo: opts.repo, commits });

  if (opts.notesFile) {
    const notesPath = path.resolve(cwd, opts.notesFile);
    fs.mkdirSync(path.dirname(notesPath), { recursive: true });
    fs.writeFileSync(notesPath, body, "utf8");
  }

  if (opts.update) {
    const updated = upsertChangelog(existing, opts.tag, date, body);
    fs.writeFileSync(changelogPath, updated, "utf8");
  }

  if (!opts.notesFile && !opts.update) {
    process.stdout.write(`## [${opts.tag}] - ${date}\n\n${body}`);
  }
}

main();
