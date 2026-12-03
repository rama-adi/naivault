import { describe, expect, it } from 'vitest'
import { orderByReachability, rankLanAddresses } from '../../src/main/naivault/lan-addresses'

const lan = { address: ip('192.168.110.181'), netmask: ip('255.255.255.0') }

describe('LAN address selection', () => {
  it('prefers the scanner subnet over VM bridges and VPN addresses the host announced', () => {
    const announced = [
      'http://100.79.159.65:8000', // Tailscale
      'http://192.168.139.3:8000', // OrbStack/Docker bridge on the host
      'http://169.254.10.2:8000', // link-local
      'http://192.168.110.20:8000' // same Wi-Fi as the scanner
    ]
    expect(rankLanAddresses(announced, [lan])).toEqual([
      'http://192.168.110.20:8000',
      'http://192.168.139.3:8000',
      'http://100.79.159.65:8000',
      'http://169.254.10.2:8000'
    ])
  })

  it('keeps announcement order within a rank and tolerates malformed entries', () => {
    expect(
      rankLanAddresses(['http://10.0.0.2:1', 'not-an-address', 'http://10.0.0.1:1'], [])
    ).toEqual(['http://10.0.0.2:1', 'http://10.0.0.1:1', 'not-an-address'])
  })

  it('moves reachable addresses first and keeps unreachable ones for manual retry', async () => {
    const reachable = new Set(['http://100.79.159.65:8000'])
    const ordered = await orderByReachability(
      ['http://192.168.139.3:8000', 'http://100.79.159.65:8000'],
      async (address) => reachable.has(address)
    )
    expect(ordered).toEqual(['http://100.79.159.65:8000', 'http://192.168.139.3:8000'])
  })

  it('treats a throwing probe as unreachable instead of failing the scan', async () => {
    const ordered = await orderByReachability(
      ['http://10.0.0.1:1', 'http://10.0.0.2:1'],
      (address) =>
        address.endsWith('.1:1') ? Promise.reject(new Error('boom')) : Promise.resolve(true)
    )
    expect(ordered).toEqual(['http://10.0.0.2:1', 'http://10.0.0.1:1'])
  })
})

function ip(value: string): number {
  return value.split('.').reduce((result, octet) => ((result << 8) + Number(octet)) >>> 0, 0)
}
