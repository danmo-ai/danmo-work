<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import {
  Document,
  FolderChecked,
  MagicStick,
  Terminal,
  Library,
  Grid,
  ListOrdered,
  Monitor,
} from '@danqing/dq-shell'
import PlanPanel from '@/components/center/PlanPanel.vue'
import FileTree from '@/components/center/FileTree.vue'
import MemoryPanel from '@/components/center/MemoryPanel.vue'
import TablesPanel from '@/components/center/TablesPanel.vue'
import ChangesPanel from '@/components/center/ChangesPanel.vue'
import TerminalPanel from '@/components/center/TerminalPanel.vue'
import TrajectoryPanel from '@/components/center/TrajectoryPanel.vue'
import FileStage from '@/components/office/FileStage.vue'
import BrowserLiveSurface from '@/components/office/BrowserLiveSurface.vue'
import DesktopPanel from '@/components/center/DesktopPanel.vue'
import type { ElementAttachment } from '@/types/element-attachment'
import type { CodeSelectionAttachment } from '@/types/code-attachment'
import type { OfficeEditAttachment } from '@/types/office-edit-attachment'
import type { StreamEvent, TurnLog } from '@/types/mission'
import type { RightWorkspaceTab } from '@/stores/workspaceUi'
import { useWorkspaceUiStore } from '@/stores/workspaceUi'
import { useResizableWidth } from '@/composables/useResizableWidth'
import { planProgressFromEvents } from '@/utils/plan-from-stream'

export type RightTab = RightWorkspaceTab

const props = defineProps<{
  streamEvents: StreamEvent[]
  turns: TurnLog[]
  planTurnId?: string | null
  projectId: string | null
  agentId?: string | null
  changesCount?: number
}>()

const rightTab = defineModel<RightTab>('tab', { required: true })

const emit = defineEmits<{
  openInOffice: [path: string]
  attachElement: [att: ElementAttachment]
  attachCodeSelection: [att: CodeSelectionAttachment]
  attachOfficeEdit: [att: OfficeEditAttachment]
  attachConsole: [text: string]
  collapse: []
}>()

const { t } = useI18n()
const workspaceUi = useWorkspaceUiStore()
const fileTreeRef = ref<InstanceType<typeof FileTree> | null>(null)
const changesPanelRef = ref<InstanceType<typeof ChangesPanel> | null>(null)
const memoryPanelRef = ref<InstanceType<typeof MemoryPanel> | null>(null)
const tablesPanelRef = ref<InstanceType<typeof TablesPanel> | null>(null)
const terminalPanelRef = ref<InstanceType<typeof TerminalPanel> | null>(null)

/** Default to ~38% of the viewport so all three columns stay usable. */
const defaultPanelWidth =
  typeof window !== 'undefined'
    ? Math.min(640, Math.max(340, Math.round(window.innerWidth * 0.38)))
    : 640

const { width: panelWidth, onResizePointerDown } = useResizableWidth(
  'app-right-panel-width',
  defaultPanelWidth,
  340,
  960,
  'right',
)
const { width: treeWidth, onResizePointerDown: onTreeResizePointerDown } = useResizableWidth(
  'app-files-tree-width',
  210,
  140,
  420,
  'left',
)

/** Browser tab: live agent browser or the sandbox desktop. */
const browserState = ref({ status: '', label: '', pageTitle: '', pageUrl: '' })
const browserSessionId = computed(() => workspaceUi.browserSessionId)
const browserView = computed({
  get: () => workspaceUi.browserView,
  set: (view: 'live' | 'desktop') => { workspaceUi.browserView = view },
})

const stage = computed(() => workspaceUi.stage)

watch(rightTab, async (tab) => {
  if (tab === 'terminal') {
    await nextTick()
    requestAnimationFrame(() => terminalPanelRef.value?.refit?.())
  }
  if (tab === 'files') {
    await nextTick()
    fileTreeRef.value?.refresh?.()
  }
  if (tab === 'changes') changesPanelRef.value?.refresh?.()
  if (tab === 'memory') memoryPanelRef.value?.refresh?.()
  if (tab === 'tables') tablesPanelRef.value?.refresh?.()
})

