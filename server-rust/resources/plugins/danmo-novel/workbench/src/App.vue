<script setup lang="ts">
import { computed, nextTick, onMounted, reactive, ref } from 'vue'
import { ApiError, listFiles, listRows, putRow, readFile, writeFile } from './api'
import {
  BOOKS_TABLE,
  CHAPTERS_TABLE,
  bookPath,
  chapterContentPath,
  chapterKey,
  composerPrompt,
  countWords,
  makeBook,
  makeChapter,
  nextChapterNo,
  normalizeBookId,
  outlinePath,
} from './lib/novel'
import type { BookData, BookRow, ChapterData, ChapterRow, ProjectFile } from './types'

const projectId = window.__DANMO_WORKBENCH__?.projectId?.trim() ?? ''
const books = ref<BookRow[]>([])
const chapters = ref<ChapterRow[]>([])
const files = ref<ProjectFile[]>([])
const selectedBookKey = ref('')
const selectedChapterKey = ref('')
const bookForm = reactive<BookData>({ title: '', rootPath: '', status: 'active' })
const chapterForm = reactive<ChapterData>({ bookId: '', chapterNo: 1, title: '', status: 'draft', contentPath: '' })
const editor = ref('')
const savedContent = ref('')
const contentRevision = ref<string>()
const loading = ref(false)
const savingContent = ref(false)
const savingMetadata = ref(false)
const creating = ref(false)
const error = ref(projectId ? '' : '缺少项目上下文，请从丹墨项目中重新打开小说工作台。')
const notice = ref('')
const conflict = ref<'content' | 'metadata' | ''>('')
const dialog = ref<'book' | 'chapter' | ''>('')
const newBook = reactive({ title: '', id: '' })
const newChapter = reactive({ title: '', chapterNo: 1 })
const titleInput = ref<HTMLInputElement>()

const selectedBook = computed(() => books.value.find((book) => book.key === selectedBookKey.value))
const bookChapters = computed(() => chapters.value
  .filter((chapter) => chapter.data.bookId === selectedBookKey.value)
  .sort((a, b) => a.data.chapterNo - b.data.chapterNo || a.key.localeCompare(b.key)))
const selectedChapter = computed(() => bookChapters.value.find((chapter) => chapter.key === selectedChapterKey.value))
const contentDirty = computed(() => Boolean(selectedChapter.value) && editor.value !== savedContent.value)
const bookDirty = computed(() => Boolean(selectedBook.value) && JSON.stringify(bookForm) !== JSON.stringify(selectedBook.value?.data))
const chapterDirty = computed(() => Boolean(selectedChapter.value) && JSON.stringify(chapterForm) !== JSON.stringify(selectedChapter.value?.data))
const metadataDirty = computed(() => bookDirty.value || chapterDirty.value)
const hasDraft = computed(() => contentDirty.value || metadataDirty.value)
const words = computed(() => countWords(editor.value))
const busy = computed(() => loading.value || savingContent.value || savingMetadata.value || creating.value)
const statusLabels: Record<string, string> = { active: '连载中', paused: '已暂停', completed: '已完结', draft: '草稿', writing: '写作中', review: '待审校', final: '已定稿' }

function resetBookForm(book?: BookRow) {
  Object.assign(bookForm, book?.data ?? { title: '', rootPath: '', status: 'active' })
}

function resetChapterForm(chapter?: ChapterRow) {
  Object.assign(chapterForm, chapter?.data ?? { bookId: '', chapterNo: 1, title: '', status: 'draft', contentPath: '' })
}

function showError(reason: unknown) {
  error.value = reason instanceof Error ? reason.message : String(reason)
  notice.value = ''
}

function guardDraft(): boolean {
  if (!hasDraft.value) return true
  error.value = '当前有未保存修改。请先保存，或使用冲突区域的“重新载入”明确放弃草稿。'
  return false
}

