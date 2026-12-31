# manual-browser

Browser automation that acts manual. Human-paced CLI for AI agents on your local Chrome.

## Installation

```bash
npm install -g manual-browser
```

Or run directly without global installation:

```bash
npx manual-browser --help
```

Both `manual-browser` and the short `mb` alias are installed.

## Supported Platforms

Prebuilt native binaries are distributed via optional platform packages:

- `@manual-browser/darwin-arm64`
- `@manual-browser/darwin-x64`
- `@manual-browser/linux-x64-gnu`
- `@manual-browser/linux-arm64-gnu`
- `@manual-browser/win32-x64-msvc`

## Fallback & Local Override

If optional dependencies are disabled or your platform is unsupported, install directly with Rust:

```bash
cargo install manual-browser
```

For local development, point `MANUAL_BROWSER_BIN` to a compiled binary:

```bash
MANUAL_BROWSER_BIN=./target/debug/manual-browser npx manual-browser --version
```

## Links

- Documentation: https://manual-browser.litingyes.dev
- Repository: https://github.com/litingyes/manual-browser
- License: MIT
