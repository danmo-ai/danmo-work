import { defineStore } from 'pinia'
import { ref } from 'vue'
import type { FileEngine, FileKind, FileMode } from '@/utils/file-route'
import { stageFromUri, stageUri } from '@/utils/stage-uri'

export type { FileEngine, FileKind, FileMode }

export type RightWorkspaceTab =
  | 'plan'
  | 'files'
  | 'tables'
  | 'memory'
  | 'changes'
  | 'terminal'
  | 'browser'
  | 'trajectory'

/** Central Stage canvas state — opened via routeProjectFile / openStage. */
export interface FileStageState {
  kind: FileKind
  path: string
  mode: FileMode
  /** Persistence / editor engine (from routeProjectFile). */
  engine?: FileEngine
  /** Web kind: project raw URL or proxied external URL. */
  url?: string
  /** Diff kind: staged (index) vs unstaged (working tree) patch. */
  staged?: boolean
  /** Diff source: git working tree (default) or AI pre-turn snapshot. */
  diffSource?: 'git' | 'ai'
  sessionId?: string
  turnId?: string
}

const LEFT_RAIL_COLLAPSED_KEY = 'app-left-collapsed'
const RIGHT_DRAWER_OPEN_KEY = 'app-right-panel-open'
const RIGHT_TABS_KEY = 'app-right-panel-tabs'

const RIGHT_TAB_VALUES: readonly RightWorkspaceTab[] = [
  'plan',
  'files',
  'tables',
  'memory',
  'changes',
  'terminal',
  'browser',
  'trajectory',
]

function isRightWorkspaceTab(value: unknown): value is RightWorkspaceTab {
  return typeof value === 'string' && (RIGHT_TAB_VALUES as readonly string[]).includes(value)
}

/** Default workspace: only the Plan panel is open. */
function readPersistedRightTabs(): RightWorkspaceTab[] {
  try {
    const raw = localStorage.getItem(RIGHT_TABS_KEY)
    if (!raw) return ['plan']
    const parsed: unknown = JSON.parse(raw)
    if (!Array.isArray(parsed)) return ['plan']
    const tabs = parsed.filter(isRightWorkspaceTab)
    return tabs.length ? tabs : ['plan']
  } catch {
    return ['plan']
  }
}

function writePersistedRightTabs(tabs: RightWorkspaceTab[]) {
  try {
    localStorage.setItem(RIGHT_TABS_KEY, JSON.stringify(tabs))
  } catch {
    /* ignore quota / private mode */
  }
}
function readPersistedLeftRailCollapsed(): boolean {
  try {
    return localStorage.getItem(LEFT_RAIL_COLLAPSED_KEY) === '1'
  } catch {
    return false
  }
}

function writePersistedLeftRailCollapsed(collapsed: boolean) {
  try {
    localStorage.setItem(LEFT_RAIL_COLLAPSED_KEY, collapsed ? '1' : '0')
  } catch {
    /* ignore quota / private mode */
  }
}

function readPersistedRightDrawerOpen(): boolean {
  try {
    const raw = localStorage.getItem(RIGHT_DRAWER_OPEN_KEY)
    if (raw === '1' || raw === '0') return raw === '1'
    // The right column is part of the default 3-column layout.
    return true
  } catch {
    return false
  }
}

function writePersistedRightDrawerOpen(open: boolean) {
  try {
    localStorage.setItem(RIGHT_DRAWER_OPEN_KEY, open ? '1' : '0')
  } catch {
    /* ignore quota / private mode */
  }
}

