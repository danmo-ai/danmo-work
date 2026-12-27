import type { FileContent, ProjectFile, TableRow } from './types'

export class ApiError extends Error {
  constructor(public status: number, message: string) {
    super(message)
    this.name = 'ApiError'
  }
}

async function request<T>(url: string, init?: RequestInit): Promise<T> {
  const response = await fetch(url, {
    ...init,
    credentials: 'same-origin',
    headers: { Accept: 'application/json', ...init?.headers },
  })
  if (!response.ok) {
    let message = `请求失败（${response.status}）`
    try {
      const body = await response.json() as { error?: string; message?: string; detail?: string }
      message = body.error || body.message || body.detail || message
    } catch { /* Keep the status-based message. */ }
    throw new ApiError(response.status, message)
  }
  return response.json() as Promise<T>
}

function scopeQuery(projectId: string): string {
  return `?scope=project&scopeId=${encodeURIComponent(projectId)}`
}

export function listRows<T>(projectId: string, table: string): Promise<Array<TableRow<T>>> {
  return request(`/api/v1/tables/${table}/rows${scopeQuery(projectId)}&limit=200&order=key_asc`)
}

export function putRow<T>(
  projectId: string,
  table: string,
  key: string,
  data: T,
  baseRevision?: number | string,
): Promise<TableRow<T>> {
  return request(`/api/v1/tables/${table}/rows/${encodeURIComponent(key)}${scopeQuery(projectId)}`, {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ data, ...(baseRevision !== undefined ? { baseRevision } : {}) }),
  })
}

export function listFiles(projectId: string, path: string): Promise<ProjectFile[]> {
  return request(`/api/v1/projects/${encodeURIComponent(projectId)}/files?path=${encodeURIComponent(path)}`)
}

export async function readFile(projectId: string, path: string): Promise<FileContent> {
  const response = await request<FileContent & { data?: string }>(
    `/api/v1/projects/${encodeURIComponent(projectId)}/files/content?path=${encodeURIComponent(path)}`,
  )
  return { ...response, content: response.content ?? response.data ?? '' }
}

export function writeFile(
  projectId: string,
  path: string,
  content: string,
  baseRevision?: string,
): Promise<FileContent & { ok?: boolean; path?: string }> {
  return request(`/api/v1/projects/${encodeURIComponent(projectId)}/files/content`, {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ path, content, ...(baseRevision !== undefined ? { baseRevision } : {}) }),
  })
}
