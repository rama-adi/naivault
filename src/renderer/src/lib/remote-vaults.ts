import type { VaultSession, VerifyRemoteVaultResponse } from '../../../shared'
import { naivaultErrorCode, type CaughtError } from './session-utils'
import { normalizeEndpoint, vaultKey } from './vault-identity'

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

/** Checks a remote vault's password on the first of its addresses that answers. */
export function verifyRemoteVault(
  addresses: readonly string[],
  password?: string
): Promise<VerifyRemoteVaultResponse> {
  return tryEachAddress(addresses, (host) =>
    window.naivault.verifyRemoteVault(password ? { host, password } : { host })
  )
}

/** The open remote session serving any of these addresses, if one is open. */
export function openSessionForAddresses(
  sessions: readonly VaultSession[],
  addresses: readonly string[]
): VaultSession | undefined {
  const keys = new Set(addresses.map((address) => `remote:${normalizeEndpoint(address)}`))
  return sessions.find((session) => session.source === 'remote' && keys.has(vaultKey(session)))
}

/** `192.168.1.10:45823` for `http://192.168.1.10:45823`; other schemes stay visible. */
export function displayAddress(address: string): string {
  const endpoint = normalizeEndpoint(address)
  return endpoint.startsWith('http://') ? endpoint.slice('http://'.length) : endpoint
}