watch(
  () => workspaceUi.filesReloadToken,
  async () => {
    if (!props.projectId) return
    await nextTick()
    fileTreeRef.value?.refresh?.()
  },
)

const planProgress = computed(() => planProgressFromEvents(props.streamEvents, props.planTurnId ?? null))

/** Every panel that can be opened from the + menu. */
const allTabs = computed(() => [
  {
    value: 'plan' as const,
    label: t('sessions.tabPlan'),
    icon: MagicStick,
    badge: planProgress.value.total > 0
      ? `${planProgress.value.completed}/${planProgress.value.total}`
      : undefined,
  },
  { value: 'files' as const, label: t('sessions.tabFiles'), icon: Document },
  { value: 'tables' as const, label: t('sessions.tabTables'), icon: Grid },
  {
    value: 'memory' as const,
    label: t('sessions.tabMemory'),
    icon: Library,
    badge: workspaceUi.memoryCount > 0 ? workspaceUi.memoryCount : undefined,
  },
  {
    value: 'changes' as const,
    label: t('sessions.tabChanges'),
    icon: FolderChecked,
    badge: props.changesCount && props.changesCount > 0 ? props.changesCount : undefined,
  },
  { value: 'terminal' as const, label: t('sessions.tabTerminal'), icon: Terminal },
  {
    value: 'browser' as const,
    label: t('sessions.tabBrowser'),
    icon: Monitor,
    dot: !!browserSessionId.value,
  },
  { value: 'trajectory' as const, label: t('sessions.tabTrajectory'), icon: ListOrdered },
])

/** Open tabs, in the order the user opened them. */
const openTabItems = computed(() =>
  workspaceUi.rightOpenTabs
    .map((tab) => allTabs.value.find((item) => item.value === tab))
    .filter((item): item is (typeof allTabs.value)[number] => !!item),
)

/** True when the active tab is still open (false after closing the last tab). */
const activeTabOpen = computed(() => workspaceUi.rightOpenTabs.includes(rightTab.value))

function selectTab(tab: RightWorkspaceTab) {
  workspaceUi.openRightTab(tab)
}

function addPanelTab(command: string | number) {
  if (typeof command === 'string') workspaceUi.openRightTab(command as RightWorkspaceTab)
}

function closeTab(tab: RightWorkspaceTab) {
  workspaceUi.closeRightTab(tab)
}

function isTabOpen(tab: RightWorkspaceTab) {
  return workspaceUi.rightOpenTabs.includes(tab)
}

function onTabKeydown(event: KeyboardEvent, index: number) {
  const last = openTabItems.value.length - 1
  if (last < 0) return
  let next = index
  if (event.key === 'ArrowRight') next = index === last ? 0 : index + 1
  else if (event.key === 'ArrowLeft') next = index === 0 ? last : index - 1
  else if (event.key === 'Home') next = 0
  else if (event.key === 'End') next = last
  else return
  event.preventDefault()
  workspaceUi.openRightTab(openTabItems.value[next].value)
  const buttons = (event.currentTarget as HTMLElement)
    .parentElement
    ?.parentElement
    ?.querySelectorAll<HTMLElement>('[role="tab"]')
  buttons?.[next]?.focus()
}

const emptyFileHint = computed(() =>
  props.projectId ? t('sessions.filesPickHint') : t('sessions.noProjectLinked'),
)

defineExpose({
  changesPanelRef,
  refreshChanges: () => changesPanelRef.value?.refresh?.(),
  refreshMemory: () => memoryPanelRef.value?.refresh?.(),
  refreshTables: () => tablesPanelRef.value?.refresh?.(),
})
</script>

