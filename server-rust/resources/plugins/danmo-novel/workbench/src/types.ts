export interface TableRow<T> {
  key: string
  data: T
  revision?: number | string
}

export interface BookData {
  title: string
  rootPath: string
  status: 'active' | 'paused' | 'completed'
}

export interface ChapterData {
  bookId: string
  chapterNo: number
  title: string
  status: 'draft' | 'writing' | 'review' | 'final'
  contentPath: string
}

export type BookRow = TableRow<BookData>
export type ChapterRow = TableRow<ChapterData>

export interface ProjectFile {
  name?: string
  path: string
  type?: string
  isDir?: boolean
}

export interface FileContent {
  content: string
  revision?: string
}

export interface WorkbenchHost {
  projectId: string
}

declare global {
  interface Window {
    __DANMO_WORKBENCH__?: WorkbenchHost
    ipc?: { postMessage: (message: string) => void }
  }
}
