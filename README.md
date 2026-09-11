# naivault

An Electron application with React and TypeScript. Ships as two products:

- **Desktop app** — Electron + React UI over a Rust vault engine.
- **Headless server** (`naivault-headless`) — serve a `.naivl` vault over LAN from a terminal, no Electron required.

## Recommended IDE Setup

- [VSCode](https://code.visualstudio.com/) + [ESLint](https://marketplace.visualstudio.com/items?itemName=dbaeumer.vscode-eslint) + [Prettier](https://marketplace.visualstudio.com/items?itemName=esbenp.prettier-vscode)

## Project Setup

### Install

```bash
$ pnpm install
```

### Development

```bash
$ pnpm dev
```

### Build

```bash
# For windows
$ pnpm build:win

# For macOS
$ pnpm build:mac

# For Linux
$ pnpm build:linux
```

## Headless Server CLI

`naivault-headless` opens a vault with the same Rust engine as the desktop app and serves it over the embedded HTTP protocol, with a live TUI dashboard (or plain logs with `--no-tui`). Remote clients connect with the desktop app's "Connect to remote vault" — unlocking stays client-side; this process only needs a password when the vault file itself is password protected.

```bash
# Build the CLI into dist/
$ pnpm dist:native

# Interactive: asks for vault path, client access level, and port
$ ./dist/naivault-headless

# Fully scripted
$ ./dist/naivault-headless ~/vaults/main.naivl --acl read --port auto --no-tui
```

Options:

| Flag | Meaning |
| --- | --- |
| `[PATH]` | Path to the `.naivl` vault file (asked for if omitted) |
| `--acl <none\|read\|write>` | Default access granted to connected clients (default `read`, asked for if omitted) |
| `--port <auto\|NUMBER>` | Fixed port or OS-picked free port (default `auto`, asked for if omitted) |
| `--password <PW>` | Master password, only needed for password-protected vault files |
| `--loopback` | Bind 127.0.0.1 only; disables LAN discovery |
| `--no-tui` | Plain log output instead of the dashboard |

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

## Rust Workspace

The native code is a Cargo workspace under `native/`:

- `naivault-core` — encrypted SQLite store, thumbnails, HTTP server, LAN discovery (no Node/Electron dependencies)
- `naivault-node` — N-API wrapper consumed by Electron via `pnpm native:build`
- `naivault-cli` — the `naivault-headless` binary

Run Rust tests with `pnpm native:test`.
