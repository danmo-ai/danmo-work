import type { BookData, ChapterData } from '../types'

export const BOOKS_TABLE = 'novel.books'
export const CHAPTERS_TABLE = 'novel.chapters'

export function chapterContentPath(bookId: string, chapterNo: number): string {
  return `novel/${bookId}/chapters/${String(chapterNo).padStart(3, '0')}.md`
}

export function outlinePath(bookId: string): string {
  return `novel/${bookId}/outline.md`
}

export function bookPath(bookId: string): string {
  return `novel/${bookId}/book.md`
}

export function chapterKey(bookId: string, chapterNo: number): string {
  return `${bookId}-${String(chapterNo).padStart(3, '0')}`
}

export function normalizeBookId(value: string): string {
  return value.trim().toLowerCase().replace(/[^a-z0-9_-]+/g, '-').replace(/^-+|-+$/g, '')
}

export function nextChapterNo(chapters: ChapterData[], bookId: string): number {
  return chapters.reduce((max, chapter) =>
    chapter.bookId === bookId ? Math.max(max, chapter.chapterNo) : max, 0) + 1
}

export function makeBook(title: string, bookId: string): BookData {
  return { title: title.trim(), rootPath: `novel/${bookId}`, status: 'active' }
}

export function makeChapter(bookId: string, chapterNo: number, title: string): ChapterData {
  return {
    bookId,
    chapterNo,
    title: title.trim(),
    status: 'draft',
    contentPath: chapterContentPath(bookId, chapterNo),
  }
}

export function countWords(markdown: string): number {
  const text = markdown.replace(/[#>*_`\-[\]()!]/g, ' ').trim()
  if (!text) return 0
  const cjk = text.match(/[\u3400-\u9fff]/g)?.length ?? 0
  const latin = text.replace(/[\u3400-\u9fff]/g, ' ').split(/\s+/).filter(Boolean).length
  return cjk + latin
}

export function composerPrompt(options: {
  action: 'outline' | 'continue' | 'polish' | 'consistency'
  projectId: string
  bookId: string
  bookTitle: string
  chapterId?: string
  chapterTitle?: string
  contentPath?: string
}): string {
  const labels = { outline: '完善全书大纲', continue: '续写当前章节', polish: '润色当前章节', consistency: '检查并修复一致性' }
  const chapter = options.chapterId
    ? `\n章节 ID：${options.chapterId}\n章节标题：${options.chapterTitle ?? ''}\n正文路径：${options.contentPath}`
    : ''
  return `请${labels[options.action]}《${options.bookTitle}》。
项目 ID：${options.projectId}
书籍 ID：${options.bookId}
书籍文件：${bookPath(options.bookId)}
大纲路径：${outlinePath(options.bookId)}${chapter}

请使用 novel-workbench 工作流和通用文件、表格工具：先读取相关 book.md、outline.md 与正文，理解已有设定后再修改。保持目录 novel/<bookId>/{book.md,outline.md,chapters/NNN.md}，不要另建镜像状态或私有数据库。文件必须先 read_file 再 write；如果新鲜度检查失败，重新读取且不得绕过。更新 novel.books / novel.chapters 行时使用项目 scope 和该行的 baseRevision。发生冲突必须停止写入、保留修改并报告，不得静默覆盖。正文与大纲是写作内容，不要把 contentRevision 或 wordCount 写进表格。`
}