<template>
  <aside class="right-workspace" :style="{ width: panelWidth + 'px' }" :aria-label="t('sessions.rightWorkspace')">
    <button
      type="button"
      class="right-workspace__resize"
      :aria-label="t('common.resizeWidth')"
      @pointerdown="onResizePointerDown"
    />
    <header class="right-workspace__head">
      <div class="right-workspace__tabs" role="tablist" :aria-label="t('sessions.rightWorkspace')">
        <div
          v-for="(item, index) in openTabItems"
          :key="item.value"
          class="right-workspace__tab"
          :class="{ 'is-active': rightTab === item.value }"
        >
          <button
            type="button"
            role="tab"
            class="right-workspace__tab-main"
            :aria-selected="rightTab === item.value"
            :aria-label="item.label"
            :title="item.label"
            :tabindex="rightTab === item.value ? 0 : -1"
            @click="selectTab(item.value)"
            @keydown="onTabKeydown($event, index)"
          >
            <component :is="item.icon" class="right-workspace__tab-icon" :size="15" :stroke-width="2" aria-hidden="true" />
            <span class="right-workspace__tab-label">{{ item.label }}</span>
            <span v-if="item.badge != null" class="right-workspace__tab-badge">{{ item.badge }}</span>
            <span v-if="item.dot" class="right-workspace__tab-dot" aria-hidden="true" />
          </button>
          <button
            type="button"
            class="right-workspace__tab-close"
            :aria-label="t('sessions.closePanel', { name: item.label })"
            :title="t('sessions.closePanel', { name: item.label })"
            @click.stop="closeTab(item.value)"
          >
            <svg viewBox="0 0 24 24" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true">
              <line x1="18" y1="6" x2="6" y2="18" />
              <line x1="6" y1="6" x2="18" y2="18" />
            </svg>
          </button>
        </div>
      </div>
        <DqDropdown class="right-workspace__add" @command="addPanelTab">
          <button
            type="button"
            class="right-workspace__add-btn"
            :aria-label="t('sessions.addPanel')"
            :title="t('sessions.addPanel')"
          >
            <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true">
              <path d="M12 5v14M5 12h14" />
            </svg>
          </button>
          <template #dropdown>
            <DqDropdownMenu>
              <DqDropdownItem v-for="item in allTabs" :key="item.value" :command="item.value">
                <span class="right-workspace__menu-item" :class="{ 'is-open': isTabOpen(item.value) }">
                  <component :is="item.icon" :size="15" :stroke-width="2" aria-hidden="true" />
                  <span class="right-workspace__menu-label">{{ item.label }}</span>
                  <span v-if="item.dot" class="right-workspace__tab-dot" aria-hidden="true" />
                  <svg
                    v-if="isTabOpen(item.value)"
                    class="right-workspace__menu-check"
                    viewBox="0 0 16 16"
                    width="13"
                    height="13"
                    fill="none"
                    aria-hidden="true"
                  >
                    <path d="M3.5 8.5l3 3 6-6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" />
                  </svg>
                </span>
              </DqDropdownItem>
            </DqDropdownMenu>
          </template>
        </DqDropdown>
      <button
        type="button"
        class="right-workspace__collapse"
        :aria-label="t('sessions.collapseRightPanel')"
        :title="t('sessions.collapseRightPanel')"
        @click="emit('collapse')"
      >
        <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <polyline points="9 18 15 12 9 6" />
        </svg>
      </button>
    </header>

    <div class="right-workspace__body">
      <div v-if="!activeTabOpen" class="right-workspace__empty-state">
        <p>{{ t('sessions.noRightTabs') }}</p>
        <button type="button" class="right-workspace__empty-add" @click="workspaceUi.openRightTab('plan')">
          {{ t('sessions.addPanel') }}
        </button>
      </div>

      <PlanPanel v-if="activeTabOpen && rightTab === 'plan'" :stream-events="streamEvents" :plan-turn-id="planTurnId" />

      <div v-show="activeTabOpen && rightTab === 'files'" class="files-split">
        <div class="files-split__tree" :style="{ width: treeWidth + 'px' }">
          <FileTree
            v-if="projectId"
            ref="fileTreeRef"
            :project-id="projectId"
            :active-path="stage?.path ?? null"
            @select-file="emit('openInOffice', $event)"
          />
          <div v-else class="right-workspace__empty">{{ t('sessions.noProjectLinked') }}</div>
          <button
            type="button"
            class="files-split__resize"
            :aria-label="t('common.resizeWidth')"
            @pointerdown="onTreeResizePointerDown"
          />
        </div>
        <div class="files-split__viewer">
          <FileStage
            v-if="stage && projectId"
            :project-id="projectId"
            @attach-element="emit('attachElement', $event)"
            @attach-console="emit('attachConsole', $event)"
            @attach-code-selection="emit('attachCodeSelection', $event)"
            @attach-office-edit="emit('attachOfficeEdit', $event)"
          />
          <div v-else class="right-workspace__empty files-split__placeholder">
            <Document :size="22" :stroke-width="1.6" aria-hidden="true" />
            <p>{{ emptyFileHint }}</p>
          </div>
        </div>
      </div>

      <ChangesPanel v-if="activeTabOpen && rightTab === 'changes'" ref="changesPanelRef" />

      <TablesPanel
        v-if="activeTabOpen && rightTab === 'tables'"
        ref="tablesPanelRef"
        :project-id="projectId"
        :agent-id="agentId ?? null"
      />

      <MemoryPanel
        v-if="activeTabOpen && rightTab === 'memory'"
        ref="memoryPanelRef"
        :project-id="projectId"
        :agent-id="agentId ?? null"
        :stream-events="streamEvents"
        @loaded="workspaceUi.memoryCount = $event"
      />

      <template v-if="activeTabOpen && rightTab === 'terminal'">
        <div v-if="!projectId" class="right-workspace__empty">{{ t('sessions.noProjectLinked') }}</div>
        <TerminalPanel
          v-else
          ref="terminalPanelRef"
          class="right-workspace__terminal"
          :key="projectId"
          :project-id="projectId"
          :active="true"
        />
      </template>

      <div v-show="activeTabOpen && rightTab === 'browser'" class="browser-tab">
        <div class="browser-tab__bar">
          <div class="browser-tab__modes" role="group" :aria-label="t('sessions.tabBrowser')">
            <button
              type="button"
              class="browser-tab__mode"
              :class="{ 'is-active': browserView === 'live' }"
              @click="browserView = 'live'"
            >
              {{ t('sessions.visualStage.browser') }}
            </button>
            <button
              type="button"
              class="browser-tab__mode"
              :class="{ 'is-active': browserView === 'desktop' }"
              @click="browserView = 'desktop'"
            >
              {{ t('sessions.tabDesktop') }}
            </button>
          </div>
          <template v-if="browserView === 'live' && browserSessionId">
            <span class="browser-tab__status-dot" :class="`is-${browserState.status}`" aria-hidden="true" />
            <span class="browser-tab__page" :title="browserState.pageUrl">
              {{ browserState.pageTitle || browserState.pageUrl || t('sessions.browserLive.noPage') }}
            </span>
            <span class="browser-tab__status">{{ browserState.label }}</span>
            <button type="button" class="browser-tab__close" @click="workspaceUi.closeBrowserLive()">
              {{ t('office.close') }}
            </button>
          </template>
        </div>
        <BrowserLiveSurface
          v-if="browserView === 'live' && browserSessionId"
          :key="browserSessionId"
          :session-id="browserSessionId"
          :active="rightTab === 'browser'"
          @status-state="browserState = $event"
        />
        <div v-else-if="browserView === 'live'" class="right-workspace__empty files-split__placeholder">
          <Monitor :size="22" :stroke-width="1.6" aria-hidden="true" />
          <p>{{ t('sessions.browserEmpty') }}</p>
        </div>
        <DesktopPanel v-else :project-id="projectId" :active="rightTab === 'browser'" />
      </div>

      <TrajectoryPanel
        v-if="activeTabOpen && rightTab === 'trajectory'"
        :stream-events="streamEvents"
        :turns="turns"
      />
    </div>
  </aside>
