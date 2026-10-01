# Transport and store performance: progress

Branch `feat/multi-vault`. Last updated 2026-10-01.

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
| Unused addon read methods removed (−820 lines); v3 crypto building blocks | done | see `git log` |
| **Security round: protocol v3 wiring** | **not started; resume here** | none yet |

All suites passed at `747aad6`:
- `cargo test --workspace` and clippy with 0 warnings
- 371 vitest tests
- typecheck
- eslint with 0 errors
- 19 of 19 Playwright e2e specs

## Results: original (`5e0af37`) vs `747aad6`

2000-image vault, from `tests/performance/transport-benchmark.test.ts`, median times.

| Workload | Original | Now |
|---|---|---|
| 200 gallery tiles, 16 concurrent (loopback) | 104 ms, 8.2 MB, 221 ms CPU | ~12 ms, 3.3 MB, ~33 ms CPU |
| Tiles while another client loads tags | 256 ms | ~10 ms |
| Full gallery list (2000 items) | 219 ms, 2.7 MB IPC | ~5 ms, 2.4 MB IPC |
| First list page (100) | 12 ms | ~0.4 ms |
| Search | 226 ms | ~3 ms (on the server; typing still filters the cache locally) |
| Tags page | 153 ms, 7 MB | ~0.5 ms, 30 KB; a tag's images load on open in ~1 ms |
| `/v1/captions` | 958 ms, 30 MB | removed (unused) |
| Full image with metadata | 0.80 ms | 0.20 ms |
| Insert one image | 6.0 ms | ~2.3 ms (WAL) |
| Write → another client notified | 0.36 ms | ~0.35 ms |
| Threads: resident / tile peak | 15 / 24 | 17 / 23 |
| Settled idle CPU per 3 s | 1.4 ms | ~1 ms |

The biggest single win was store round 1. AES ran in software on Apple Silicon, because RustCrypto needs build flags that were never set; it now uses `ring`, about 30× faster. And every request re-decrypted and re-joined captions; they are now kept in a decrypted in-memory index. The second biggest was thumbnails being sent as CBOR integer arrays, about 1.9× their real size.

## Decisions made

- **WAL** is used only when the vault is on a local disk. The filesystem is checked on every open (`store/journal.rs`); network shares and unknown filesystems use the rollback journal. On close the vault is switched back to the rollback journal, so a closed vault is always a single `.naivl` file.
- **zstd** is used only for clients that are not on loopback. It is negotiated with the custom headers `x-accept-zstd` and `x-zstd`, so fetch never decodes the body itself.
- **No WebSocket.** Keep-alive HTTP with long-polling on `/v1/changes` is close enough in latency and far simpler. If true push deltas are wanted later, use a streaming response.
- **Renderer keeps `searchText`,** so typing in search filters its cache instantly, with no network round trip.
- **Security (approved):** SPAKE2 login, an AES-256-GCM envelope for every request, rate limiting, optional pairing codes for open vaults, and remembered device keys. The full spec is in [docs/protocol-v3-security.md](docs/protocol-v3-security.md).

## Resume here: security round (protocol v3)

The spec is [docs/protocol-v3-security.md](docs/protocol-v3-security.md). The tree is clean and green; nothing is half-done.

**Already committed** (tested, but nothing uses them yet):
- `native/naivault-core/src/transport.rs`:
  - SPAKE2 (`spake2` 0.4, Ed25519) and the transcript hash.
  - HKDF keys: c2s, s2c, confirm-client, confirm-server.
  - HMAC key confirmation; the client checks the server's confirmation before it gets any keys.
  - Owner-session key derivation.
  - AES-256-GCM in place using `ring`. The nonce is a 4-byte direction prefix plus a u64 counter, and the AAD is the sessionId.
  - A 1024-counter replay window.
- `native/naivault-core/src/store/devices.rs`:
  - The `paired_devices` table, created on the first pairing so read-only vaults still open, and capped at 100 devices. Device names are encrypted.
  - `pairing_required`, stored in `vault_metadata`.
  - `vault_id()`, derived from the vault key.

**Parked, not compiled** (in `docs/protocol-v3-wip/`):
- `server-auth.rs`: the server auth module. It covers the handshake and confirm routes, sessions, per-IP backoff, a global pairing limiter, pairing-code rotation, one-time owner credentials and device revocation, with tests. Restore it as `native/naivault-core/src/server/auth.rs`.
- `discovery-instance-id.patch`: passes the server's instanceId into the discovery announcement.

