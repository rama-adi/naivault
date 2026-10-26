import { describe, expect, it } from 'vitest'
import type { VaultSession } from '../../src/shared'
import {
  VAULT_ACCENT_COUNT,
  vaultAccent,
  vaultAccentIndex,
  vaultKey,
  vaultLabel,
  vaultSubtitle
} from '../../src/renderer/src/lib/vault-identity'
import {
  clearVaultViews,
  forgetTabViews,
  forgetVaultViews,
  locationForVaultSwitch,
  recallVaultTab,
  rememberVaultTab
} from '../../src/renderer/src/lib/vault-view-memory'
import {
  readTabMemory,
  vaultStateKey,
  writeTabMemory
} from '../../src/renderer/src/stores/tab-state'

function local(vaultPath: string, overrides: Partial<VaultSession> = {}): VaultSession {
  return {
    id: 'local',
    vaultPath,
    lockMode: 'open',
    openedAt: '2026-10-01T00:00:00Z',
    ...overrides
  }
}

function remote(host: string, overrides: Partial<VaultSession> = {}): VaultSession {
  return {
    id: 'remote',
    vaultPath: host,
    lockMode: 'open',
    openedAt: '2026-10-01T00:00:00Z',
    source: 'remote',
    remoteHost: host,
    remoteAccess: 'write',
    ...overrides
  }
}

describe('vaultLabel', () => {
  it('prefers the display name, then the file name, then the server', () => {
    expect(vaultLabel(local('/Users/me/Art/main.naivl', { displayName: 'Main' }))).toBe('Main')
    expect(vaultLabel(local('/Users/me/Art/main.naivl'))).toBe('main.naivl')
    expect(vaultLabel(local('C:\\Vaults\\work.naivl'))).toBe('work.naivl')
    expect(vaultLabel(remote('http://192.168.1.10:45823'))).toBe('192.168.1.10:45823')
    expect(vaultLabel(remote('http://192.168.1.10:45823', { displayName: '  ' }))).toBe(
      '192.168.1.10:45823'
    )
  })
})

describe('vaultSubtitle', () => {
  it('shows the parent folder of a local vault', () => {
    expect(vaultSubtitle(local('/Users/me/Art/main.naivl'))).toBe('Art')
    expect(vaultSubtitle(local('/main.naivl'))).toBe('/')
  })

  it('shows computer and host of a remote vault, marking read-only access', () => {
    expect(
      vaultSubtitle(
        remote('http://192.168.1.10:45823', {
          remoteComputerName: 'Ramas-MacBook',
          remoteAccess: 'read'
        })
      )
    ).toBe('Ramas-MacBook · 192.168.1.10:45823 · Read-only')
    expect(vaultSubtitle(remote('https://vault.lan'))).toBe('https://vault.lan')
  })
})

describe('vaultKey', () => {
  it('stays the same across reopen and ignores cosmetic path differences', () => {
    const first = local('/Users/me/Art//main.naivl', { id: 'a' })
    const reopened = local('/Users/me/Art/main.naivl/', { id: 'b', displayName: 'Main' })
    expect(vaultKey(first)).toBe(vaultKey(reopened))
    expect(vaultKey(local('C:\\Vaults\\work.naivl'))).toBe('local:C:/Vaults/work.naivl')
  })

  it('normalizes remote endpoints and never collides with a local path', () => {
    expect(vaultKey(remote('HTTP://Vault.LAN:45823/'))).toBe(vaultKey(remote('vault.lan:45823')))
    expect(vaultKey(remote('vault.lan'))).not.toBe(vaultKey(local('vault.lan')))
  })
})

describe('vaultAccent', () => {
  it('is deterministic per vault and always one of the defined tokens', () => {
    const vault = local('/Users/me/Art/main.naivl')
    expect(vaultAccent(vault)).toBe(vaultAccent({ ...vault, displayName: 'Renamed' }))
    expect(vaultAccent(vault)).toBe(`var(--vault-accent-${vaultAccentIndex(vault)})`)

    const indexes = new Set<number>()
    for (let index = 0; index < 64; index += 1) {
      const accent = vaultAccentIndex(local(`/vaults/v${index}.naivl`))
      expect(accent).toBeGreaterThanOrEqual(1)
      expect(accent).toBeLessThanOrEqual(VAULT_ACCENT_COUNT)
      indexes.add(accent)
    }
    // Spread over the palette rather than bunching on a couple of colors.
    expect(indexes.size).toBeGreaterThanOrEqual(VAULT_ACCENT_COUNT - 1)
  })
})

describe('vault view memory', () => {
  it('returns to a remembered page, else keeps the section without vault-specific parts', () => {
    clearVaultViews()
    expect(locationForVaultSwitch('/tags?tag=generic:cat', undefined)).toBe('/tags')
    expect(locationForVaultSwitch('/categories/favorites', undefined)).toBe('/items')
    expect(locationForVaultSwitch('/settings', '/uncategorized')).toBe('/uncategorized')
    // NovelAI's webviews are shared by every vault; switching never leaves it.
    expect(locationForVaultSwitch('/novelai', '/tags')).toBe('/novelai')
    expect(locationForVaultSwitch('/inspect', '/tags')).toBe('/inspect')
  })

  it('remembers each tab per vault, keeping only shell routes, and forgets a closed vault', () => {
    clearVaultViews()
    rememberVaultTab('a', 'tab-1', { entries: ['/migration', '/categories/favorites'], index: 1 })
    rememberVaultTab('b', 'tab-1', { entries: ['/'], index: 0 })
    writeTabMemory('tab-1', vaultStateKey('a', 'gallery', 'scroll'), 480)
    expect(recallVaultTab('a', 'tab-1')).toEqual({
      entries: ['/items', '/categories/favorites'],
      index: 1
    })
    expect(recallVaultTab('b', 'tab-1')).toEqual({ entries: ['/items'], index: 0 })
    expect(recallVaultTab('a', 'tab-2')).toBeUndefined()
    expect(readTabMemory('tab-1', vaultStateKey('a', 'gallery', 'scroll'))).toBe(480)

    forgetVaultViews('a')
    expect(recallVaultTab('a', 'tab-1')).toBeUndefined()
    // What its pages showed in the tab (scroll, selection) goes with it.
    expect(readTabMemory('tab-1', vaultStateKey('a', 'gallery', 'scroll'))).toBeUndefined()
  })

  it('forgets a closed tab in every vault', () => {
    clearVaultViews()
    rememberVaultTab('a', 'tab-1', { entries: ['/tags'], index: 0 })
    rememberVaultTab('b', 'tab-1', { entries: ['/settings'], index: 0 })
    rememberVaultTab('a', 'tab-2', { entries: ['/items'], index: 0 })

    forgetTabViews('tab-1')
    expect(recallVaultTab('a', 'tab-1')).toBeUndefined()
    expect(recallVaultTab('b', 'tab-1')).toBeUndefined()
    expect(recallVaultTab('a', 'tab-2')).toEqual({ entries: ['/items'], index: 0 })
  })
})
