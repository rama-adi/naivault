import { networkInterfaces } from 'node:os'

/**
 * mDNS announcements carry every IPv4 address of the host: its LAN address, but also
 * VM bridges (Docker/OrbStack/UTM), VPN tunnels such as Tailscale's 100.64/10, and
 * link-local addresses. Most of those are unreachable from the scanning device, so the
 * order clients try them in decides whether "Connect" works.
 */

interface LocalSubnet {
  address: number
  netmask: number
}

export function localIpv4Subnets(): LocalSubnet[] {
  return Object.values(networkInterfaces()).flatMap((entries) =>
    (entries ?? []).flatMap((entry) => {
      if (entry.family !== 'IPv4' || entry.internal) return []
      const address = parseIpv4(entry.address)
      const netmask = parseIpv4(entry.netmask)
      return address === null || netmask === null ? [] : [{ address, netmask }]
    })
  )
}

/** Stable sort: same subnet as this device, private LAN, CGNAT/Tailscale, link-local, rest. */
export function rankLanAddresses(
  addresses: string[],
  subnets: LocalSubnet[] = localIpv4Subnets()
): string[] {
  return addresses
    .map((address, index) => ({ address, index, rank: addressRank(address, subnets) }))
    .sort((first, second) => first.rank - second.rank || first.index - second.index)
    .map(({ address }) => address)
}

/**
 * Probes every candidate's unauthenticated `/v1/info` concurrently and moves reachable
 * ones to the front, keeping rank order within each group. Unreachable addresses stay
 * listed so manual retries remain possible.
 */
export async function orderByReachability(
  addresses: string[],
  probe: (address: string) => Promise<boolean> = probeVaultServer
): Promise<string[]> {
  if (addresses.length < 2) return addresses
  const reachable = await Promise.all(addresses.map((address) => probe(address).catch(() => false)))
  return [
    ...addresses.filter((_, index) => reachable[index]),
    ...addresses.filter((_, index) => !reachable[index])
  ]
}

export async function probeVaultServer(address: string, timeoutMs = 800): Promise<boolean> {
  try {
    const response = await fetch(new URL('/v1/info', address), {
      signal: AbortSignal.timeout(timeoutMs)
    })
    return response.ok
  } catch {
    return false
  }
}

function addressRank(address: string, subnets: LocalSubnet[]): number {
  const ip = parseIpv4(hostOf(address))
  if (ip === null) return 5
  if (subnets.some((subnet) => (ip & subnet.netmask) === (subnet.address & subnet.netmask))) {
    return 0
  }
  if (
    inRange(ip, '10.0.0.0', 8) ||
    inRange(ip, '172.16.0.0', 12) ||
    inRange(ip, '192.168.0.0', 16)
  ) {
    return 1
  }
  if (inRange(ip, '100.64.0.0', 10)) return 2
  if (inRange(ip, '169.254.0.0', 16)) return 3
  return 4
}

function hostOf(address: string): string {
  try {
    return new URL(address).hostname
  } catch {
    return address.replace(/^https?:\/\//, '').replace(/:\d+$/, '')
  }
}

function inRange(ip: number, base: string, prefix: number): boolean {
  const baseIp = parseIpv4(base) ?? 0
  const mask = prefix === 0 ? 0 : (0xffffffff << (32 - prefix)) >>> 0
  return (ip & mask) >>> 0 === (baseIp & mask) >>> 0
}

function parseIpv4(value: string): number | null {
  const parts = value.split('.')
  if (parts.length !== 4) return null
  let result = 0
  for (const part of parts) {
    const octet = Number(part)
    if (!/^\d{1,3}$/.test(part) || octet > 255) return null
    result = (result << 8) + octet
  }
  return result >>> 0
}