**Remaining work, in order:**
1. **Server (`server.rs`):**
   - Wire in `auth`. Set `PROTOCOL_VERSION = 3`.
   - In `ServerState`, replace `password_hash`, the bearer token and the owner token with `auth` and `vault_id`.
   - Plaintext routes become only `/v1/info` (adding `authMode`, `instanceId` and `vaultId`), `/v1/handshake`, `/v1/handshake/confirm` and `/v1/x`. Everything else returns 404.
   - `/v1/x`: open the request in place, decode `{m,p,b}`, pass it to the existing `route()`, zstd the reply only if the session negotiated it, then seal the CBOR `{s,t,z?,b}` response in place. An invalid envelope gets a plaintext 401 `{error:"session"}`.
   - Add a `retry-after` header on 429s.
   - Add `ServerConfig.pairing_required`.
   - Add `ServerHandle::take_owner_credentials`, `pairing_status`, `set_pairing_required` and `remove_paired_device`.
   - Rewrite the server tests to do a real handshake.
2. **napi:**
   - A `Spake2Client` class (`start`, `message`, `finish`, single use) and `ownerSessionKeys`.
   - `NativeServerInfo` replaces `ownerToken` with `ownerSessionId` and `ownerKey`, returned only by the first start. Add `authMode`.
   - Add the pairing methods.
3. **CLI:** `--pairing` / `--no-pairing`, the code shown in the TUI, and logged in `--no-tui` mode when it rotates.
4. **TS client (`remote-vault-backend.ts`):**
   - The handshake runs through the addon; the envelope uses `node:crypto`.
   - The request counter never resets for the life of the client.
   - One shared re-handshake on a 401 `session`.
   - Keep the request cap and retry behaviour.
5. **Host (`native-vault-backend.ts`):** use the owner session.
6. **Device credentials:** stored in the main process with `safeStorage`, in `userData/remote-devices.json`, keyed by vaultId. They must not go in the renderer's `localStorage` recents. The device name is `os.hostname()`.
7. **IPC and shared types:**
   - `pairingCode` on connect/verify requests and `authMode` on responses.
   - The pairing channels.
   - Error codes `wrong_code`, `pairing_required` and `rate_limited`.
8. **UI:**
   - `server-access-card.tsx`: per-mode copy replacing the red warning, the pairing toggle, the code with a countdown, and the device list with Remove.
   - `network-vaults-dialog.tsx`: the code prompt and error states.
   - Update the fake-vault harness.
9. **Tests and benchmark:** the TS tests from spec §8 against the real server; then compare the benchmark against the step-0 baseline, aiming for microseconds of overhead per request.

**Changes to the spec, decided during the parked work:**
- A handshake counts as a failure when it starts and is refunded on a valid confirm. That covers the 10 s timeout without a timer and blocks parallel bursts.
- A global pairing limiter sits on top of the per-IP one.
- Pairing codes are single use.
- The confirm must come from the same IP that started the handshake.
- An unknown deviceId runs SPAKE2 with a random key, so replies don't reveal which device ids exist.
- The owner key is handed out once.
- Turning pairing on revokes all client sessions.

**Threat model:** in open mode, an active man-in-the-middle can impersonate the vault. In password and pairing modes it cannot read the vault.

**Before committing the wiring:**
1. Review the crypto code by hand: constant-time comparisons, nonce uniqueness per key and direction, AAD binding, confirmation before a session is usable, bounded session and rate-limit tables.
2. Run the full verification and the benchmark.
3. Commit the Rust and TS changes together in one commit.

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

- **Hosted-server errors:** writes to a read-only vault through the hosted server come back as a generic 500. Map the store's `read_only_vault` error to its own status in `server.rs`.
- **LAN after maintenance:** after compression, migration or a tag rebuild, the server comes back loopback-only and LAN is not restored. This was already the case before this work.
- **Port reuse:** if the server cannot restart on the preferred port, the vault is left with no server. This was already the case before this work.
- **Old builds:** builds from before schema 3 cannot read schema 3 vaults. Accepted, because nothing needs backwards compatibility.
- **Pre-commit hook:** react-doctor warns about complexity and `flushSync` in files this work didn't touch.
- **Agent worktrees:** `.claude/worktrees/` holds them (ignored by git). Remove them with `git worktree list` and `git worktree remove <path>` once their branches are merged: `worktree-agent-*`, `store-r2` and `integrate-store-r2`, which are all merged already.
