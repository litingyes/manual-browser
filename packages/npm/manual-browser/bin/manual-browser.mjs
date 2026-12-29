#!/usr/bin/env node

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import os from 'node:os';

const PLATFORM_PACKAGES = {
  'darwin:arm64': {
    pkg: '@manual-browser/darwin-arm64',
    bin: 'bin/manual-browser',
  },
  'darwin:x64': {
    pkg: '@manual-browser/darwin-x64',
    bin: 'bin/manual-browser',
  },
  'linux:x64': {
    pkg: '@manual-browser/linux-x64-gnu',
    bin: 'bin/manual-browser',
  },
  'linux:arm64': {
    pkg: '@manual-browser/linux-arm64-gnu',
    bin: 'bin/manual-browser',
  },
  'win32:x64': {
    pkg: '@manual-browser/win32-x64-msvc',
    bin: 'bin/manual-browser.exe',
  },
};

function resolveBinaryPath() {
  const override = process.env.MANUAL_BROWSER_BIN?.trim();
  if (override) {
    if (!fs.existsSync(override)) {
      console.error(
        `manual-browser: MANUAL_BROWSER_BIN points to a missing file: ${override}`
      );
      process.exit(1);
    }
    return override;
  }

  const targetKey = `${process.platform}:${process.arch}`;
  const target = PLATFORM_PACKAGES[targetKey];
  if (!target) {
    console.error(
      [
        `manual-browser: unsupported platform/architecture (${process.platform}/${process.arch}).`,
        'Prebuilt npm binaries are published for darwin-arm64, darwin-x64, linux-x64-gnu, linux-arm64-gnu, and win32-x64-msvc.',
        'Install from source with Rust instead:',
        '  cargo install manual-browser',
        'Or set MANUAL_BROWSER_BIN to a compiled manual-browser binary path.',
      ].join('\n')
    );
    process.exit(1);
  }

  const require = createRequire(import.meta.url);
  const specifier = `${target.pkg}/${target.bin}`;
  try {
    const resolved = require.resolve(specifier);
    if (!fs.existsSync(resolved)) {
      throw new Error(`Resolved path does not exist: ${resolved}`);
    }
    return resolved;
  } catch {
    console.error(
      [
        `manual-browser: could not locate the prebuilt binary package "${target.pkg}" for ${process.platform}/${process.arch}.`,
        'This usually happens if optional dependencies were skipped (e.g. --omit=optional) or on an incompatible libc (such as musl).',
        'Try reinstalling without --omit=optional, or install via Cargo:',
        '  cargo install manual-browser',
        'For local development, you can also set MANUAL_BROWSER_BIN=/path/to/manual-browser.',
      ].join('\n')
    );
    process.exit(1);
  }
}

const binPath = resolveBinaryPath();
const child = spawn(binPath, process.argv.slice(2), {
  stdio: 'inherit',
});

const forwardedSignals = ['SIGINT', 'SIGTERM', 'SIGHUP'];
for (const sig of forwardedSignals) {
  process.on(sig, () => {
    if (!child.killed) {
      try {
        child.kill(sig);
      } catch {
        // Ignore if child already exited.
      }
    }
  });
}

child.on('error', (err) => {
  console.error(`manual-browser: failed to start binary (${binPath}): ${err.message}`);
  process.exit(1);
});

child.on('exit', (code, signal) => {
  if (code !== null) {
    process.exit(code);
  }
  if (signal !== null) {
    const signo = os.constants.signals[signal];
    process.exit(typeof signo === 'number' ? 128 + signo : 1);
  }
  process.exit(1);
});
