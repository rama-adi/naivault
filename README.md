# naivault

NaiVault keeps NovelAI images in an encrypted single-file vault. The vault engine is Rust and is
shared by every app built on it:

- **Desktop app** (`apps/desktop`): Electron + React UI over the Rust engine (via an N-API addon).
- **Headless server** (`naivault-headless`): serves a vault over LAN from a terminal, no Electron
  required.
- **Mobile app** (planned): will live in `apps/mobile` and bind the same crates.

## Repository Layout

```
crates/                 Rust workspace (Cargo.toml at the repo root)
  nvlhd/                single-file encrypted container SDK
  naivault-vault/       NaiVault data model on NVLHD, plus the legacy .naivl upgrade
  naivault-core/        HTTP server, LAN discovery, pairing transport
  naivault-node/        N-API bindings used by the desktop app
apps/
  desktop/              Electron app: src/{main,preload,renderer,shared}, tests, packaging
    addon/              JS loader + typings for the N-API addon (built into here)
  cli/                  naivault-headless: serve a vault over LAN from a terminal
docs/                   design notes and protocol docs
tools/oxlint/           repo-wide lint plugin
```

Anything an app needs that is not UI belongs in a crate, so a new app gets it by binding the
crates rather than porting code. Bindings for a platform live next to the others in `crates/`
(e.g. a future `naivault-ffi` for iOS/Android).

## Project Setup

```bash
pnpm install         # installs the pnpm workspace (apps/*)
pnpm dev             # runs the desktop app (builds the addon first)
pnpm build:mac       # or build:win / build:linux
pnpm test:rust       # cargo test --workspace
pnpm test:desktop    # builds the addon, runs main/preload unit tests
pnpm typecheck
```

Inside `apps/desktop`, the app's own scripts (`test:e2e`, `test:smoke`, `native:build`, ...) run
with `pnpm <script>` as before.

## Headless Server CLI

`naivault-headless` opens a vault with the same Rust engine as the desktop app and serves it over the embedded HTTP protocol, with a live TUI dashboard (or plain logs with `--no-tui`). Remote clients connect with the desktop app's "Connect to remote vault" — unlocking stays client-side; this process only needs a password when the vault file itself is password protected.

```bash
# Build the CLI into dist/
$ pnpm build:cli

# Interactive: asks for vault path, client access level, and port
$ ./dist/naivault-headless

# Fully scripted
$ ./dist/naivault-headless ~/vaults/main.naivl --acl read --port auto --no-tui
```

Options:

| Flag                        | Meaning                                                                            |
| --------------------------- | ---------------------------------------------------------------------------------- |
| `[PATH]`                    | Path to the `.naivl` vault file (asked for if omitted)                             |
| `--acl <none\|read\|write>` | Default access granted to connected clients (default `read`, asked for if omitted) |
| `--port <auto\|NUMBER>`     | Fixed port or OS-picked free port (default `auto`, asked for if omitted)           |
| `--password <PW>`           | Master password, only needed for password-protected vault files                    |
| `--loopback`                | Bind 127.0.0.1 only; disables LAN discovery                                        |
| `--no-tui`                  | Plain log output instead of the dashboard                                          |

In the TUI, press `q` to stop serving and release the ports. SIGTERM works the same way.

The server accepts up to 64 concurrent requests, including long polls, and sends a best-effort
503 response when full. HTTP headers are limited to 64 KiB and the complete request to 128 MiB;
request bodies must use `Content-Length`, since chunked transfer encoding is unsupported.
Desktop reads retry transient connection failures and selected temporary HTTP errors up to three
attempts. Each ordinary attempt has a 15-second deadline covering both headers and body; change
feed polls allow their requested wait plus five seconds. Writes are attempted once to avoid
duplicating mutations. Closing or reconnecting a vault cancels requests from the old session.
The listener wakes immediately for new connections instead of polling on a timer. Compatible
servers handle date/category filters and newest/oldest paging in SQLite; older servers and text
filters retain the client-side fallback. Thumbnail decoding and resizing run on native workers,
and bulk preview scans process at most four files concurrently.

LAN-visible servers announce themselves over mDNS (Bonjour); the dashboard shows
the exact name under `discover`, e.g. `Ramas-MacBook - main.naivl [a1b2c3]`. The
desktop app's scan list shows the same announcement as
`computer (ip)` / `file.naivl (password protected)`.