</template>

<style scoped>
.right-workspace {
  position: relative;
  display: flex;
  flex-direction: column;
  flex: 0 0 auto;
  min-width: 0;
  min-height: 0;
  max-width: 60vw;
  height: 100%;
  border-left: 1px solid var(--dq-shell-divider);
  background: color-mix(in srgb, var(--dq-shell-sidebar-bg, var(--dq-bg-elevated)) 55%, var(--dq-bg-base));
}

.right-workspace__resize {
  position: absolute;
  top: 0;
  left: -6px;
  z-index: 6;
  width: 12px;
  height: 100%;
  padding: 0;
  border: none;
  background: transparent;
  cursor: col-resize;
}

.right-workspace__resize::after {
  content: '';
  position: absolute;
  top: 12%;
  bottom: 12%;
  left: 50%;
  width: 2px;
  transform: translateX(-50%);
  border-radius: 1px;
  background: transparent;
  transition: background 0.15s ease;
}

.right-workspace__resize:hover::after,
body.app-is-resizing .right-workspace__resize::after {
  background: color-mix(in srgb, var(--dq-accent) 45%, transparent);
}

.right-workspace__head {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  gap: 4px;
  padding: 6px 6px 6px 8px;
  border-bottom: 1px solid var(--dq-shell-divider);
}