async function loadSelected() {
  error.value = ''
  conflict.value = ''
  resetBookForm(selectedBook.value)
  resetChapterForm(selectedChapter.value)
  files.value = []
  editor.value = ''
  savedContent.value = ''
  contentRevision.value = undefined
  if (!selectedBook.value) return
  try {
    files.value = await listFiles(projectId, selectedBook.value.data.rootPath)
  } catch (reason) {
    if (!(reason instanceof ApiError && reason.status === 404)) showError(reason)
  }
  if (!selectedChapter.value) return
  try {
    const file = await readFile(projectId, selectedChapter.value.data.contentPath)
    editor.value = file.content
    savedContent.value = file.content
    contentRevision.value = file.revision
  } catch (reason) {
    if (reason instanceof ApiError && reason.status === 404) {
      error.value = '章节文件尚不存在；保存正文将按既定路径创建。'
    } else showError(reason)
  }
}

async function refresh() {
  if (hasDraft.value) {
    guardDraft()
    return
  }
  if (!projectId) return
  loading.value = true
  error.value = ''
  notice.value = ''
  try {
    const [bookRows, chapterRows] = await Promise.all([
      listRows<BookData>(projectId, BOOKS_TABLE),
      listRows<ChapterData>(projectId, CHAPTERS_TABLE),
    ])
    books.value = bookRows
    chapters.value = chapterRows
    if (!books.value.some((book) => book.key === selectedBookKey.value)) {
      selectedBookKey.value = books.value[0]?.key ?? ''
    }
    if (!chapters.value.some((chapter) => chapter.key === selectedChapterKey.value && chapter.data.bookId === selectedBookKey.value)) {
      selectedChapterKey.value = chapters.value.find((chapter) => chapter.data.bookId === selectedBookKey.value)?.key ?? ''
    }
    await loadSelected()
    notice.value = '已同步书籍、章节与正文。'
  } catch (reason) {
    showError(reason)
  } finally {
    loading.value = false
  }
}

async function chooseBook(key: string) {
  if (key === selectedBookKey.value) return
  if (!guardDraft()) {
    await nextTick()
    return
  }
  selectedBookKey.value = key
  selectedChapterKey.value = bookChapters.value[0]?.key ?? ''
  await loadSelected()
}

async function chooseChapter(key: string) {
  if (key === selectedChapterKey.value || !guardDraft()) return
  selectedChapterKey.value = key
  resetChapterForm(selectedChapter.value)
  conflict.value = ''
  editor.value = ''
  savedContent.value = ''
  contentRevision.value = undefined
  if (!selectedChapter.value) return
  loading.value = true
  try {
    const file = await readFile(projectId, selectedChapter.value.data.contentPath)
    editor.value = file.content
    savedContent.value = file.content
    contentRevision.value = file.revision
    error.value = ''
  } catch (reason) {
    showError(reason)
  } finally {
    loading.value = false
  }
}

async function saveContent() {
  const chapter = selectedChapter.value
  if (!chapter || savingContent.value) return
  savingContent.value = true
  error.value = ''
  notice.value = ''
  try {
    const response = await writeFile(projectId, chapter.data.contentPath, editor.value, contentRevision.value)
    contentRevision.value = response.revision
    savedContent.value = editor.value
    conflict.value = ''
    notice.value = `正文已保存：${chapter.data.contentPath}`
  } catch (reason) {
    if (reason instanceof ApiError && reason.status === 409) conflict.value = 'content'
    showError(reason)
  } finally {
    savingContent.value = false
  }
}

async function saveMetadata() {
  if (savingMetadata.value) return
  savingMetadata.value = true
  error.value = ''
  notice.value = ''
  try {
    if (bookDirty.value && selectedBook.value) {
      const row = await putRow(projectId, BOOKS_TABLE, selectedBook.value.key, { ...bookForm }, selectedBook.value.revision)
      const index = books.value.findIndex((book) => book.key === row.key)
      if (index >= 0) books.value[index] = row
      resetBookForm(row)
    }
    if (chapterDirty.value && selectedChapter.value) {
      const data = { ...chapterForm, bookId: selectedChapter.value.data.bookId, chapterNo: selectedChapter.value.data.chapterNo, contentPath: selectedChapter.value.data.contentPath }
      const row = await putRow(projectId, CHAPTERS_TABLE, selectedChapter.value.key, data, selectedChapter.value.revision)
      const index = chapters.value.findIndex((chapter) => chapter.key === row.key)
      if (index >= 0) chapters.value[index] = row
      resetChapterForm(row)
    }
    conflict.value = ''
    notice.value = '元数据已保存。'
  } catch (reason) {
    if (reason instanceof ApiError && reason.status === 409) conflict.value = 'metadata'
    showError(reason)
  } finally {
    savingMetadata.value = false
  }
}

