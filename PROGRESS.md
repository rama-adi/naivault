# Transport and store performance: progress

Merged into `main` from `feat/multi-vault`. Last updated 2026-10-02.

**Goal:** make the vault transport as responsive, fast and small as possible, and lower resource use. Then secure it. Only the owner runs this app, so no backwards compatibility is kept.

**Design rule:** local and network access work the same way. The desktop app runs the embedded HTTP server and is a privileged client of it, so there is one code path and local and network timings are comparable.

## Status

| Round | State | Commit(s) |
|---|---|---|
| Protocol v2: keep-alive, `TCP_NODELAY`, CBOR-only, optional zstd | done | `729b667` |
| Thumbnails as CBOR byte strings; transport benchmark | done | `4807637` |
| e2e harness: test windows ignore OS mouse input | done | `a5e0b27` |
| Local app goes over HTTP; host owner token | done | `81499af` |
| Store round 1: hardware AES-GCM (`ring`), decrypted link index | done (merge) | `483bca5` |
| Round 3: raw thumbnail route, `/v1/items`, request cap | done | `49549a7` |
| Store round 2: WAL on local disks, schema 3, follow-up fixes | done (merge) | `ba57fbb`, `9a24f75` |
| Round 4: lean list rows, server search, lazy tag images, fewer threads | done | `747aad6` |
| Unused addon read methods removed (−820 lines); v3 crypto building blocks | done | `fc6c8b4` |
| Security round: protocol v3 (SPAKE2, envelopes, pairing), client on `node:http` | done | see `git log` |

All suites passed after the security round:
- `cargo test --workspace` and clippy with 0 warnings
- 420 vitest tests (`tests/main tests/preload tests/renderer tests/smoke`)
- typecheck
- eslint with 0 errors (2 old unused-disable warnings)
- 19 of 19 Playwright e2e specs

## Results: original (`5e0af37`) vs now

2000-image vault, from `tests/performance/transport-benchmark.test.ts`, median times. "Before v3" is `fc6c8b4`, measured back to back with "Now" on a quiet machine (2 runs each).

| Workload | Original | Before v3 | Now (v3) |
|---|---|---|---|
| 200 gallery tiles, 16 concurrent (loopback) | 104 ms, 221 ms CPU | 12.1 ms, 31 ms CPU | 11.1–12.1 ms, 27–28 ms CPU |
| Tiles while another client loads tags | 256 ms | 10.7–10.9 ms | 10.4–10.7 ms |
| Full gallery list (2000 items) | 219 ms | 4.0–4.2 ms | 4.9–6.2 ms |
| First list page (100) | 12 ms | 0.29–0.31 ms | 0.37–0.46 ms |
| Search | 226 ms | 2.6 ms | 2.7–3.0 ms |
| Tags page | 153 ms | 0.45 ms | 0.52–0.57 ms |
| Full image with metadata | 0.80 ms | 0.15–0.17 ms | 0.18 ms |
| Tiny request | n/a | 0.07 ms | 0.07 ms |
| Insert one image | 6.0 ms | 2.2 ms | 2.0–2.5 ms |
| Write → another client notified | 0.36 ms | 0.40–0.62 ms | 0.21–0.26 ms |
| Peak threads during tiles | 24 | 21 | 18 |
| Settled idle CPU per 3 s | 1.4 ms | 0.6–0.8 ms | 0.2–1.9 ms (see below) |

What the envelope costs, and what paid for it:
- On its own the envelope costs about 10 µs of client CPU per 16 KB tile (`node:crypto` AES-GCM plus CBOR), a few µs on the server (`ring`), and about 1 ms on the 2.3 MB full list.
- Every request became a `POST`, and undici's `fetch` handles a POST with a body much more slowly than a GET. That alone made tiles about 45% slower. The client now uses `node:http` with one keep-alive agent per backend, which is about twice as fast as `fetch` was even for GETs. So tiles and writes come out faster than before v3.
- Idle: the agent closes idle sockets after 10 s, which can land inside the benchmark's "settled" window and adds a one-off 15–60 ms there (3 of 11 runs). With a 4 s timeout the settled window measured 0.14–0.28 ms. The steady state is lower than before; only the moment the one-off cost lands changed.

## Decisions made

