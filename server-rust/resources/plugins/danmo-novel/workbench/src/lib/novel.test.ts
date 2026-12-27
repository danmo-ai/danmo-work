import { describe, expect, it } from 'vitest'
import { chapterContentPath, chapterKey, composerPrompt, countWords, makeBook, makeChapter, nextChapterNo, normalizeBookId } from './novel'

describe('novel layout', () => {
  it('uses stable, padded chapter paths and keys', () => {
    expect(chapterContentPath('demo', 7)).toBe('novel/demo/chapters/007.md')
    expect(chapterKey('demo', 7)).toBe('demo-007')
  })

  it('creates the exact book and chapter data shape', () => {
    expect(makeBook(' 测试书 ', 'demo')).toEqual({ title: '测试书', rootPath: 'novel/demo', status: 'active' })
    expect(makeChapter('demo', 1, ' 第一章 ')).toEqual({ bookId: 'demo', chapterNo: 1, title: '第一章', status: 'draft', contentPath: 'novel/demo/chapters/001.md' })
  })

  it('chooses the next chapter in the selected book only', () => {
    expect(nextChapterNo([{ bookId: 'a', chapterNo: 2 }, { bookId: 'b', chapterNo: 9 }] as never, 'a')).toBe(3)
  })

  it('normalizes safe IDs and counts CJK/Latin text', () => {
    expect(normalizeBookId(' My Novel / 01 ')).toBe('my-novel-01')
    expect(countWords('你好 world')).toBe(3)
  })

  it('adds IDs, paths and revision-safe instructions to AI requests', () => {
    const prompt = composerPrompt({ action: 'continue', projectId: 'p1', bookId: 'b1', bookTitle: '书名', chapterId: 'b1-001', chapterTitle: '开篇', contentPath: 'novel/b1/chapters/001.md' })
    expect(prompt).toContain('b1-001')
    expect(prompt).toContain('novel/b1/chapters/001.md')
    expect(prompt).toContain('baseRevision')
    expect(prompt).toContain('不得静默覆盖')
  })
})
