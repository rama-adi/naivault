import { readFile } from 'node:fs/promises'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'

describe('renderer content security policy', () => {
  it('allows object URLs for cached gallery images', async () => {
    const html = await readFile(join(process.cwd(), 'src/renderer/index.html'), 'utf8')

    expect(html).toContain('img-src')
    expect(html).toContain('data:')
    expect(html).toContain('blob:')
  })
})
