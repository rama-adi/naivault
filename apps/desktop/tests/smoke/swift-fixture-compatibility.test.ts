import { access, copyFile, mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, join } from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import { NativeVaultBackend } from '../../src/main/naivault/backend'

interface SwiftFixtureCase {
  sourcePath: string
  password?: string
}

const tempDirs: string[] = []
const swiftFixtureCases: SwiftFixtureCase[] = [
  {
    sourcePath: join(
      process.cwd(),
      '../../crates/naivault-vault/tests/fixtures/swift-vaults/vault-unlocked.naivl'
    )
  },
  {
    sourcePath: join(
      process.cwd(),
      '../../crates/naivault-vault/tests/fixtures/swift-vaults/vault-locked.naivl'
    ),
    password: '123456'
  }
]

afterEach(async () => {
  while (tempDirs.length > 0) {
    const tempDir = tempDirs.pop()
    if (tempDir) await rm(tempDir, { recursive: true, force: true })
  }
})

describe('Swift-created vault fixture compatibility smoke', () => {
  it.each(swiftFixtureCases)(
    'upgrades and opens $sourcePath from a temp copy without mutating source',
    async (fixtureCase) => {
      await expect(access(fixtureCase.sourcePath)).resolves.toBeUndefined()

      const tempDir = await mkdtemp(join(tmpdir(), 'naivault-swift-fixture-'))
      tempDirs.push(tempDir)
      const vaultPath = join(tempDir, basename(fixtureCase.sourcePath))
      await copyFile(fixtureCase.sourcePath, vaultPath)

      const backend = new NativeVaultBackend()
      const session = await backend.openVault({
        vaultPath,
        password: fixtureCase.password
      })
      // A Swift-made .naivl is a legacy vault: it is upgraded to a .nvlhd
      // next to it, and the session continues there.
      expect(session).toMatchObject({
        needsMigration: true,
        upgradeTargetPath: vaultPath.replace(/\.naivl$/, '.nvlhd')
      })
      const upgrade = await backend.migrateVaultSchema({
        sessionId: session.id,
        backcompatTarget: null
      })
      expect(upgrade.vaultPath).toBe(session.upgradeTargetPath)
      const categories = await backend.loadCategories(session.id)
      const page = await backend.loadThumbnailPage({ sessionId: session.id, limit: 10 })
      const category = categories.find((item) => item.title === 'category1')

      expect(page.total).toBe(2)
      expect(page.items).toHaveLength(2)
      expect(category).toBeDefined()
      expect(
        page.items.filter((item) =>
          item.categories.some((itemCategory) => itemCategory.title === 'category1')
        )
      ).toHaveLength(1)
      expect(page.items.filter((item) => item.categories.length === 0)).toHaveLength(1)

      await backend.closeVault(session)
    }
  )
})