.right-workspace__tabs {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-wrap: nowrap;
  align-items: center;
  gap: 1px;
  overflow-x: auto;
  scrollbar-width: none;
}

.right-workspace__tabs::-webkit-scrollbar {
  display: none;
}

.right-workspace__add {
  flex-shrink: 0;
}

.right-workspace__tab {
  position: relative;
  display: inline-flex;
  align-items: center;
  flex-shrink: 0;
  height: 28px;
  border-radius: 7px;
  color: var(--dq-label-secondary);
  font-size: var(--dq-font-size-caption);
  font-weight: 500;
  transition: background 0.15s ease, color 0.15s ease;
}

.right-workspace__tab:hover {
  color: var(--dq-label-primary);
  background: var(--dq-fill-on-glass);
}

.right-workspace__tab.is-active {
  color: var(--dq-accent);
  background: color-mix(in srgb, var(--dq-accent) 14%, transparent);
}

.right-workspace__tab-main {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  height: 100%;
  padding: 0 4px 0 8px;
  border: none;
  border-radius: 7px 0 0 7px;
  background: transparent;
  color: inherit;
  font: inherit;
  cursor: pointer;
}

.right-workspace__tab-main:focus-visible {
  outline: 2px solid color-mix(in srgb, var(--dq-accent) 60%, transparent);
  outline-offset: -2px;
}

.right-workspace__tab-close {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 18px;
  height: 18px;
  margin-right: 3px;
  padding: 0;
  border: none;
  border-radius: 4px;
  background: transparent;
  color: inherit;
  opacity: 0.5;
  cursor: pointer;
}

.right-workspace__tab-close:hover {
  opacity: 1;
  background: color-mix(in srgb, currentColor 16%, transparent);
}

.right-workspace__add-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  margin-left: 2px;
  padding: 0;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--dq-label-secondary);
  cursor: pointer;
}

.right-workspace__add-btn:hover {
  color: var(--dq-label-primary);
  background: var(--dq-fill-on-glass);
}

.right-workspace__menu-item {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  min-width: 140px;
}

.right-workspace__menu-label {
  flex: 1;
}

.right-workspace__menu-item.is-open {
  color: var(--dq-accent);
}

.right-workspace__menu-check {
  flex-shrink: 0;
  opacity: 0.8;
}

.right-workspace__tab-icon {
  flex-shrink: 0;
}

.right-workspace__tab-label {
  white-space: nowrap;
}

.right-workspace__tab-badge {
  font-size: 10px;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  opacity: 0.85;
}

.right-workspace__tab-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--dq-success);
}

.right-workspace__collapse {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  flex-shrink: 0;
  padding: 0;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--dq-label-secondary);
  cursor: pointer;
}

.right-workspace__collapse:hover {
  color: var(--dq-label-primary);
  background: var(--dq-fill-on-glass);
}

.right-workspace__body {
  position: relative;
  flex: 1;
  min-height: 0;
  overflow: hidden;
  display: flex;
  flex-direction: column;
}

.right-workspace__empty {
  padding: 24px 16px;
  font-size: var(--dq-font-size-body);
  color: var(--dq-label-tertiary);
  text-align: center;
}

.right-workspace__empty-state {
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 10px;
  padding: 24px;
  color: var(--dq-label-tertiary);
  text-align: center;
}

