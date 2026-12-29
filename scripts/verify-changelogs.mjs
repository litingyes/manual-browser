#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";
import { parseChangelog } from "./parse-changelog.mjs";

const DATE_RE = /^\d{4}-\d{2}-\d{2}$/;

function parseArgs(argv) {
  const opts = {
    cwd: process.cwd(),
    tag: "",
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    const next = argv[i + 1];
    switch (arg) {
      case "--cwd":
        opts.cwd = next ?? "";
        i += 1;
        break;
      case "--tag":
        opts.tag = next ?? "";
        i += 1;
        break;
      default:
        throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return opts;
}

function validateFile(filePath, locale, label, errors) {
  if (!fs.existsSync(filePath)) {
    errors.push(`Missing ${label} (${filePath}).`);
    return null;
  }
  const content = fs.readFileSync(filePath, "utf8");
  const parsed = parseChangelog(content, locale);
  if (parsed.releases.length === 0) {
    errors.push(`${label} contains no release sections matching '## [vX.Y.Z] - YYYY-MM-DD'.`);
    return null;
  }
  for (const rel of parsed.releases) {
    if (!DATE_RE.test(rel.date)) {
      errors.push(`${label} release ${rel.version} has invalid date '${rel.date}' (expected YYYY-MM-DD).`);
    }
    if (rel.totalChanges < 1) {
      errors.push(`${label} release ${rel.version} contains no change items.`);
    }
  }
  return parsed;
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const cwd = path.resolve(opts.cwd);
  const enPath = path.join(cwd, "CHANGELOG.md");
  const zhPath = path.join(cwd, "CHANGELOG.zh-CN.md");
  const errors = [];

  const en = validateFile(enPath, "en", "CHANGELOG.md", errors);
  const zh = validateFile(zhPath, "zh", "CHANGELOG.zh-CN.md", errors);

  if (en && zh) {
    const enVersions = en.releases.map((r) => r.version);
    const zhVersions = zh.releases.map((r) => r.version);
    if (
      enVersions.length !== zhVersions.length ||
      enVersions.some((v, idx) => v !== zhVersions[idx])
    ) {
      errors.push(
        `Version mismatch between CHANGELOG.md [${enVersions.join(", ")}] and CHANGELOG.zh-CN.md [${zhVersions.join(", ")}].`,
      );
    }

    if (opts.tag) {
      if (en.releases[0].version !== opts.tag) {
        errors.push(
          `CHANGELOG.md latest release is ${en.releases[0].version}, expected ${opts.tag}.`,
        );
      }
      if (zh.releases[0].version !== opts.tag) {
        errors.push(
          `CHANGELOG.zh-CN.md latest release is ${zh.releases[0].version}, expected ${opts.tag}.`,
        );
      }
    }
  }

  if (errors.length > 0) {
    console.error("Bilingual changelog verification failed:");
    for (const err of errors) {
      console.error(`  - ${err}`);
    }
    process.exit(1);
  }

  const versions = en.releases.map((r) => r.version).join(", ");
  console.log(`Verified bilingual changelogs (${en.releases.length} release(s): ${versions}).`);
}

main();
