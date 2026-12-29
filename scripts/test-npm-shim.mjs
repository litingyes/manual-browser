import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '..');
const cargoTomlPath = path.join(repoRoot, 'Cargo.toml');
const shimPath = path.join(repoRoot, 'packages', 'npm', 'manual-browser', 'bin', 'manual-browser.mjs');
const binExt = process.platform === 'win32' ? '.exe' : '';
const debugBinPath = path.join(repoRoot, 'target', 'debug', `manual-browser${binExt}`);

function readCargoVersion(filePath) {
  const lines = fs.readFileSync(filePath, 'utf8').split(/\r?\n/);
  let inPackage = false;
  for (const line of lines) {
    const trimmed = line.trim();
    if (trimmed.startsWith('[')) {
      inPackage = trimmed === '[package]';
      continue;
    }
    if (inPackage) {
      const match = trimmed.match(/^version\s*=\s*"([^"]+)"/);
      if (match) return match[1];
    }
  }
  throw new Error(`Could not find [package] version in ${filePath}`);
}

const expectedVersion = readCargoVersion(cargoTomlPath);

assert.ok(fs.existsSync(shimPath), `Shim not found at ${shimPath}`);
assert.ok(fs.existsSync(debugBinPath), `Compiled binary not found at ${debugBinPath}; run cargo build --bin manual-browser first`);

function runShim(args, envOverrides = {}) {
  return spawnSync(process.execPath, [shimPath, ...args], {
    cwd: repoRoot,
    env: { ...process.env, ...envOverrides },
    encoding: 'utf8',
  });
}

// (a) --version with MANUAL_BROWSER_BIN
{
  const res = runShim(['--version'], { MANUAL_BROWSER_BIN: debugBinPath });
  assert.equal(res.status, 0, `Expected exit 0 for --version, got ${res.status}. stderr: ${res.stderr}`);
  assert.ok(
    res.stdout.includes(expectedVersion),
    `Expected stdout to include ${expectedVersion}, got: ${res.stdout}`,
  );
}

// (b) skills list
{
  const res = runShim(['skills', 'list'], { MANUAL_BROWSER_BIN: debugBinPath });
  assert.equal(res.status, 0, `Expected exit 0 for skills list, got ${res.status}. stderr: ${res.stderr}`);
  assert.match(res.stdout, /core/, `Expected stdout to include core, got: ${res.stdout}`);
}

// (c) unknown flag exits with code 2 (exact exit code propagation)
{
  const res = runShim(['--definitely-unknown-flag'], { MANUAL_BROWSER_BIN: debugBinPath });
  assert.equal(res.status, 2, `Expected exit 2 for unknown flag, got ${res.status}. stderr: ${res.stderr}`);
}

// (d) MANUAL_BROWSER_BIN="" falls back to platform package resolution and prints helpful diagnostic
{
  const res = runShim(['--version'], { MANUAL_BROWSER_BIN: '' });
  assert.notEqual(res.status, 0, 'Expected non-zero exit when platform package is missing');
  const combined = `${res.stdout}\n${res.stderr}`;
  assert.match(
    combined,
    /cargo install manual-browser/,
    `Expected diagnostic mentioning 'cargo install manual-browser', got:\n${combined}`
  );
}

console.log('All npm shim smoke tests passed.');