async function reloadConflict() {
  if (!window.confirm('重新载入将放弃此处的未保存草稿，确定继续吗？')) return
  error.value = ''
  try {
    if (conflict.value === 'content' && selectedChapter.value) {
      const file = await readFile(projectId, selectedChapter.value.data.contentPath)
      editor.value = file.content
      savedContent.value = file.content
      contentRevision.value = file.revision
    } else if (conflict.value === 'metadata') {
      const [bookRows, chapterRows] = await Promise.all([
        listRows<BookData>(projectId, BOOKS_TABLE),
        listRows<ChapterData>(projectId, CHAPTERS_TABLE),
      ])
      books.value = bookRows
      chapters.value = chapterRows
      resetBookForm(selectedBook.value)
      resetChapterForm(selectedChapter.value)
    }
    conflict.value = ''
    notice.value = '已载入服务端最新版本。'
  } catch (reason) {
    showError(reason)
  }
}

async function ensureAbsent(path: string) {
  try {
    await readFile(projectId, path)
    throw new Error(`${path} 已存在但未建立索引。为避免覆盖，已停止创建；请先检查项目文件。`)
  } catch (reason) {
    if (reason instanceof ApiError && reason.status === 404) return
    throw reason
  }
}

function openBookDialog() {
  if (!guardDraft()) return
  newBook.title = ''
  newBook.id = `book-${Date.now().toString(36)}`
  dialog.value = 'book'
  nextTick(() => titleInput.value?.focus())
}

function openChapterDialog() {
  if (!selectedBook.value || !guardDraft()) return
  newChapter.chapterNo = nextChapterNo(chapters.value.map((chapter) => chapter.data), selectedBook.value.key)
  newChapter.title = `第${newChapter.chapterNo}章`
  dialog.value = 'chapter'
  nextTick(() => titleInput.value?.focus())
}

async function createBook() {
  const id = normalizeBookId(newBook.id)
  const title = newBook.title.trim()
  if (!id || !title) {
    error.value = '请填写书名和有效的书籍 ID（小写字母、数字、短横线或下划线）。'
    return
  }
  if (books.value.some((book) => book.key === id)) {
    error.value = '书籍 ID 已存在，请更换。'
    return
  }
  creating.value = true
  error.value = ''
  try {
    const data = makeBook(title, id)
    await Promise.all([ensureAbsent(bookPath(id)), ensureAbsent(outlinePath(id))])
    await Promise.all([
      writeFile(projectId, bookPath(id), `# ${title}\n\n## 作品设定\n\n在这里记录作品定位、叙事视角与核心设定。\n`),
      writeFile(projectId, outlinePath(id), `# ${title} · 全书大纲\n\n## 故事主线\n\n## 分卷规划\n\n## 人物与伏笔\n`),
    ])
    await putRow(projectId, BOOKS_TABLE, id, data)
    selectedBookKey.value = id
    selectedChapterKey.value = ''
    dialog.value = ''
    await refresh()
    notice.value = `已创建《${title}》。`
  } catch (reason) {
    showError(reason)
  } finally {
    creating.value = false
  }
}

async function createChapter() {
  const book = selectedBook.value
  const title = newChapter.title.trim()
  const chapterNo = Math.floor(newChapter.chapterNo)
  if (!book || !title || chapterNo < 1) {
    error.value = '请填写章节标题和有效的章节序号。'
    return
  }
  const key = chapterKey(book.key, chapterNo)
  if (chapters.value.some((chapter) => chapter.key === key || (chapter.data.bookId === book.key && chapter.data.chapterNo === chapterNo))) {
    error.value = '该章节序号已存在。'
    return
  }
  creating.value = true
  error.value = ''
  try {
    const data = makeChapter(book.key, chapterNo, title)
    await ensureAbsent(data.contentPath)
    await writeFile(projectId, data.contentPath, `# ${title}\n\n`)
    await putRow(projectId, CHAPTERS_TABLE, key, data)
    selectedChapterKey.value = key
    dialog.value = ''
    await refresh()
    notice.value = `已创建${title}。`
  } catch (reason) {
    showError(reason)
  } finally {
    creating.value = false
  }
}

