import { defineStore } from 'pinia'
import { ref, reactive, computed, watch } from 'vue'
import { fetchJSON, fetchJSONV2, asArray } from '@/api/client'
import { apiBaseUrl } from '@/utils/desktop'
import { i18n } from '@/i18n'
import type { Session, TurnLog, StreamEvent, Agent, Skill, WorkerCard, AgentRun, UpdateSessionPayload, LLMModel, PendingMessage } from '@/types/mission'
import { useSkillsStore } from '@/stores/skills'

const base = apiBaseUrl()
const MODEL_KEY = 'teams-composer-model'
const EFFORT_KEY = 'teams-composer-effort'
const PLAN_MODE_KEY = 'teams-composer-plan-mode'

function encodeModelId(modelBaseId: string, effort: string): string {
  if (!effort || effort === 'off') return modelBaseId
  return `${modelBaseId}/${effort}`
}

function decodeModelId(modelId: string): { baseModelId: string; effort: string } {
  const parts = modelId.split('/')
  if (parts.length >= 3) {
    return { baseModelId: `${parts[0]}/${parts[1]}`, effort: parts[2] }
  }
  return { baseModelId: modelId, effort: '' }
}

interface TimelineItem {
  cursor: string
  sessionId: string
  runId: string
  turnId?: string
  type: string
  occurredAt: number
  payload?: unknown
  blocks?: Array<{ type: string; text?: string }>
}
interface TimelinePage {
  items: TimelineItem[]
  page: { hasNewer: boolean; newerCursor?: string }
}
function presentationEvents(item: TimelineItem): StreamEvent[] {
  const cursor = Number.parseInt(item.cursor, 10) || 0
  const baseEvent = {
    sessionId: item.sessionId,
    turnId: item.turnId,
    runId: item.runId,
    createdAt: new Date(item.occurredAt).toISOString(),
  }
  if (item.type === 'assistant') {
    return (item.blocks ?? []).flatMap((block): StreamEvent[] => {
      if (block.type !== 'thinking' && block.type !== 'text') return []
      return [{
        ...baseEvent,
        seq: cursor * 4 + (block.type === 'thinking' ? 0 : 1),
        type: block.type === 'thinking' ? 'agent.thinking' : 'agent.message',
        payload: { text: block.text ?? '' },
      }]
    })
  }
  return [{
    ...baseEvent,
    seq: cursor * 4,
    type: item.type === 'user' ? 'user.message' : item.type,
    payload: item.payload,
  }]
}