.right-workspace__empty-state p {
  margin: 0;
  font-size: var(--dq-font-size-body);
}

.right-workspace__empty-add {
  height: 28px;
  padding: 0 12px;
  border: 1px solid var(--dq-border);
  border-radius: 6px;
  background: var(--dq-fill-tertiary);
  color: var(--dq-label-primary);
  font-size: var(--dq-font-size-caption);
  cursor: pointer;
}

.right-workspace__empty-add:hover {
  background: color-mix(in srgb, var(--dq-label-primary) 8%, var(--dq-fill-tertiary));
}

/* Files: left tree / right viewer, replacing the old standalone preview window. */
.files-split {
  display: flex;
  flex: 1;
  min-height: 0;
  min-width: 0;
}

.files-split__tree {
  position: relative;
  flex: 0 0 auto;
  min-width: 0;
  min-height: 0;
  overflow: hidden;
  border-right: 1px solid var(--dq-shell-divider);
  background: color-mix(in srgb, var(--dq-bg-base) 92%, var(--dq-label-primary));
}

.files-split__resize {
  position: absolute;
  top: 0;
  right: -6px;
  z-index: 5;
  width: 12px;
  height: 100%;
  padding: 0;
  border: none;
  background: transparent;
  cursor: col-resize;
}

.files-split__resize::after {
  content: '';
  position: absolute;
  top: 10%;
  bottom: 10%;
  left: 50%;
  width: 2px;
  transform: translateX(-50%);
  border-radius: 1px;
  background: transparent;
  transition: background 0.15s ease;
}

.files-split__resize:hover::after,
body.app-is-resizing .files-split__resize::after {
  background: color-mix(in srgb, var(--dq-accent) 45%, transparent);
}

.files-split__viewer {
  display: flex;
  flex: 1;
  min-width: 0;
  min-height: 0;
  overflow: hidden;
}

.files-split__viewer :deep(.file-stage) {
  flex: 1;
  min-width: 0;
  border-left: none;
  border-right: none;
}

.files-split__placeholder {
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  color: var(--dq-label-tertiary);
}

.files-split__placeholder p {
  margin: 0;
  max-width: 26ch;
  line-height: 1.5;
}

.browser-tab {
  display: flex;
  flex: 1;
  min-height: 0;
  flex-direction: column;
}

.browser-tab__bar {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-shrink: 0;
  padding: 6px 10px;
  border-bottom: 1px solid var(--dq-separator-light);
  font-size: var(--dq-font-size-caption);
  color: var(--dq-label-tertiary);
}

.browser-tab__modes {
  display: flex;
  gap: 2px;
  padding: 2px;
  border-radius: 6px;
  background: var(--dq-fill-tertiary);
  flex-shrink: 0;
}

.browser-tab__mode {
  height: 24px;
  padding: 0 8px;
  border: none;
  border-radius: 4px;
  background: transparent;
  color: var(--dq-label-secondary);
  font-size: var(--dq-font-size-caption);
  cursor: pointer;
}

.browser-tab__mode.is-active {
  background: var(--dq-bg-elevated);
  color: var(--dq-label-primary);
}

.browser-tab__status-dot {
  width: 7px;
  height: 7px;
  flex-shrink: 0;
  border-radius: 50%;
  background: var(--dq-label-quaternary);
}

.browser-tab__status-dot.is-live {
  background: var(--dq-success);
}

.browser-tab__status-dot.is-error {
  background: var(--dq-danger);
}

.browser-tab__page {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-family: var(--dq-font-mono);
}

.browser-tab__status {
  flex-shrink: 0;
}

.browser-tab__close {
  flex-shrink: 0;
  height: 22px;
  padding: 0 8px;
  border: 1px solid var(--dq-border);
  border-radius: 5px;
  background: transparent;
  color: var(--dq-label-secondary);
  font-size: var(--dq-font-size-caption);
  cursor: pointer;
}

.browser-tab__close:hover {
  color: var(--dq-label-primary);
  background: var(--dq-fill-tertiary);
}

.right-workspace__terminal {
  position: relative;
  flex: 1 1 auto;
  min-height: 0;
  height: 100%;
}
</style>
