import { afterEach, describe, expect, it, vi } from 'vitest'
import { ApiError, listRows, putRow, readFile, writeFile } from './api'

afterEach(() => vi.unstubAllGlobals())

describe('same-origin novel APIs', () => {
  it('lists project-scoped rows in stable order', async () => {
    const fetchMock = vi.fn().mockResolvedValue({ ok: true, json: async () => [] })
    vi.stubGlobal('fetch', fetchMock)
    await listRows('project/a', 'novel.books')
    expect(fetchMock.mock.calls[0][0]).toBe('/api/v1/tables/novel.books/rows?scope=project&scopeId=project%2Fa&limit=200&order=key_asc')
    expect(fetchMock.mock.calls[0][1].credentials).toBe('same-origin')
  })

  it('sends row CAS only when a revision is known', async () => {
    const fetchMock = vi.fn().mockResolvedValue({ ok: true, json: async () => ({ key: 'b', data: {} }) })
    vi.stubGlobal('fetch', fetchMock)
    await putRow('p', 'novel.books', 'b', { title: 'T' }, 4)
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({ data: { title: 'T' }, baseRevision: 4 })
    await putRow('p', 'novel.books', 'b', { title: 'T' })
    expect(JSON.parse(fetchMock.mock.calls[1][1].body)).toEqual({ data: { title: 'T' } })
  })

  it('reads and writes file content with CAS', async () => {
    const fetchMock = vi.fn()
      .mockResolvedValueOnce({ ok: true, json: async () => ({ content: 'hello', revision: 'r1' }) })
      .mockResolvedValueOnce({ ok: true, json: async () => ({ ok: true, revision: 'r2' }) })
    vi.stubGlobal('fetch', fetchMock)
    expect(await readFile('p', 'novel/b/book.md')).toEqual({ content: 'hello', revision: 'r1' })
    await writeFile('p', 'novel/b/book.md', 'updated', 'r1')
    expect(JSON.parse(fetchMock.mock.calls[1][1].body)).toEqual({ path: 'novel/b/book.md', content: 'updated', baseRevision: 'r1' })
  })

  it('exposes 409 to callers without replacing local state', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue({ ok: false, status: 409, json: async () => ({ error: 'revision conflict' }) }))
    const error = await writeFile('p', 'a.md', 'draft', 'r1').catch((value) => value)
    expect(error).toBeInstanceOf(ApiError)
    expect(error.status).toBe(409)
  })
})