export const useSessionsStore = defineStore('sessions', () => {
  const sessions = ref<Session[]>([])
  const currentSessionId = ref<string | null>(null)
  const turns = ref<TurnLog[]>([])
  const streamEvents = ref<StreamEvent[]>([])
  const pendingMessages = ref<PendingMessage[]>([])
  const agents = ref<Agent[]>([])
  const skills = ref<Skill[]>([])
  const workers = ref<WorkerCard[]>([])
  const agentRuns = ref<AgentRun[]>([])

  const selectedModelId = ref(localStorage.getItem(MODEL_KEY) ?? '')
  const selectedEffort = ref(localStorage.getItem(EFFORT_KEY) ?? '')
  const selectedPlanMode = ref(localStorage.getItem(PLAN_MODE_KEY) === 'true')
  const selectedProjectId = ref<string | null>(null)
  const selectedAgentId = ref<string | null>(null)
  const composingNew = ref(true)
  const loading = ref(false)

  /** Keep Composer selection valid when the current model is removed; never auto-pick newly added models. */
  function syncModelSelection(models: LLMModel[], _previousIds?: Set<string>) {
    if (!models.length) {
      selectedModelId.value = ''
      selectedEffort.value = ''
      return
    }
    const ids = models.map((m) => m.id)
    const current = decodeModelId(selectedModelId.value)
    if (selectedModelId.value && ids.includes(current.baseModelId)) {
      // Selection still valid — leave Composer / session choice alone.
      return
    }
    // No selection or model was deleted — fall back to first available.
    const m = models[0]
    const efforts = m.availableEfforts && m.availableEfforts.length > 0 ? m.availableEfforts : ['off']
    selectedEffort.value = efforts[0]
    selectedModelId.value = encodeModelId(m.id, efforts[0])
  }

  watch(selectedModelId, (v) => {
    localStorage.setItem(MODEL_KEY, v)
    // Persist model change to current session (skip compose / missing session)
    if (composingNew.value || !currentSessionId.value) return
    const idx = sessions.value.findIndex((x) => x.id === currentSessionId.value)
    if (idx < 0) return
    sessions.value[idx] = { ...sessions.value[idx], modelId: v }
    void updateSession(currentSessionId.value, { modelId: v })
  })

  watch(selectedEffort, (v) => {
    localStorage.setItem(EFFORT_KEY, v)
  })

  watch(selectedPlanMode, (v) => {
    localStorage.setItem(PLAN_MODE_KEY, String(v))
    // Persist plan mode change to current session (skip compose / missing session)
    if (composingNew.value || !currentSessionId.value) return
    const idx = sessions.value.findIndex((x) => x.id === currentSessionId.value)
    if (idx < 0) return
    sessions.value[idx] = { ...sessions.value[idx], planMode: v }
    void updateSession(currentSessionId.value, { planMode: v })
  })

  watch(selectedAgentId, (v) => {
    // Persist agent change to current session (skip compose / missing session)
    if (composingNew.value || !currentSessionId.value || !v) return
    const idx = sessions.value.findIndex((x) => x.id === currentSessionId.value)
    if (idx < 0) return
    sessions.value[idx] = { ...sessions.value[idx], agentId: v }
    void updateSession(currentSessionId.value, { agentId: v })
  })

  let eventSource: EventSource | null = null
  /** Highest seq currently present in streamEvents (not "contiguous watermark"). */
  let lastSeq = 0
  let backfillInFlight: Promise<void> | null = null
  const knownSeqs = new Set<number>()

  const currentSession = computed(() =>
    sessions.value.find((t) => t.id === currentSessionId.value) ?? null,
  )

  const sessionsByProject = computed(() => {
    const map = new Map<string, Session[]>()
    const sorted = [...sessions.value].sort((a, b) => new Date(b.createdAt).getTime() - new Date(a.createdAt).getTime())
    for (const t of sorted) {
      const key = t.projectId ?? '__none__'
      if (!map.has(key)) map.set(key, [])
      map.get(key)!.push(t)
    }
    return map
  })

  /** Child turn IDs from delegate.started — not registered in engine cancel map. */
  const childTurnIds = computed(() => {
    const ids = new Set<string>()
    for (const ev of streamEvents.value) {
      if (ev.type !== 'delegate.started') continue
      const payload = ev.payload as { childTurnId?: string } | null
      const id = payload?.childTurnId
      if (id) ids.add(id)
    }
    return ids
  })

  /** Prefer root/parent running turns for cancel; fall back to any running turn. */
  const runningTurnId = computed(() => {
    const children = childTurnIds.value
    const root = turns.value.find((t) => t.status === 'running' && !children.has(t.id))
    if (root) return root.id
    const any = turns.value.find((t) => t.status === 'running')
    return any?.id ?? null
  })

  watch(runningTurnId, (id, prev) => {
    if (prev && !id && currentSessionId.value) {
      void loadPending(currentSessionId.value)
      void loadTurns(currentSessionId.value)
    }
  })

  async function loadCatalog() {
    try {
      agents.value = asArray(await fetchJSON<Agent[]>('/agents'))
    } catch {
      agents.value = []
    }
    try {
      skills.value = asArray(await fetchJSON<Skill[]>('/skills'))
    } catch {
      skills.value = []
    }
    // New compose (or empty selection) defaults to Team.
    if (!selectedAgentId.value || !agents.value.some((a) => a.id === selectedAgentId.value)) {
      selectedAgentId.value = defaultAgentId() || null
    }
  }

  function defaultAgentId(): string {
    const priority = ['team']
    for (const id of priority) {
      if (agents.value.find((a) => a.id === id && a.mode !== 'subagent')) return id
    }
    const primary = agents.value.find((a) => a.mode !== 'subagent')
    return primary?.id ?? agents.value[0]?.id ?? ''
  }

  async function loadSessions() {
    try {
      sessions.value = asArray(await fetchJSON<Session[]>('/sessions'))
      // Deep links select the session before the catalog arrives; keep the
      // project/agent in sync once it does so the workspace panels bind correctly.
      const current = sessions.value.find((x) => x.id === currentSessionId.value)
      if (current) {
        selectedProjectId.value = current.projectId ?? selectedProjectId.value
        selectedAgentId.value = current.agentId ?? selectedAgentId.value
      }
      try {
        const { useOpenSessionTabsStore } = await import('@/stores/openSessionTabs')
        useOpenSessionTabsStore().prune(
          new Set(
            sessions.value
              .filter((s) => s.status !== 'archived')
              .map((s) => s.id),
          ),
        )
      } catch {
        /* open tabs optional */
      }
      try {
        const { useWeixinStore } = await import('@/stores/weixin')
        await useWeixinStore().refreshBindings()
      } catch {
        /* weixin optional */
      }
    } catch (e) {
      sessions.value = []
    }
  }

  async function createSession(
    content: string,
    projectId?: string | null,
    attachments?: Array<{
      type: string
      name?: string
      mimeType?: string
      data: string
    }>,
    opts?: { agentId?: string; title?: string; skipAutoTitle?: boolean; planMode?: boolean },
  ) {
    loading.value = true
    try {
      const agentId = opts?.agentId || selectedAgentId.value || defaultAgentId()
      if (!agentId) {
        throw new Error(i18n.global.t('sessions.noAgent'))
      }
      const body: Record<string, unknown> = {
        agentId,
        modelId: selectedModelId.value,
        content,
        projectId: projectId ?? undefined,
        planMode: opts?.planMode ?? selectedPlanMode.value,
      }
      if (opts?.title) body.title = opts.title
      if (opts?.skipAutoTitle) body.skipAutoTitle = true
      if (attachments?.length) body.attachments = attachments
      const t = await fetchJSON<Session>('/sessions', {
        method: 'POST',
        body: JSON.stringify(body),
      })
      sessions.value = [t, ...sessions.value.filter((x) => x.id !== t.id)]
      currentSessionId.value = t.id
      selectedProjectId.value = t.projectId ?? null
      selectedAgentId.value = t.agentId ?? agentId
      composingNew.value = false
      resetStreamState()
      turns.value = []
      try {
        const { useOpenSessionTabsStore } = await import('@/stores/openSessionTabs')
        useOpenSessionTabsStore().open(t.id)
      } catch {
        /* open tabs optional */
      }
      // Poll history before SSE — same order as selectSession — so turn.started
      // is never missing when ask_user / permission cards arrive on a busy stream.
      await loadSessionEvents(t.id)
      subscribeEvents(t.id)
      void pollSession(t.id)
      void loadTurns(t.id)
      try {
        const { useSessionActivityStore } = await import('@/stores/sessionActivity')
        void useSessionActivityStore().refresh()
      } catch {
        /* optional */
      }
      return t
    } finally {
      loading.value = false
    }
  }

  async function updateSession(id: string, payload: UpdateSessionPayload) {
    try {
      const t = await fetchJSON<Session>(`/sessions/${id}`, {
        method: 'PATCH',
        body: JSON.stringify(payload),
      })
      const idx = sessions.value.findIndex((x) => x.id === id)
      if (idx >= 0) sessions.value[idx] = t
      if (t.status === 'archived') {
        try {
          const { useOpenSessionTabsStore } = await import('@/stores/openSessionTabs')
          useOpenSessionTabsStore().remove(id)
        } catch {
          /* open tabs optional */
        }
      }
    } catch (e) {
      // Stale session id / DB switch must not crash the app (e.g. after saving a provider
      // syncModelSelection PATCHes the current session and may 404).
      console.warn('[updateSession]', id, e)
      const msg = e instanceof Error ? e.message : ''
      if (msg.includes('record not found') || msg.includes('not found')) {
        if (currentSessionId.value === id) {
          sessions.value = sessions.value.filter((s) => s.id !== id)
          startCompose()
        }
        try {
          const { useOpenSessionTabsStore } = await import('@/stores/openSessionTabs')
          useOpenSessionTabsStore().remove(id)
        } catch {
          /* open tabs optional */
        }
        return
      }
      throw e
    }
  }

  async function deleteSession(id: string) {
    await fetchJSON(`/sessions/${id}`, { method: 'DELETE' })
    sessions.value = sessions.value.filter((t) => t.id !== id)
    try {
      const { useOpenSessionTabsStore } = await import('@/stores/openSessionTabs')
      useOpenSessionTabsStore().remove(id)
    } catch {
      /* open tabs optional */
    }
    if (currentSessionId.value === id) {
      startCompose()
    }
  }

  function removeSessionsForProject(projectId: string) {
    const removed = new Set(
      sessions.value.filter((s) => s.projectId === projectId).map((s) => s.id),
    )
    sessions.value = sessions.value.filter((s) => s.projectId !== projectId)
    if (selectedProjectId.value === projectId) {
      selectedProjectId.value = null
    }
    if (removed.size) {
      void import('@/stores/openSessionTabs').then(({ useOpenSessionTabsStore }) => {
        const tabs = useOpenSessionTabsStore()
        for (const id of removed) tabs.remove(id)
      }).catch(() => { /* open tabs optional */ })
    }
    if (currentSessionId.value && removed.has(currentSessionId.value)) {
      startCompose()
    }
  }

  async function loadTurns(sessionId: string) {
    try {
      turns.value = asArray(await fetchJSON<TurnLog[]>(`/sessions/${sessionId}/turns`))
      console.log('[loadTurns] turns for', sessionId, ':', turns.value)
    } catch (e) {
      console.error('[loadTurns] failed for', sessionId, e)
      turns.value = []
    }
  }

  async function loadPending(sessionId?: string | null) {
    const sid = sessionId ?? currentSessionId.value
    if (!sid) {
      pendingMessages.value = []
      return
    }
    try {
      pendingMessages.value = asArray(await fetchJSON<PendingMessage[]>(`/sessions/${sid}/pending`))
    } catch (e) {
      console.error('[loadPending] failed for', sid, e)
      pendingMessages.value = []
    }
  }

  async function enqueuePending(
    userInput: string,
    attachments?: Array<{
      type: string
      name?: string
      mimeType?: string
      data: string
    }>,
  ) {
    const sid = currentSessionId.value
    const hasAtts = Boolean(attachments?.length)
    if (!sid || (!userInput.trim() && !hasAtts) || loading.value) return
    loading.value = true
    try {
      const body: Record<string, unknown> = { content: userInput.trim() }
      if (selectedAgentId.value) body.agentId = selectedAgentId.value
      body.modelId = selectedModelId.value
      if (hasAtts) body.attachments = attachments
      await fetchJSON(`/sessions/${sid}/pending`, {
        method: 'POST',
        body: JSON.stringify(body),
      })
      await loadPending(sid)
    } finally {
      loading.value = false
    }
  }

  async function updatePending(id: string, content: string) {
    const sid = currentSessionId.value
    if (!sid) return
    await fetchJSON(`/sessions/${sid}/pending/${id}`, {
      method: 'PATCH',
      body: JSON.stringify({ content }),
    })
    await loadPending(sid)
  }

  async function deletePending(id: string) {
    const sid = currentSessionId.value
    if (!sid) return
    await fetchJSON(`/sessions/${sid}/pending/${id}`, { method: 'DELETE' })
    await loadPending(sid)
  }

  async function clearPending() {
    const sid = currentSessionId.value
    if (!sid) return
    await fetchJSON(`/sessions/${sid}/pending/clear`, { method: 'POST' })
    await loadPending(sid)
  }

  async function reorderPending(ids: string[]) {
    const sid = currentSessionId.value
    if (!sid) return
    pendingMessages.value = asArray(
      await fetchJSON<PendingMessage[]>(`/sessions/${sid}/pending/order`, {
        method: 'PUT',
        body: JSON.stringify({ ids }),
      }),
    )
  }

  async function steerPending(id: string) {
    const sid = currentSessionId.value
    if (!sid) return
    const res = await fetchJSON<{ status?: string; pending?: PendingMessage[] }>(
      `/sessions/${sid}/pending/${id}/steer`,
      { method: 'POST' },
    )
    if (Array.isArray(res?.pending)) {
      pendingMessages.value = res.pending
    } else {
      await loadPending(sid)
    }
    await loadTurns(sid)
  }

  async function sendTurn(
    userInput: string,
    attachments?: Array<{
      type: string
      name?: string
      mimeType?: string
      data: string
    }>,
    opts?: { snapshotPaths?: string[] },
  ) {
    const hasAtts = Boolean(attachments?.length)
    if (!currentSessionId.value || (!userInput.trim() && !hasAtts) || loading.value) return
    loading.value = true
    try {
      const body: Record<string, unknown> = { userInput: userInput.trim() }
      if (selectedAgentId.value) body.agentId = selectedAgentId.value
      body.modelId = selectedModelId.value
      if (hasAtts) body.attachments = attachments
      if (opts?.snapshotPaths?.length) body.snapshotPaths = opts.snapshotPaths
      await fetchJSON(`/sessions/${currentSessionId.value}/turns`, {
        method: 'POST',
        body: JSON.stringify(body),
      })
      // Refresh turns so runningTurnId is set while waiting (e.g. for approvals).
      await loadTurns(currentSessionId.value)
      const idx = sessions.value.findIndex((x) => x.id === currentSessionId.value)
      if (idx >= 0 && sessions.value[idx].status !== 'active') {
        sessions.value[idx] = { ...sessions.value[idx], status: 'active' }
      }
      pollSession(currentSessionId.value)
    } finally {
      loading.value = false
    }
  }

  async function cancelTurn(turnId: string) {
    const sid = currentSessionId.value
    if (!sid) return
    const markCancelled = (id: string) => {
      turns.value = turns.value.map((t) =>
        t.id === id && t.status === 'running' ? { ...t, status: 'cancelled' } : t,
      )
    }
    // Optimistic: clear Composer "running" immediately even if the server is slow
    // to persist cancel (or a blocked turn goroutine lags behind).
    markCancelled(turnId)
    await fetchJSON(`/sessions/${sid}/turns/${turnId}`, { method: 'DELETE' })
    await loadTurns(sid)
    // Heal zombie child turns left "running" after parent cancel (pre-fix race).
    const leftovers = turns.value.filter((t) => t.status === 'running')
    for (const t of leftovers) {
      try {
        await fetchJSON(`/sessions/${sid}/turns/${t.id}`, { method: 'DELETE' })
      } catch {
        /* ignore */
      }
    }
    if (leftovers.length) await loadTurns(sid)
    // Old backends (or a stuck goroutine) may still report "running" after DELETE.
    // Keep Composer unlocked so Stop does not appear ineffective.
    for (const t of turns.value) {
      if (t.status === 'running' && (t.id === turnId || leftovers.some((x) => x.id === t.id))) {
        markCancelled(t.id)
      }
    }
  }

  async function resumeTurn(turnId: string) {
    await fetchJSON(`/sessions/${currentSessionId.value}/turns/${turnId}/resume`, { method: 'POST' })
    await loadTurns(currentSessionId.value!)
  }

  async function pollSession(id: string) {
    const tick = async () => {
      if (currentSessionId.value !== id) return
      try {
        const t = await fetchJSON<Session>(`/sessions/${id}`)
        const idx = sessions.value.findIndex((x) => x.id === id)
        if (idx >= 0) {
          sessions.value[idx] = t
        } else {
          sessions.value = [t, ...sessions.value]
        }
        if (t.status === 'completed' || t.status === 'failed') return
      } catch {
        /* ignore */
      }
      setTimeout(tick, 800)
    }
    void tick()
  }

  function resetStreamState() {
    streamEvents.value = []
    lastSeq = 0
    knownSeqs.clear()
  }

  /** Merge events by seq (fills holes). Returns whether the timeline changed. */
  function mergeStreamEvents(events: StreamEvent[]): boolean {
    if (!Array.isArray(events) || events.length === 0) return false
    let changed = false
    let pendingDirty = false
    for (const ev of events) {
      if (!ev || typeof ev.seq !== 'number') continue
      if (knownSeqs.has(ev.seq)) continue
      knownSeqs.add(ev.seq)
      streamEvents.value.push(ev)
      if (ev.seq > lastSeq) lastSeq = ev.seq
      changed = true
      if (
        ev.type === 'user.message' ||
        ev.type === 'turn.ended' ||
        ev.type === 'turn.failed' ||
        ev.type === 'session.completed'
      ) {
        pendingDirty = true
      }
    }
    if (changed) {
      streamEvents.value.sort((a, b) => a.seq - b.seq)
      hydrateDecidedApprovals(streamEvents.value)
    }
    // Soft-steer inject publishes user.message after ClaimSteering deletes the
    // row. Drain-started turns do the same. Reload here (SSE and backfill) so
    // the composer queue drops the item immediately — runningTurnId going
    // null can miss when the next queued turn starts in the same tick, or
    // when loadTurns races ahead of the DB status write.
    if (pendingDirty && currentSessionId.value) {
      void loadPending(currentSessionId.value)
    }
    return changed
  }

  async function loadSessionEvents(sessionId: string) {
    try {
      let after = Math.floor(lastSeq / 4)
      for (;;) {
        const page = await fetchJSONV2<TimelinePage>(`/sessions/${sessionId}/timeline?after=${after}&limit=500`)
        if (currentSessionId.value !== sessionId) return
        mergeStreamEvents(page.items.flatMap(presentationEvents))
        if (!page.page.hasNewer || !page.page.newerCursor) break
        const next = Number.parseInt(page.page.newerCursor, 10)
        if (!Number.isFinite(next) || next <= after) break
        after = next
      }
    } catch (e) {
      console.error('[loadSessionEvents] failed for', sessionId, e)
    }
  }

  /** Heal dropped SSE frames (non-blocking publish buffer) via poll. */
  function backfillSessionEvents(sessionId: string) {
    if (backfillInFlight) return backfillInFlight
    backfillInFlight = (async () => {
      try {
        await loadSessionEvents(sessionId)
      } finally {
        backfillInFlight = null
      }
    })()
    return backfillInFlight
  }

  function subscribeEvents(sessionId: string) {
    eventSource?.close()
    const url = `${base}/api/v2/sessions/${sessionId}/timeline/stream?after=${Math.floor(lastSeq / 4)}`
    eventSource = new EventSource(url)
    eventSource.addEventListener('timeline', (ev) => {
      try {
        const parsed = JSON.parse((ev as MessageEvent).data) as TimelineItem
        for (const event of presentationEvents(parsed)) pushEvent(event)
      } catch {
        /* ignore */
      }
    })
    eventSource.onerror = () => {
      // Browser will retry EventSource; also heal any seq holes from drops.
      if (currentSessionId.value === sessionId) {
        void backfillSessionEvents(sessionId)
      }
    }
  }

  function pushEvent(parsed: StreamEvent) {
    if (!parsed || typeof parsed.seq !== 'number') return
    if (knownSeqs.has(parsed.seq)) return

    mergeStreamEvents([parsed])

    if (
      parsed.type === 'permission.decided' ||
      parsed.type === 'tool.running' ||
      parsed.type === 'tool.completed' ||
      parsed.type === 'tool.error'
    ) {
      hydrateDecidedApprovals(streamEvents.value)
    }
    // Keep turn list in sync so runningTurnId stays accurate during approvals.
    if (parsed.type === 'turn.started' || parsed.type === 'turn.ended' || parsed.type === 'turn.failed') {
      const sid = currentSessionId.value
      if (sid) void loadTurns(sid)
    }

    // Seq is process-global (holes across sessions are normal). When an interactive
    // card arrives, poll once so a dropped turn.started still lands in turnMap.
    if (
      (parsed.type === 'ask_user.pending' || parsed.type === 'permission.ask') &&
      currentSessionId.value
    ) {
      void backfillSessionEvents(currentSessionId.value)
    }
  }

  const decidedApprovalIds = reactive(new Set<string>())

  /** Resolve approval IDs that are no longer actionable from the event stream.
   *  Covers: permission.decided events, and historical asks whose tool call already
   *  reached running/completed/error (before decided events existed). */
  function collectDecidedApprovalIds(events: StreamEvent[]): Set<string> {
    const decided = new Set<string>()
    const askByCallId = new Map<string, string>()
    let lastPending: { callId: string; name: string; description: string } | null = null

    for (const e of events) {
      const p = e.payload as Record<string, unknown> | null
      if (e.type === 'tool.pending') {
        const callId = String(p?.callId ?? '')
        if (callId) {
          lastPending = {
            callId,
            name: String(p?.name ?? ''),
            description: String(p?.description ?? ''),
          }
        }
        continue
      }
      if (e.type === 'permission.ask') {
        const approvalId = String(p?.approvalId ?? p?.id ?? '')
        if (!approvalId) continue
        const callId = String(p?.callId ?? '')
        if (callId) {
          askByCallId.set(callId, approvalId)
        } else if (
          lastPending &&
          lastPending.name === String(p?.tool ?? p?.name ?? '') &&
          lastPending.description === String(p?.description ?? '')
        ) {
          askByCallId.set(lastPending.callId, approvalId)
        }
        continue
      }
      if (e.type === 'permission.decided') {
        const approvalId = String(p?.approvalId ?? p?.id ?? '')
        if (approvalId) decided.add(approvalId)
        continue
      }
      if (e.type === 'tool.running' || e.type === 'tool.completed' || e.type === 'tool.error') {
        const callId = String(p?.callId ?? '')
        const approvalId = callId ? askByCallId.get(callId) : undefined
        if (approvalId) decided.add(approvalId)
      }
    }
    return decided
  }

  function hydrateDecidedApprovals(events: StreamEvent[]) {
    for (const id of collectDecidedApprovalIds(events)) {
      decidedApprovalIds.add(id)
    }
  }

  async function decideApproval(approvalId: string, approved: boolean, scope: 'once' | 'session' = 'once') {
    await fetchJSON(`/approvals/${approvalId}/decide`, {
      method: 'POST',
      body: JSON.stringify({ approved, scope }),
    })
    decidedApprovalIds.add(approvalId)
  }

  async function resolveAskUser(askId: string, answer: string) {
    await fetchJSON(`/asks/${askId}/resolve`, {
      method: 'POST',
      body: JSON.stringify({ answer }),
    })
  }

  const pendingApprovals = computed(() =>
    streamEvents.value.filter((e) => {
      if (e.type !== 'permission.ask') return false
      const p = e.payload as Record<string, unknown> | null
      const id = String(p?.approvalId ?? p?.id ?? '')
      return id && !decidedApprovalIds.has(id)
    }),
  )

  const pendingAsks = computed(() =>
    streamEvents.value.filter((e) => e.type === 'ask_user.pending'),
  )

  const resolvedAskCallIds = computed(() => {
    const ids = new Set<string>()
    for (const e of streamEvents.value) {
      if (e.type !== 'tool.completed') continue
      const p = e.payload as Record<string, unknown> | null
      if (p?.name === 'ask_user' && typeof p?.callId === 'string') {
        ids.add(p.callId)
      }
    }
    return ids
  })

  async function selectSession(id: string) {
    currentSessionId.value = id
    composingNew.value = false
    const t = sessions.value.find((x) => x.id === id)
    selectedProjectId.value = t?.projectId ?? null
    selectedAgentId.value = t?.agentId ?? null
    selectedPlanMode.value = t?.planMode ?? false
    if (t?.modelId) {
      const decoded = decodeModelId(t.modelId)
      selectedModelId.value = t.modelId
      if (decoded.effort) {
        selectedEffort.value = decoded.effort
      }
    }
    try {
      const { useOpenSessionTabsStore } = await import('@/stores/openSessionTabs')
      useOpenSessionTabsStore().open(id)
    } catch {
      /* open tabs optional */
    }
    resetStreamState()
    turns.value = []
    decidedApprovalIds.clear()
    await loadSessionEvents(id)
    subscribeEvents(id)
    void pollSession(id)
    void loadTurns(id)
    void loadPending(id)
  }

  function startCompose(projectId?: string | null) {
    composingNew.value = true
    currentSessionId.value = null
    selectedProjectId.value = projectId ?? null
    selectedAgentId.value = defaultAgentId() || 'team'
    selectedPlanMode.value = localStorage.getItem(PLAN_MODE_KEY) === 'true'
    resetStreamState()
    turns.value = []
    pendingMessages.value = []
    eventSource?.close()
  }

  return {
    sessions,
    currentSessionId,
    currentSession,
    turns,
    streamEvents,
    agents,
    skills,
    workers,
    agentRuns,
    selectedModelId,
    selectedEffort,
    selectedPlanMode,
    selectedProjectId,
    selectedAgentId,
    composingNew,
    loading,
    runningTurnId,
    sessionsByProject,
    loadCatalog,
    loadSessions,
    createSession,
    updateSession,
    deleteSession,
    removeSessionsForProject,
    loadTurns,
    loadPending,
    enqueuePending,
    updatePending,
    deletePending,
    clearPending,
    reorderPending,
    steerPending,
    sendTurn,
    cancelTurn,
    resumeTurn,
    selectSession,
    startCompose,
    decideApproval,
    resolveAskUser,
    pendingApprovals,
    pendingAsks,
    pendingMessages,
    resolvedAskCallIds,
    decidedApprovalIds,
    syncModelSelection,
  }
})
