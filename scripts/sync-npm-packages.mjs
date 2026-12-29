import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, '..');
const cargoTomlPath = path.join(repoRoot, 'Cargo.toml');

const PLATFORM_NAMES = [
  'darwin-arm64',
  'darwin-x64',
  'linux-x64-gnu',
  'linux-arm64-gnu',
  'win32-x64-msvc',
];

function readCargoVersion(filePath) {
  const raw = fs.readFileSync(filePath, 'utf8');
  const lines = raw.split(/\r?\n/);
  let inPackage = false;
  for (const line of lines) {
    const trimmed = line.trim();
    if (trimmed.startsWith('[')) {
      inPackage = trimmed === '[package]';
      continue;
    }
    if (inPackage) {
      const match = trimmed.match(/^version\s*=\s*"([^"]+)"/);
      if (match) {
        return match[1];
      }
    }
  }
  throw new Error(`Could not find [package] version in ${filePath}`);
}

const args = new Set(process.argv.slice(2));
const checkOnly = args.has('--check');

for (const arg of args) {
  if (arg !== '--check') {
    console.error(`Unknown argument: ${arg}`);
    console.error('Usage: node scripts/sync-npm-packages.mjs [--check]');
    process.exit(2);
  }
}

const targetVersion = readCargoVersion(cargoTomlPath);
const rootPkgPath = path.join(repoRoot, 'packages', 'npm', 'manual-browser', 'package.json');
const platformPkgPaths = PLATFORM_NAMES.map((name) => ({
  pkgName: `@manual-browser/${name}`,
  filePath: path.join(repoRoot, 'packages', 'npm', 'platforms', name, 'package.json'),
}));

const mismatches = [];
const updated = [];

function processJson(filePath, mutator) {
  const raw = fs.readFileSync(filePath, 'utf8');
  const data = JSON.parse(raw);
  const changed = mutator(data, path.relative(repoRoot, filePath));
  if (changed && !checkOnly) {
    fs.writeFileSync(filePath, `${JSON.stringify(data, null, 2)}\n`, 'utf8');
    updated.push(path.relative(repoRoot, filePath));
  }
}

processJson(rootPkgPath, (pkg, relPath) => {
  let dirty = false;
  if (pkg.version !== targetVersion) {
    mismatches.push(`${relPath}: version is ${pkg.version}, expected ${targetVersion}`);
    pkg.version = targetVersion;
    dirty = true;
  }
  pkg.optionalDependencies ??= {};
  for (const { pkgName } of platformPkgPaths) {
    if (pkg.optionalDependencies[pkgName] !== targetVersion) {
      mismatches.push(
        `${relPath}: optionalDependencies["${pkgName}"] is ${pkg.optionalDependencies[pkgName] ?? 'missing'}, expected ${targetVersion}`
      );
      pkg.optionalDependencies[pkgName] = targetVersion;
      dirty = true;
    }
  }
  return dirty;
});

for (const { pkgName, filePath } of platformPkgPaths) {
  processJson(filePath, (pkg, relPath) => {
    let dirty = false;
    if (pkg.name !== pkgName) {
      mismatches.push(`${relPath}: name is ${pkg.name}, expected ${pkgName}`);
      pkg.name = pkgName;
      dirty = true;
    }
    if (pkg.version !== targetVersion) {
      mismatches.push(`${relPath}: version is ${pkg.version}, expected ${targetVersion}`);
      pkg.version = targetVersion;
      dirty = true;
    }
    return dirty;
  });
}

if (checkOnly) {
  if (mismatches.length > 0) {
    console.error(`npm package version mismatch against Cargo.toml (${targetVersion}):`);
    for (const msg of mismatches) {
      console.error(`  - ${msg}`);
    }
    process.exit(1);
  }
  console.log(`All 6 npm package manifests are in sync with Cargo.toml (${targetVersion}).`);
} else if (updated.length > 0) {
  console.log(`Synced ${updated.length} npm package manifest(s) to ${targetVersion}:`);
  for (const file of updated) {
    console.log(`  - ${file}`);
  }
} else {
  console.log(`All 6 npm package manifests are already in sync with Cargo.toml (${targetVersion}).`);
}
