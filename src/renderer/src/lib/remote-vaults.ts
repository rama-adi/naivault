import type {
  VaultSession,
  VerifyRemoteVaultRequest,
  VerifyRemoteVaultResponse
} from '../../../shared'
import { naivaultErrorCode, type CaughtError } from './session-utils'
import { normalizeEndpoint, remoteVaultKey, vaultKey } from './vault-identity'

/**
 * Runs `attempt` against each address in order and returns the first answer. A LAN server
 * announces every interface it listens on (VPN and VM-bridge addresses included), so an
 * address that does not answer falls through to the next one; any other failure (a wrong
 * password, say) is the server's real answer and stops the loop.
 */
export async function tryEachAddress<Result>(
  addresses: readonly string[],
  attempt: (address: string) => Promise<Result>
): Promise<Result> {
  let lastError: CaughtError = undefined
  for (const address of addresses) {
    try {
      return await attempt(address)
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      lastError = caught as CaughtError
      if (naivaultErrorCode(lastError) !== 'unreachable_host') throw caught
    }
  }
  throw lastError ?? new Error('No address to try.')
}

/** What a vault asks for at login: its password, or (first time on a pairing vault) the host's code. */
export interface RemoteVaultLogin {
  password?: string
  pairingCode?: string
}

/**
 * Checks the password of a host's vault on the first of the host's addresses that answers.
 * With a pairing code it also pairs this device; main keeps the device key, so later
 * connects need no code.
 */
export function verifyRemoteVault(
  addresses: readonly string[],
  vaultId: string,
  login: RemoteVaultLogin = {}
): Promise<VerifyRemoteVaultResponse> {
  return tryEachAddress(addresses, (host) => {
    const request: VerifyRemoteVaultRequest = { host, vaultId }
    if (login.password) request.password = login.password
    if (login.pairingCode) request.pairingCode = login.pairingCode
    return window.naivault.verifyRemoteVault(request)
  })
}

/** Keeps only digits, at most six: what a pairing code field accepts as the user types or pastes. */
export function pairingCodeDigits(value: string): string {
  return value.replace(/\D/g, '').slice(0, 6)
}

/** The open remote session of vault `vaultId` on a host at any of these addresses, if one is open. */
export function openSessionForAddresses(
  sessions: readonly VaultSession[],
  addresses: readonly string[],
  vaultId: string
): VaultSession | undefined {
  const keys = new Set(addresses.map((address) => remoteVaultKey(address, vaultId)))
  return sessions.find((session) => session.source === 'remote' && keys.has(vaultKey(session)))
}

/** `192.168.1.10:45823` for `http://192.168.1.10:45823`; other schemes stay visible. */
export function displayAddress(address: string): string {
  const endpoint = normalizeEndpoint(address)
  return endpoint.startsWith('http://') ? endpoint.slice('http://'.length) : endpoint
}