function askAI(action: 'outline' | 'continue' | 'polish' | 'consistency') {
  const book = selectedBook.value
  const chapter = selectedChapter.value
  if (!book) {
    error.value = '请先选择一本书。'
    return
  }
  if (action !== 'outline' && !chapter) {
    error.value = '此操作需要先选择章节。'
    return
  }
  if (!window.ipc?.postMessage) {
    error.value = 'Composer 桥接不可用，请在丹墨工作台内打开此页面。'
    return
  }
  const text = composerPrompt({
    action,
    projectId,
    bookId: book.key,
    bookTitle: book.data.title,
    chapterId: chapter?.key,
    chapterTitle: chapter?.data.title,
    contentPath: chapter?.data.contentPath,
  })
  window.ipc.postMessage(JSON.stringify({ version: 1, type: 'composer.insert', text, skills: ['novel-workbench'] }))
  notice.value = 'AI 请求已填入 Composer；发送前可继续补充要求。'
  error.value = ''
}

function saveShortcut(event: KeyboardEvent) {
  if (!(event.metaKey || event.ctrlKey) || event.key.toLowerCase() !== 's') return
  event.preventDefault()
  if (contentDirty.value) void saveContent()
  else if (metadataDirty.value) void saveMetadata()
}

onMounted(() => {
  window.addEventListener('keydown', saveShortcut)
  void refresh()
})
</script>

