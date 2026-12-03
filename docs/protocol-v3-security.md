# naivault protocol v3: PAKE login + encrypted transport (no back-compat)

Goal: HTTPS-level confidentiality/integrity on LAN without certificates, and a login that never sends the
password. Same code path for the local host (loopback) and network clients. Replaces /v1/auth + bearer
tokens + the owner token. Replaces the red "v1 LAN transport uses HTTP" warning in
`src/renderer/src/components/server-access-card.tsx:122`.

## 1. Auth modes (server decides, advertised in plaintext `GET /v1/info` as `authMode`)
- `password`: vault is password-protected. PAKE secret = vault password (UTF-8).
- `pairing`: open vault + host enabled "Require pairing code". New devices use a 6-digit code shown on the
  host; known devices use their device key.
- `open`: open vault, pairing off. PAKE with empty secret: protects against passive sniffing only
  (UI says so).
`/v1/info` also returns `protocolVersion: 3`, `instanceId` (random per server run), labels as today.

## 2. Handshake: SPAKE2 (RustCrypto `spake2` crate, Ed25519Group, asymmetric A=client/B=server identities)
- Identities: A = `naivault-client`, B = `naivault-server:<instanceId>`. Secret = password, pairing code,
  device key (32 random bytes), or empty.
- `POST /v1/handshake` CBOR `{ mode: "password"|"pairing"|"device"|"open", deviceId?: str, msg: bytes, zstd: bool }`
  → `{ sessionId: str, msg: bytes, confirm: bytes }` where confirm = HMAC-SHA256(K_confirm_s, transcript).
- Client derives K, verifies server confirm (wrong secret → fails here → `wrong_password` / `wrong_code`),
  then `POST /v1/handshake/confirm { sessionId, confirm: HMAC(K_confirm_c, transcript) }` → `{ ok: true }`
  plus, for `pairing` mode, an encrypted (with the session key) `{ deviceId, deviceKey }` for the client to keep.
- The server marks the session usable only after a valid client confirm, and counts a missing/invalid confirm
  as a failed attempt (rate limiting, §4).
- Keys: HKDF-SHA256(K, info) → `c2s` (AES-256-GCM), `s2c` (AES-256-GCM), `confirm_c`, `confirm_s`.
- SPAKE2 runs in Rust on BOTH sides: the server in naivault-core, the client through new napi functions in
  `crates/naivault-node` (the Electron main process can load the addon; see `apps/desktop/src/main/naivault/native-module.ts`).
  Expose a minimal API, e.g. `spake2Start(secret: Buffer, identityA, identityB) → { handle, msg }`,
  `spake2Finish(handle, peerMsg) → key: Buffer` (handle = opaque object, consumed once).

## 3. Encrypted envelope (every request after the handshake, including /v1/changes long-polls and images)
- `POST /v1/x` with header `x-session: <sessionId>`, body = `counter (u64 BE, 8 bytes) || AES-256-GCM(c2s,
  nonce = 0x00000001 || counter, plaintext = CBOR { m: method, p: path+query, b?: bytes })`.
  AAD = sessionId.
- Response (HTTP 200 always, unless the envelope itself is invalid → 401 `{error:"session"}` in plaintext CBOR):
  body = AES-256-GCM(s2c, nonce = 0x00000002 || same counter, plaintext = CBOR `{ s: status, t?: content-type,
  b: bytes, z?: true }`). `z` = the inner body is zstd-compressed (compress BEFORE encrypting; only when the
  session negotiated zstd; same eligibility rules as today: CBOR bodies ≥1 KiB, never images).
- Replay protection: per session, counters must be unique within a sliding window (e.g. 1024-bit bitmap behind
  the highest seen counter; requests can arrive out of order because the client runs up to 8 in parallel).
  Reject replays/too-old counters.
- The inner `{m, p, b}` is routed exactly like today's plaintext routes (reuse the router; only the framing
  changes). Plaintext routes other than `/v1/info`, `/v1/handshake`, `/v1/handshake/confirm`, `/v1/x` → 404.
- Sessions: in memory, idle expiry ~30 min, dropped on server restart. Client transparently re-handshakes
  once on 401 `session` (it keeps the secret in memory for the life of the connection; device key from storage).
- Node side: AES-256-GCM via `node:crypto` (hardware accelerated). Server: `ring` (already used by the store).

## 4. Rate limiting
- Per client IP: failed handshakes (bad confirm, or no confirm within 10 s) → after 5 failures, exponential
  backoff 1 s, 2 s, 4 s … capped at 60 s; answer 429 with `retry-after` (the client already honours it).
  Success resets. Bounded memory (LRU of IPs).
- Pairing codes: 6 digits, rotate every 60 s and immediately after 5 wrong attempts against the current code.

## 5. Host (owner) path
- The server generates an owner session at start with a random key, handed to the host through napi
  (replaces `ownerToken`): `{ ownerSessionId, ownerKey }`. Owner sessions bypass the LAN access policy, as
  the owner token does today. The host's RemoteVaultBackend uses the envelope with that key — no handshake —
  so loopback traffic is encrypted exactly like LAN traffic (one code path, comparable timings).

## 6. Pairing + paired devices
- Host Settings (server-access-card): for open vaults, a "Require pairing code" toggle (default off). When on,
  show the current code with a countdown; list paired devices (name, paired at, last seen) with Remove.
- Paired devices persist INSIDE the vault (works for the desktop app and the headless CLI and travels with the
  vault): table `paired_devices(id TEXT PK, name TEXT, key BLOB encrypted with the vault key, created_at, last_seen)`;
  created if missing (no schema bump needed unless the migration framework requires it — follow its pattern).
  The pairing toggle itself also persists in the vault (or alongside the host's existing server access
  settings — pick whichever the app already uses for LAN settings; keep it in one place).
- Client: "Connect to remote vault" prompts for the 6-digit code when `authMode = pairing` and no device key is
  stored for that server; stores `{deviceId, deviceKey}` encrypted with Electron `safeStorage`, keyed by the
  server's vault identity (find how recents / remote vault entries are stored and add it there).
  A device name is sent at pairing (computer name).
- Headless CLI (`apps/cli`): `--pairing` flag (and/or an interactive prompt), show the current code in
  the TUI dashboard and in `--no-tui` logs when it rotates; list/remove paired devices is optional for the CLI.

## 7. UI copy (server-access-card), replacing the red warning
- password vault: "Encrypted with your vault password. The password never leaves this device."
- open + pairing: "Encrypted. New devices need the pairing code shown here."
- open, pairing off: (amber, not red) "Encrypted, but anyone on your network can connect. Set a vault
  password or turn on pairing."

## 8. Tests
- Rust: SPAKE2 roundtrip + wrong secret fails at confirm; envelope roundtrip; tampered ciphertext / wrong AAD /
  replayed counter / out-of-window counter rejected; out-of-order counters within window accepted; rate
  limiter backoff + reset; pairing code rotation after 5 failures; device key login; owner session bypass;
  plaintext data routes 404; zstd inside the envelope.
- TS: client handshake against the real server (password / open / pairing → device key stored → reconnect with
  device key); transparent re-handshake after server restart; envelope with concurrency 8 (out-of-order);
  long-poll through the envelope; UI copy per mode; pairing UI.
- Benchmark: run the transport bench before/after; the envelope should cost only µs per request.
  Report deltas.