export const useWorkspaceUiStore = defineStore('workspaceUi', () => {
  /** Panels currently open as tabs in the right column (Plan only by default). */
  const rightOpenTabs = ref<RightWorkspaceTab[]>(readPersistedRightTabs())
  const rightTab = ref<RightWorkspaceTab>(rightOpenTabs.value[0] ?? 'plan')
  const changesCount = ref(0)
  const memoryCount = ref(0)
  const pendingApprovals = ref(0)
  const paletteOpen = ref(false)
  const stage = ref<FileStageState | null>(null)
  /** Internal resource URI: the only address of the file viewer. */
  const stageResourceUri = ref('')
  /** Agent browser session shown in the Browser tab (independent of the file viewer). */
  const browserSessionId = ref<string | null>(null)
  /** Browser tab mode: the agent's live stream or the sandbox desktop. */
  const browserView = ref<'live' | 'desktop'>('live')
  /** Bumped when the file viewer should reload from disk (e.g. after AI turn). */
  const stageReloadToken = ref(0)
  /** Bumped when the Files tree should reload (e.g. after composer upload). */
  const filesReloadToken = ref(0)
  /** Manual close suppresses repeated auto-open for the same session. */
  const dismissedBrowserSessionId = ref<string | null>(null)
  /** One-shot composer prefill (Changes / Diff “ask about this”). */
  const composerPrefill = ref<string | null>(null)
  const composerPrefillToken = ref(0)

  /** One-shot: expand project in left rail and scroll the session into view. */
  const revealSessionId = ref<string | null>(null)
  const revealSessionToken = ref(0)

  const leftRailCollapsed = ref(readPersistedLeftRailCollapsed())

  /** Right workspace column (third column of the 3-column layout). */
  const rightDrawerOpen = ref(readPersistedRightDrawerOpen())

  /** Open a panel tab (idempotent) and focus it. */
  function openRightTab(tab: RightWorkspaceTab) {
    if (!rightOpenTabs.value.includes(tab)) {
      rightOpenTabs.value = [...rightOpenTabs.value, tab]
      writePersistedRightTabs(rightOpenTabs.value)
    }
    rightTab.value = tab
    setRightDrawerOpen(true)
  }

  /** Close one panel tab, focusing its nearest neighbour. */
  function closeRightTab(tab: RightWorkspaceTab) {
    const index = rightOpenTabs.value.indexOf(tab)
    if (index === -1) return
    const next = rightOpenTabs.value.filter((value) => value !== tab)
    rightOpenTabs.value = next
    writePersistedRightTabs(next)
    if (rightTab.value === tab) {
      rightTab.value = next[Math.min(index, next.length - 1)] ?? 'plan'
    }
  }

  function setRightTab(tab: RightWorkspaceTab) {
    openRightTab(tab)
  }

  /** User (or UI) toggles the left rail and persists the preference. */
  function setLeftRailCollapsed(collapsed: boolean) {
    leftRailCollapsed.value = collapsed
    writePersistedLeftRailCollapsed(collapsed)
  }

  function setRightDrawerOpen(open: boolean) {
    rightDrawerOpen.value = open
    writePersistedRightDrawerOpen(open)
  }

  function openRightDrawer(tab?: RightWorkspaceTab) {
    if (tab) {
      openRightTab(tab)
      return
    }
    setRightDrawerOpen(true)
  }

  function closeRightDrawer() {
    setRightDrawerOpen(false)
  }

  /** Right column stays docked; picking a tab always opens and shows it. */
  function toggleRightDrawer(tab?: RightWorkspaceTab) {
    openRightDrawer(tab)
  }

  function openStage(next: FileStageState, _auto = false) {
    // Screen surfaces belong to the Browser tab, files to the Files tab.
    if (next.kind === 'browser-live') {
      browserSessionId.value = next.sessionId ?? null
      browserView.value = 'live'
      openRightTab('browser')
      return
    }
    if (next.kind === 'desktop') {
      browserView.value = 'desktop'
      openRightTab('browser')
      return
    }
    stage.value = { ...next }
    stageResourceUri.value = stageUri(next)
    openRightTab('files')
  }

  function openStageUri(uri: string): boolean {
    const next = stageFromUri(uri)
    if (!next) return false
    if ((next.kind === 'web' || next.kind === 'media') && stage.value?.kind === next.kind) {
      next.mode = stage.value.mode
    }
    openStage(next)
    return true
  }

  /** Show the agent's live browser in the Browser tab (auto = stream-triggered). */
  function openBrowserLive(sessionId: string, auto = false): boolean {
    if (!sessionId) return false
    if (auto && dismissedBrowserSessionId.value === sessionId) return false
    if (auto && browserSessionId.value === sessionId) return true
    if (auto) dismissedBrowserSessionId.value = null
    browserSessionId.value = sessionId
    browserView.value = 'live'
    // Auto-detected activity only feeds an already-open Browser tab; other
    // panels are opened explicitly from the + menu.
    if (!auto) openRightTab('browser')
    return true
  }

  function closeBrowserLive() {
    if (browserSessionId.value) dismissedBrowserSessionId.value = browserSessionId.value
    browserSessionId.value = null
  }

  function openDesktopStage(_projectId: string) {
    // The sandbox desktop now lives in the Browser tab (Browser / Desktop toggle).
    browserView.value = 'desktop'
    openRightTab('browser')
  }

  function closeStage() {
    stage.value = null
    stageResourceUri.value = ''
  }

  function setStageMode(mode: FileMode) {
    if (!stage.value) return
    stage.value = { ...stage.value, mode }
    stageResourceUri.value = stageUri(stage.value)
  }

  function setStageKind(kind: FileKind) {
    if (!stage.value) return
    stage.value = { ...stage.value, kind }
    stageResourceUri.value = stageUri(stage.value)
  }

  /** Replace Stage path (and optional mode), e.g. md → sibling html for Present. */
  function setStagePath(path: string, mode?: FileMode) {
    if (!stage.value) return
    const nextMode = mode ?? stage.value.mode
    stage.value = { ...stage.value, path, mode: nextMode }
    stageResourceUri.value = stageUri(stage.value)
  }

  function setStageUrl(url: string | undefined) {
    if (!stage.value) return
    if (stage.value.url === url) return
    stage.value = { ...stage.value, url }
    stageResourceUri.value = stageUri(stage.value)
  }

  function requestStageReload() {
    stageReloadToken.value++
  }

  function requestFilesReload() {
    filesReloadToken.value++
  }

  function openPalette() {
    paletteOpen.value = true
  }

  function closePalette() {
    paletteOpen.value = false
  }

  function togglePalette() {
    paletteOpen.value = !paletteOpen.value
  }

  function prefillComposer(text: string) {
    const trimmed = text.trim()
    if (!trimmed) return
    composerPrefill.value = trimmed
    composerPrefillToken.value++
  }

  function consumeComposerPrefill(): string | null {
    const text = composerPrefill.value
    composerPrefill.value = null
    return text
  }

  function revealSessionInLeftRail(sessionId: string) {
    const id = sessionId.trim()
    if (!id) return
    revealSessionId.value = id
    revealSessionToken.value++
  }

  return {
    rightTab,
    rightOpenTabs,
    changesCount,
    memoryCount,
    pendingApprovals,
    paletteOpen,
    stage,
    stageResourceUri,
    browserSessionId,
    browserView,
    stageReloadToken,
    filesReloadToken,
    dismissedBrowserSessionId,
    composerPrefill,
    composerPrefillToken,
    revealSessionId,
    revealSessionToken,
    leftRailCollapsed,
    rightDrawerOpen,
    setRightTab,
    openRightTab,
    closeRightTab,
    setLeftRailCollapsed,
    setRightDrawerOpen,
    openRightDrawer,
    closeRightDrawer,
    toggleRightDrawer,
    openStage,
    openStageUri,
    openBrowserLive,
    closeBrowserLive,
    openDesktopStage,
    closeStage,
    setStageMode,
    setStageKind,
    setStagePath,
    setStageUrl,
    requestStageReload,
    requestFilesReload,
    openPalette,
    closePalette,
    togglePalette,
    prefillComposer,
    consumeComposerPrefill,
    revealSessionInLeftRail,
  }
})
