# naivault protocol v4: one port for every vault (no back-compat)

v4 keeps v3's login and transport (`docs/protocol-v3-security.md`: SPAKE2, AES-256-GCM envelopes,
replay windows, rate limits, pairing) and changes only how a vault is addressed. An app, or a
headless CLI, serves every vault it has open on one port instead of one port per vault.

## Server shape
- One `Hub` per process (`naivault-core/src/server.rs`): one listener, one port, one mDNS
  announcement. Each open vault is a mount on it (`Hub::mount` → `VaultMount`) with its own
  login (password or pairing), sessions, owner session, access policy and change feed.
- A mount id is random per mount (`VaultMount::id`). It is the SPAKE2 server identity
  (`naivault-server:<mountId>`) and the transcript's `instanceId`, where v3 used the server run's id.
- The napi addon keeps one hub per process (`naivault-node/src/native/vault.rs`, `process_hub`):
  every vault store mounts on it whichever worker thread opened it. The hub starts on the
  port the first `startServer` asks for (the app remembers the last one in
  `userData/server-port.json`; a taken port falls back to an OS-picked one) and stops with
  the last unmount.

## LAN sharing is per vault
- `MountConfig::lan_enabled` / `VaultMount::set_lan_enabled`, in place: same mount id, same
  owner session. Turning it off ends the vault's client sessions.
- The hub listens on loopback while no mount is shared and on `0.0.0.0` (same port) while any
  is, and announces itself over mDNS only then. Connections queued on the old listener are
  served, not reset; the client retries a refused connection, so swapping listeners costs no
  request.
- A loopback peer reaches every mount; a LAN peer only shared ones. Every request is checked
  on its own, so a vault taken off the LAN is gone even on a connection opened before. A
  vault that is not shared answers a LAN peer exactly like one that does not exist.

## Wire changes
- `GET /v1/info` → `{ protocolVersion: 4, instanceId, computerName, vaults: [{ id, vaultId,
  authRequired, authMode, mode, fileName? }] }`: the hub (`instanceId` is its run's id) and
  the vaults the caller may reach. `id` is the mount id; `vaultId` is stable and keys device
  credentials and remote sessions.
- `POST /v1/handshake` and `POST /v1/handshake/confirm` bodies add `vault: <mount id>`.
- Every `POST /v1/x` envelope adds the header `x-vault: <mount id>`.
- An unknown or unreachable mount answers plaintext `404 { error: "vault_not_found" }` at login
  and in envelopes. Clients treat it like a lost session: read `/v1/info` again, find the same
  `vaultId` (its new mount id after the host reopened it), log in again, and resend. Owner
  sessions cannot, and end.
- mDNS TXT: `v` (4), `id` (hub instance id), `computer`. No vault labels: which vaults a host
  shares stays out of multicast.

## Clients
- A remote vault is its host's endpoint plus a `vaultId`
  (`ConnectRemoteVaultRequest.vaultId`; session `vaultPath` is `<endpoint>#<vaultId>`,
  `remoteVaultId` holds the id). The connect dialog scans hosts, lists each host's vaults
  (`scanRemoteVaults` and `listRemoteVaults` return `RemoteHost`s), and logs in per vault.
- `naivault-headless a.naivl b.naivl --password … --password …` serves several vaults on one
  port; each password vault unlocks with whichever given password opens it.