<template>
  <main class="workbench" aria-label="小说创作工作台">
    <header class="topbar">
      <div class="brand">
        <span class="brand-mark" aria-hidden="true">墨</span>
        <div><strong>小说工作台</strong><span>NOVEL STUDIO</span></div>
      </div>
      <div class="project-chip" title="当前项目"><span class="status-dot" />{{ projectId || '未连接项目' }}</div>
      <div class="top-actions">
        <span v-if="hasDraft" class="unsaved"><i />有未保存修改</span>
        <button class="button ghost" type="button" :disabled="busy" @click="refresh"><span aria-hidden="true">↻</span> 刷新</button>
        <button class="button primary" type="button" :disabled="!projectId || busy" @click="openBookDialog"><span aria-hidden="true">＋</span> 新建书籍</button>
      </div>
    </header>

    <div v-if="error || notice" class="message-strip" :class="{ error }" role="status" aria-live="polite">
      <span>{{ error || notice }}</span>
      <button v-if="error" type="button" aria-label="关闭错误提示" @click="error = ''">×</button>
    </div>

    <section v-if="conflict" class="conflict-banner" role="alert">
      <div><strong>检测到版本冲突</strong><p>服务端内容已变化，本地草稿仍完整保留。请复制草稿或重新载入最新版本后再保存。</p></div>
      <button class="button danger" type="button" @click="reloadConflict">重新载入最新版本</button>
    </section>

    <div class="workspace">
      <aside class="library-pane" aria-label="书籍和章节导航">
        <div class="pane-heading"><span>作品库</span><span class="count">{{ books.length }}</span></div>
        <div class="book-list">
          <button v-for="book in books" :key="book.key" type="button" class="book-item" :class="{ selected: book.key === selectedBookKey }" :aria-current="book.key === selectedBookKey ? 'true' : undefined" @click="chooseBook(book.key)">
            <span class="book-cover" aria-hidden="true">{{ book.data.title.slice(0, 1) }}</span>
            <span class="book-copy"><strong>{{ book.data.title }}</strong><small>{{ statusLabels[book.data.status] || book.data.status }}</small></span>
          </button>
          <p v-if="!books.length && !loading" class="empty-copy">从一本书开始<br />建立你的故事世界。</p>
        </div>
        <div v-if="selectedBook" class="chapter-section">
          <div class="section-title"><span>章节</span><button type="button" class="icon-button" aria-label="新建章节" title="新建章节" @click="openChapterDialog">＋</button></div>
          <nav class="chapter-list" aria-label="章节列表">
            <button v-for="chapter in bookChapters" :key="chapter.key" type="button" class="chapter-item" :class="{ selected: chapter.key === selectedChapterKey }" :aria-current="chapter.key === selectedChapterKey ? 'true' : undefined" @click="chooseChapter(chapter.key)">
              <span class="chapter-number">{{ String(chapter.data.chapterNo).padStart(2, '0') }}</span>
              <span><strong>{{ chapter.data.title }}</strong><small>{{ statusLabels[chapter.data.status] || chapter.data.status }}</small></span>
              <i v-if="chapter.key === selectedChapterKey && hasDraft" class="dirty-dot" aria-label="未保存" />
            </button>
            <button type="button" class="new-chapter" @click="openChapterDialog">＋ 新建章节</button>
          </nav>
        </div>
      </aside>

      <section class="editor-pane" aria-label="Markdown 正文编辑器">
        <template v-if="selectedChapter">
          <div class="editor-header">
            <div><span class="eyebrow">第 {{ selectedChapter.data.chapterNo }} 章</span><h1>{{ chapterForm.title || '未命名章节' }}</h1></div>
            <div class="editor-actions">
              <span class="word-count">{{ words }} 字 <i /> {{ contentDirty ? '未保存' : '已保存' }}</span>
              <button class="button primary" type="button" :disabled="!contentDirty || savingContent" @click="saveContent">{{ savingContent ? '保存中…' : '保存正文' }}<kbd>⌘S</kbd></button>
            </div>
          </div>
          <div class="path-line"><span aria-hidden="true">⌁</span><code>{{ selectedChapter.data.contentPath }}</code></div>
          <label class="sr-only" for="chapter-content">章节 Markdown 正文</label>
          <textarea id="chapter-content" v-model="editor" class="markdown-editor" spellcheck="false" placeholder="从这里开始你的故事……&#10;&#10;支持 Markdown。保存时使用版本校验，不会静默覆盖他人的修改。" @input="notice = ''" />
          <footer class="editor-footer"><span>Markdown</span><span>{{ contentRevision ? `版本 ${contentRevision.slice(0, 12)}` : '新版本' }}</span></footer>
        </template>
        <div v-else class="editor-empty">
          <span class="empty-symbol" aria-hidden="true">✎</span>
          <h1>{{ selectedBook ? '让故事继续生长' : '每个世界，都从第一行开始' }}</h1>
          <p>{{ selectedBook ? '选择左侧章节，或新建一章开始写作。' : '新建书籍后，即可管理大纲、章节与正文。' }}</p>
          <button v-if="selectedBook" type="button" class="button primary" @click="openChapterDialog">＋ 新建第一章</button>
          <button v-else type="button" class="button primary" :disabled="!projectId" @click="openBookDialog">＋ 新建书籍</button>
        </div>
      </section>

      <aside class="inspector-pane" aria-label="元数据和 AI 创作">
        <section v-if="selectedBook" class="inspector-section ai-section">
          <div class="section-title"><span>AI 创作助手</span><span class="ai-badge">SKILL</span></div>
          <p class="section-hint">请求将填入 Composer，由你确认后发送。</p>
          <div class="ai-grid">
            <button type="button" @click="askAI('outline')"><span aria-hidden="true">◎</span><span><strong>完善大纲</strong><small>主线、分卷与伏笔</small></span></button>
            <button type="button" :disabled="!selectedChapter" @click="askAI('continue')"><span aria-hidden="true">↗</span><span><strong>续写正文</strong><small>承接当前章节</small></span></button>
            <button type="button" :disabled="!selectedChapter" @click="askAI('polish')"><span aria-hidden="true">✧</span><span><strong>文字润色</strong><small>优化语言与节奏</small></span></button>
            <button type="button" :disabled="!selectedChapter" @click="askAI('consistency')"><span aria-hidden="true">⌕</span><span><strong>一致性检查</strong><small>设定、人物与时间线</small></span></button>
          </div>
        </section>

        <section v-if="selectedBook" class="inspector-section metadata-section">
          <div class="section-title"><span>作品信息</span><span v-if="metadataDirty" class="tiny-dirty">未保存</span></div>
          <div class="field"><label for="book-title">书名</label><input id="book-title" v-model="bookForm.title" type="text" /></div>
          <div class="field"><label for="book-status">状态</label><select id="book-status" v-model="bookForm.status"><option value="active">连载中</option><option value="paused">已暂停</option><option value="completed">已完结</option></select></div>
          <div class="field"><label>书籍目录</label><code class="readonly-field">{{ bookForm.rootPath }}</code></div>
          <template v-if="selectedChapter">
            <div class="subsection-title">当前章节</div>
            <div class="field"><label for="chapter-title">章节标题</label><input id="chapter-title" v-model="chapterForm.title" type="text" /></div>
            <div class="field"><label for="chapter-status">章节状态</label><select id="chapter-status" v-model="chapterForm.status"><option value="draft">草稿</option><option value="writing">写作中</option><option value="review">待审校</option><option value="final">已定稿</option></select></div>
          </template>
          <button class="button save-metadata" type="button" :disabled="!metadataDirty || savingMetadata" @click="saveMetadata">{{ savingMetadata ? '保存中…' : '保存元数据' }}</button>
        </section>

        <section v-if="selectedBook" class="inspector-section structure-section">
          <div class="section-title"><span>作品文件</span><span class="count">{{ bookChapters.length + 2 }}</span></div>
          <ul class="file-list">
            <li><span aria-hidden="true">▤</span><code>book.md</code><small>作品设定</small></li>
            <li><span aria-hidden="true">☷</span><code>outline.md</code><small>全书大纲</small></li>
            <li><span aria-hidden="true">▥</span><code>chapters/</code><small>{{ bookChapters.length }} 个章节</small></li>
          </ul>
          <p class="storage-note">正文存于项目文件，索引存于项目表格。字数仅在本地计算，不写入元数据。</p>
        </section>
      </aside>
    </div>

    <div v-if="dialog" class="dialog-backdrop" @mousedown.self="dialog = ''">
      <section class="dialog" role="dialog" aria-modal="true" :aria-labelledby="dialog === 'book' ? 'new-book-title' : 'new-chapter-title'">
        <div class="dialog-heading"><div><span class="eyebrow">NEW {{ dialog === 'book' ? 'BOOK' : 'CHAPTER' }}</span><h2 :id="dialog === 'book' ? 'new-book-title' : 'new-chapter-title'">{{ dialog === 'book' ? '创建新书' : '创建新章节' }}</h2></div><button class="icon-button" type="button" aria-label="关闭" @click="dialog = ''">×</button></div>
        <form v-if="dialog === 'book'" @submit.prevent="createBook">
          <div class="field"><label for="new-book-name">书名</label><input id="new-book-name" ref="titleInput" v-model="newBook.title" required maxlength="100" placeholder="例如：星河来信" /></div>
          <div class="field"><label for="new-book-id">书籍 ID</label><input id="new-book-id" v-model="newBook.id" required pattern="[a-z0-9_-]+" placeholder="my-novel" /><small>仅使用小写字母、数字、短横线或下划线。</small></div>
          <div class="preview-path">将创建 <code>novel/{{ normalizeBookId(newBook.id) || '&lt;bookId&gt;' }}/</code></div>
          <div class="dialog-actions"><button class="button ghost" type="button" @click="dialog = ''">取消</button><button class="button primary" type="submit" :disabled="creating">{{ creating ? '创建中…' : '创建书籍' }}</button></div>
        </form>
        <form v-else @submit.prevent="createChapter">
          <div class="field"><label for="new-chapter-name">章节标题</label><input id="new-chapter-name" ref="titleInput" v-model="newChapter.title" required maxlength="100" /></div>
          <div class="field"><label for="new-chapter-no">章节序号</label><input id="new-chapter-no" v-model.number="newChapter.chapterNo" required min="1" step="1" type="number" /></div>
          <div v-if="selectedBook" class="preview-path">将创建 <code>{{ chapterContentPath(selectedBook.key, newChapter.chapterNo || 1) }}</code></div>
          <div class="dialog-actions"><button class="button ghost" type="button" @click="dialog = ''">取消</button><button class="button primary" type="submit" :disabled="creating">{{ creating ? '创建中…' : '创建章节' }}</button></div>
        </form>
      </section>
    </div>
  </main>
</template>