- **WAL** is used only when the vault is on a local disk. The filesystem is checked on every open (`store/journal.rs`); network shares and unknown filesystems use the rollback journal. On close the vault is switched back to the rollback journal, so a closed vault is always a single `.naivl` file.
- **zstd** is used only for clients that are not on loopback. In v3 it is negotiated in the handshake and applied inside the envelope (compressed before encryption).
- **No WebSocket.** Keep-alive HTTP with long-polling on `/v1/changes` is close enough in latency and far simpler.
- **Renderer keeps `searchText`,** so typing in search filters its cache instantly, with no network round trip.
- **Security (protocol v3):** SPAKE2 login, an AES-256-GCM envelope for every request, rate limiting, optional pairing codes for open vaults, and remembered device keys. The spec is [docs/protocol-v3-security.md](docs/protocol-v3-security.md). Changes to it decided during implementation:
  - A handshake counts as a failure when it starts and is refunded on a valid confirm. That covers the 10 s timeout without a timer and blocks parallel bursts.
  - A global pairing limiter sits on top of the per-IP one.
  - Pairing codes are single use.
  - The confirm must come from the same IP that started the handshake. A confirm from another IP does not cancel the handshake.
  - An unknown deviceId runs SPAKE2 with a random key, so replies don't reveal which device ids exist.
  - The owner key is handed out once, by the `startServer` call that started the server.
  - Turning pairing on revokes all client sessions. Removing a device revokes its sessions and its in-flight handshakes.
  - The pairing switch is stored in the vault (`vault_metadata`). `ServerConfig.pairing_required` overrides it (the CLI flags); the desktop app leaves it unset.
  - A store write to a read-only vault answers 409 `read_only_vault` inside the envelope.
- **Threat model:** in open mode, an active man-in-the-middle can impersonate the vault. In password and pairing modes it cannot read the vault. zstd inside the envelope leaks compressed lengths; a client that can both write captions and watch another client's traffic could in theory probe them. Accepted for a LAN app.
- **Device credentials** live in the main process, in `userData/remote-devices.json`, encrypted with Electron `safeStorage` and keyed by vaultId. If `safeStorage` is unavailable they are kept in memory only. They are never in the renderer's recents.
- **Pairing in the connect dialog is one step:** entering the code connects with it, which pairs the device (main stores its key) and opens the vault. The dialog closes unless another picked vault still needs its password.

## Where things are

- Server: `native/naivault-core/src/server.rs` (routing, `/v1/x` envelope, `/v1/info`) and `server/auth.rs` (handshakes, sessions, rate limits, pairing codes).
- Crypto: `native/naivault-core/src/transport.rs`; napi client half in `native/naivault-node/src/native/transport.rs`.
- Paired devices: `native/naivault-core/src/store/devices.rs`.
- TS client: `src/main/naivault/backend/remote-vault-backend.ts`; device credentials: `src/main/naivault/device-credentials.ts`.
- UI: `server-access-card.tsx` (copy per mode, pairing switch, code, device list), `network-vaults-dialog.tsx` (code prompt).
- CLI: `--pairing` / `--no-pairing`; the code is shown in the TUI and logged in `--no-tui` mode when it rotates.

## How to verify

```bash
cd native && cargo test --workspace && cargo clippy --workspace --all-targets && cd ..
npm run native:build
npx vitest run tests/main tests/preload tests/renderer tests/smoke
npm run typecheck && npx eslint src tests
npm run test:e2e
```

## How to benchmark

End-to-end transport benchmark (opt-in, takes a few minutes):

```bash
NAIVAULT_BENCH=1 NAIVAULT_BENCH_IMAGES=2000 NAIVAULT_BENCH_OUT=/tmp/bench-label.json npx vitest run tests/performance/transport-benchmark.test.ts
```

- The JSON has, per workload: `medianMs`, `bytes` (wire), `ipcBytes`, `cpuMs`, `peakRssMb`, `peakThreads`.
- Use `idle_3s_settled` for idle CPU, not `idle_3s_parked_watcher`, which catches V8 garbage collection right after the work.

Store-only benchmark:

```bash
cd native && cargo test -p naivault-core --release --lib -- --ignored --nocapture --test-threads=1 store_bench
```

Close other heavy work before benchmarking. Concurrent cargo builds skew the numbers by 30% or more.

## Follow-ups not started

- **Pairing e2e spec:** no Playwright spec covers pairing yet. The fault-injecting backend now forwards the pairing methods, so one can be written.
- **`device_limit`:** a vault with 100 paired devices refuses new ones; the client reports it as `native_failure` with the reason in the cause. It needs its own error code and UI text.
- **CLI device management:** the CLI cannot list or remove paired devices.
- **Flaky mDNS test:** `discovery::tests::long_vault_name_is_discovered_on_repeated_scans` failed once in a full `cargo test --workspace` run and passed 4 of 4 re-runs. It uses real multicast.
- **LAN after maintenance:** after compression, migration or a tag rebuild, the server comes back loopback-only and LAN is not restored. This was already the case before this work.
- **Port reuse:** if the server cannot restart on the preferred port, the vault is left with no server. This was already the case before this work.
- **Old builds:** builds from before schema 3 cannot read schema 3 vaults, and v2 clients cannot talk to v3 servers. Accepted, because nothing needs backwards compatibility.
- **Pre-commit hook:** react-doctor warns about complexity and `flushSync` in files this work didn't touch.
- **Agent worktrees:** `.claude/worktrees/` holds them (ignored by git). Remove them with `git worktree list` and `git worktree remove <path>` once their branches are merged: `worktree-agent-*`, `store-r2` and `integrate-store-r2`, which are all merged already.
