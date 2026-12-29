import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const GENERATOR = path.join(__dirname, "generate-changelog.mjs");

function run(cmd, args, cwd, env = {}) {
  return execFileSync(cmd, args, {
    cwd,
    encoding: "utf8",
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: "Test User",
      GIT_AUTHOR_EMAIL: "test@example.com",
      GIT_COMMITTER_NAME: "Test User",
      GIT_COMMITTER_EMAIL: "test@example.com",
      ...env,
    },
  });
}

function commitFile(dir, file, content, message, dateIso) {
  fs.writeFileSync(path.join(dir, file), content, "utf8");
  run("git", ["add", file], dir);
  run(
    "git",
    ["commit", "-m", message],
    dir,
    {
      GIT_AUTHOR_DATE: dateIso,
      GIT_COMMITTER_DATE: dateIso,
    },
  );
  return run("git", ["rev-parse", "HEAD"], dir).trim();
}

const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "mb-changelog-test-"));
try {
  run("git", ["init", "-b", "release"], tmpDir);
  commitFile(tmpDir, "README.md", "# manual-browser\n", "Initial commit", "2026-12-01T10:00:00Z");
  commitFile(tmpDir, "a.txt", "1", "feat(cdp): add clean client", "2026-12-02T10:00:00Z");
  commitFile(tmpDir, "b.txt", "2", "fix(daemon): guard cold start lock", "2026-12-03T10:00:00Z");
  commitFile(tmpDir, "c.txt", "3", "docs: add bilingual guide", "2026-12-04T10:00:00Z");
  commitFile(tmpDir, "d.txt", "4", "ci: wire release workflow", "2026-12-05T10:00:00Z");
  commitFile(tmpDir, "e.txt", "5", "feat(cli)!: rename legacy flag", "2026-12-06T10:00:00Z");
  commitFile(tmpDir, "f.txt", "6", "Misc housekeeping update", "2026-12-07T10:00:00Z");
  commitFile(
    tmpDir,
    "CHANGELOG.md",
    "# Changelog\n",
    "docs(changelog): update CHANGELOG.md for v0.0.0 [skip ci]",
    "2026-12-08T10:00:00Z",
  );
  const v010Sha = run("git", ["rev-parse", "HEAD"], tmpDir).trim();

  // First release: no previous tag.
  run(
    process.execPath,
    [
      GENERATOR,
      "--cwd",
      tmpDir,
      "--tag",
      "v0.1.0",
      "--to",
      v010Sha,
      "--repo",
      "litingyes/manual-browser",
      "--notes-file",
      "notes-010.md",
      "--update",
    ],
    tmpDir,
  );

  const notes010 = fs.readFileSync(path.join(tmpDir, "notes-010.md"), "utf8");
  assert.ok(!notes010.startsWith("## [v0.1.0]"), "notes-file should omit duplicate version heading");
  assert.match(notes010, /### Breaking Changes[\s\S]*\*\*cli:\*\* rename legacy flag/);
  assert.match(notes010, /### Features[\s\S]*\*\*cdp:\*\* add clean client/);
  assert.match(notes010, /### Bug Fixes[\s\S]*\*\*daemon:\*\* guard cold start lock/);
  assert.match(notes010, /### Documentation[\s\S]*add bilingual guide/);
  assert.match(notes010, /### Maintenance & CI[\s\S]*wire release workflow/);
  assert.match(notes010, /### Other Changes[\s\S]*Misc housekeeping update/);
  assert.ok(!notes010.includes("docs(changelog):"), "automated changelog commits must be skipped");
  assert.ok(!notes010.includes("Initial commit"), "Initial commit should be omitted when other commits exist");
  assert.match(notes010, /\*\*Commits\*\*: https:\/\/github\.com\/litingyes\/manual-browser\/commits\/v0\.1\.0/);

  const changelogAfter010 = fs.readFileSync(path.join(tmpDir, "CHANGELOG.md"), "utf8");
  assert.match(changelogAfter010, /## \[v0\.1\.0\] - 2026-12-08/);

  // Idempotency: re-running for v0.1.0 replaces section in place.
  run(
    process.execPath,
    [
      GENERATOR,
      "--cwd",
      tmpDir,
      "--tag",
      "v0.1.0",
      "--to",
      v010Sha,
      "--repo",
      "litingyes/manual-browser",
      "--update",
    ],
    tmpDir,
  );
  const changelogIdempotent = fs.readFileSync(path.join(tmpDir, "CHANGELOG.md"), "utf8");
  assert.equal((changelogIdempotent.match(/^## \[v0\.1\.0\]/gm) || []).length, 1);

  // Tag v0.1.0, add commits for v0.2.0, AND add one later commit past v0.2.0 to verify --to pinning.
  run("git", ["tag", "v0.1.0", v010Sha], tmpDir);
  const v020Sha = commitFile(
    tmpDir,
    "g.txt",
    "7",
    "feat(mcp): expose mcp server",
    "2026-12-20T10:00:00Z",
  );
  commitFile(tmpDir, "h.txt", "8", "feat(future): post-release commit", "2026-12-25T10:00:00Z");

  run(
    process.execPath,
    [
      GENERATOR,
      "--cwd",
      tmpDir,
      "--tag",
      "v0.2.0",
      "--to",
      v020Sha,
      "--repo",
      "litingyes/manual-browser",
      "--notes-file",
      "notes-020.md",
      "--update",
    ],
    tmpDir,
  );

  const notes020 = fs.readFileSync(path.join(tmpDir, "notes-020.md"), "utf8");
  assert.match(notes020, /\*\*mcp:\*\* expose mcp server/);
  assert.ok(!notes020.includes("post-release commit"), "--to must pin the exact released commit");
  assert.ok(!notes020.includes("add clean client"), "v0.2.0 notes must exclude v0.1.0 commits");
  assert.match(
    notes020,
    /\*\*Full Changelog\*\*: https:\/\/github\.com\/litingyes\/manual-browser\/compare\/v0\.1\.0\.\.\.v0\.2\.0/,
  );

  const changelogAfter020 = fs.readFileSync(path.join(tmpDir, "CHANGELOG.md"), "utf8");
  const idx020 = changelogAfter020.indexOf("## [v0.2.0] - 2026-12-20");
  const idx010 = changelogAfter020.indexOf("## [v0.1.0] - 2026-12-08");
  assert.ok(idx020 >= 0 && idx010 > idx020, "v0.2.0 section must be prepended above v0.1.0");
  assert.match(changelogAfter020, /rename legacy flag/, "existing v0.1.0 section must remain intact");

  console.log("All changelog generator tests passed.");
} finally {
  fs.rmSync(tmpDir, { recursive: true, force: true });
}
