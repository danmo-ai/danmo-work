import Foundation
import SwiftUI

@MainActor
final class AppModel: ObservableObject {
    @Published var hubURLText = HubURL.defaultHub
    @Published var paired = false
    @Published var deviceId = ""
    @Published var projects: [HubProject] = []
    @Published var sessions: [HubSession] = []
    @Published var showingArchivedSessions = false
    @Published var selectedProjectID: String?
    @Published var selectedSessionID: String?
    @Published var selectedProject: HubProject?
    @Published var selectedSession: HubSession?
    @Published var timeline = TimelineSnapshot()
    @Published var draft = ""
    @Published var askDrafts: [String: String] = [:]
    @Published var error = ""
    @Published var offline = false
    @Published var busy = false
    @Published var loading = false
    @Published var notice = ""
    @Published var agents: [HubAgent] = []
    @Published var models: [HubEnabledModel] = []
    @Published var selectedAgentID = ""
    @Published var selectedModelID = ""
    @Published var selectedEffort = ""
    @Published var planMode = false
    @Published var attachments: [HubImageAttachment] = []
    @Published var pendingMessages: [HubPendingMessage] = []
    @Published var activities: [HubSessionActivity] = []

    var primaryAgents: [HubAgent] { agents.filter { $0.mode == "primary" || $0.mode.isEmpty } }
    var selectedAgent: HubAgent? { primaryAgents.first { $0.id == selectedAgentID } }
    var selectedModel: HubEnabledModel? { models.first { $0.id == selectedModelID } }
    var composerModelID: String {
        guard !selectedModelID.isEmpty else { return "" }
        guard !selectedEffort.isEmpty, selectedEffort != "off" else { return selectedModelID }
        return "\(selectedModelID)/\(selectedEffort)"
    }

    private var token = ""
    private var drafts: [String: String] = [:]
    private var timelineCache: [String: TimelineSnapshot] = [:]
    private var sessionFileChanges: [HubFileChange] = []
    private var items: [TimelineItem] = []
    private var streamTask: Task<Void, Never>?
    private var decided: Set<String> = []
    private var resolvedAsks: Set<String> = []

    init() {
        if let saved = KeychainStore.load() {
            token = saved.token
            deviceId = saved.deviceId
            hubURLText = saved.hub
            paired = true
        }
        #if DEBUG
        if ProcessInfo.processInfo.arguments.contains("-DanmoPreview") {
            installPreview()
        }
        #endif
    }

    var client: HubClient? {
        guard let url = try? HubURL.normalize(hubURLText) else { return nil }
        return HubClient(baseURL: url, token: token)
    }

    /// Deep link / QR pairing: danmowork://pair?hub=...&code=...
    func handlePairURL(_ url: URL) {
        guard let link = PairLink.parse(url.absoluteString) else { return }
        hubURLText = link.hub
        Task { await pair(code: link.code) }
    }

    func pair(code: String) async {
        error = ""
        loading = true
        defer { loading = false }
        do {
            let base = try HubURL.normalize(hubURLText)
            hubURLText = base.absoluteString
            let result = try await HubClient(baseURL: base).exchange(code: code)
            token = result.token
            deviceId = result.deviceId
            KeychainStore.save(token: token, deviceId: deviceId, hub: hubURLText)
            paired = true
            await loadProjects()
        } catch {
            self.error = message(error)
        }
    }

    func unpair() {
        streamTask?.cancel()
        KeychainStore.clear()
        token = ""
        deviceId = ""
        paired = false
        projects = []
        sessions = []
        selectedProjectID = nil
        selectedSessionID = nil
        selectedProject = nil
        selectedSession = nil
        timeline = TimelineSnapshot()
        timelineCache = [:]
        drafts = [:]
        draft = ""
        sessionFileChanges = []
    }

    func loadProjects() async {
        guard let client else { return }
        loading = true
        defer { loading = false }
        do {
            projects = try await client.projects().sorted { $0.name.localizedCompare($1.name) == .orderedAscending }
            offline = false
            error = ""
            await loadComposerOptions()
        } catch {
            handle(error)
        }
    }

    func openProject(_ project: HubProject) async {
        selectedProject = project
        selectedProjectID = project.id
        if selectedSession?.projectId != project.id {
            selectedSessionID = nil
            selectedSession = nil
            timeline = TimelineSnapshot()
        }
        await loadSessions()
    }

    func setShowingArchivedSessions(_ archived: Bool) async {
        showingArchivedSessions = archived
        sessions = []
        selectedSessionID = nil
        selectedSession = nil
        streamTask?.cancel()
        timeline = TimelineSnapshot()
        await loadSessions()
    }

    func loadSessions() async {
        guard let client, let project = selectedProject else { return }
        let archived = showingArchivedSessions
        do {
            let loaded = try await client.sessions(projectId: project.id, archived: archived)
            guard project.id == selectedProjectID, archived == showingArchivedSessions else { return }
            sessions = loaded
            offline = false
            error = ""
        } catch {
            handle(error)
        }
    }

    func openSession(_ session: HubSession) async {
        streamTask?.cancel()
        if let previous = selectedSession {
            drafts[previous.id] = draft
            timelineCache[previous.id] = timeline
        }
        selectedSession = session
        selectedSessionID = session.id
        if let agentID = session.agentId, !agentID.isEmpty { selectedAgentID = agentID }
        if let modelID = session.modelId, !modelID.isEmpty {
            let parts = modelID.split(separator: "/").map(String.init)
            if let effort = parts.last, ["off", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"].contains(effort), parts.count > 2 {
                selectedEffort = effort
                selectedModelID = parts.dropLast().joined(separator: "/")
            } else {
                selectedModelID = modelID
            }
        }
        planMode = session.planMode ?? false
        items = []
        decided = []
        resolvedAsks = []
        sessionFileChanges = []
        draft = drafts[session.id] ?? ""
        timeline = timelineCache[session.id] ?? TimelineSnapshot()
        guard let client else { return }
        do {
            let refreshed = try await client.fullTimeline(sessionId: session.id)
            guard session.id == selectedSession?.id else { return }
            items = refreshed
            publishTimeline()
            offline = false
            error = ""
            startStream(sessionId: session.id)
            await loadPendingMessages()
            await loadFileChanges()
        } catch {
            handle(error)
        }
    }

    /// The turn-end changed-files lists come from the same journal the IM
    /// channels report; reload once per session and after each turn settles.
    func loadFileChanges() async {
        guard let client, let session = selectedSession else { return }
        do {
            let changes = try await client.sessionFileChanges(sessionId: session.id)
            guard session.id == selectedSession?.id else { return }
            sessionFileChanges = changes
            publishTimeline()
        } catch {
            // Auxiliary data: keep the last known list instead of banner noise.
        }
    }

    func leaveSession() {
        streamTask?.cancel()
        streamTask = nil
        selectedSession = nil
    }

    func send() async {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard (!text.isEmpty || !attachments.isEmpty), let client, let session = selectedSession else { return }
        draft = ""
        drafts[session.id] = ""
        busy = true
        defer { busy = false }
        do {
            if timeline.working {
                let pending = try await client.enqueuePending(
                    sessionId: session.id,
                    content: text,
                    agentId: selectedAgentID,
                    modelId: composerModelID,
                    attachments: attachments
                )
                pendingMessages.append(pending)
                notice = "已加入待发送队列"
            } else {
                _ = try await client.sendMessage(
                    sessionId: session.id,
                    text: text,
                    agentId: selectedAgentID.isEmpty ? nil : selectedAgentID,
                    modelId: composerModelID.isEmpty ? nil : composerModelID,
                    attachments: attachments.isEmpty ? nil : attachments
                )
            }
            attachments = []
        } catch {
            draft = text
            handle(error)
        }
    }

    func controlTurn(_ action: HubClient.TurnAction) async {
        guard !busy, let client, let session = selectedSession,
              let id = (action == .retry ? timeline.retryTurnId : timeline.activeTurnId) else { return }
        busy = true
        defer { busy = false }
        do {
            try await client.controlTurn(sessionId: session.id, turnId: id, action: action)
        } catch {
            handle(error)
        }
    }

    func stop() async {
        guard let client, let session = selectedSession else { return }
        do {
            let turns = try await client.turns(sessionId: session.id)
            guard session.id == selectedSession?.id else { return }
            let running = turns.last { $0.nested != true && ["running", "queued", "pausing", "paused", "waiting"].contains($0.status ?? "") }
            let turnId = running?.id ?? timeline.activeTurnId
            guard let turnId, !turnId.isEmpty else { return }
            try await client.cancelTurn(sessionId: session.id, turnId: turnId)
        } catch {
            handle(error)
        }
    }

    func decide(approvalId: String, approved: Bool, scope: String) async {
        guard let client else { return }
        do {
            try await client.decide(approvalId: approvalId, approved: approved, scope: scope)
            decided.insert(approvalId)
            publishTimeline()
        } catch {
            handle(error)
        }
    }

    func resolve(askId: String) async {
        let answer = (askDrafts[askId] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !answer.isEmpty, let client else { return }
        do {
            try await client.resolveAsk(askId: askId, answer: answer)
            resolvedAsks.insert(askId)
            askDrafts[askId] = nil
            publishTimeline()
        } catch {
            handle(error)
        }
    }

    private func startStream(sessionId: String) {
        streamTask?.cancel()
        streamTask = Task { [weak self] in
            while !Task.isCancelled {
                guard let self, let client = self.client else { return }
                let after = self.items.last?.cursor
                do {
                    for try await item in client.stream(sessionId: sessionId, after: after) {
                        if Task.isCancelled { return }
                        self.merge(item)
                    }
                } catch {
                    if Task.isCancelled { return }
                    self.handle(error)
                }
                try? await Task.sleep(nanoseconds: 1_200_000_000)
                if Task.isCancelled { return }
                if let refreshed = try? await client.fullTimeline(sessionId: sessionId) {
                    guard !Task.isCancelled, sessionId == self.selectedSession?.id else { return }
                    self.items = refreshed
                    self.publishTimeline()
                    await self.loadFileChanges()
                }
            }
        }
    }

    private func merge(_ item: TimelineItem) {
        if let index = items.firstIndex(where: { $0.cursor == item.cursor || $0.id == item.id }) {
            items[index] = item
        } else {
            items.append(item)
        }
        items.sort { (Int($0.cursor) ?? 0) < (Int($1.cursor) ?? 0) }
        publishTimeline()
    }

    private func publishTimeline() {
        let wasWorking = timeline.working
        timeline = TimelineProjection.snapshot(
            items: items,
            decided: decided,
            resolvedAsks: resolvedAsks,
            fileChanges: TimelineProjection.aggregateFileChanges(sessionFileChanges)
        )
        if let sessionID = selectedSession?.id { timelineCache[sessionID] = timeline }
        if wasWorking, !timeline.working {
            notice = timeline.pendingApprovals.isEmpty && timeline.pendingAsks.isEmpty
                ? "任务已更新"
                : "任务等待你的处理"
            Task { await loadFileChanges() }
        }
    }

    #if DEBUG
    private func installPreview() {
        paired = true
        let project = HubProject(id: "preview-project", name: "Danmo Work", directory: "/Users/danmo/work")
        let now = ISO8601DateFormatter().string(from: .now)
        let earlier = ISO8601DateFormatter().string(from: Date.now.addingTimeInterval(-90_000))
        let session = HubSession(id: "preview-session", title: "适配 iPhone Duo", status: "running", projectId: project.id, updatedAt: now)
        let older = HubSession(id: "preview-session-2", title: "整理发布清单", status: "idle", projectId: project.id, updatedAt: earlier)
        projects = [project]
        sessions = [session, older]
        activities = [
            HubSessionActivity(sessionId: "preview-session", state: "running", runningTurnId: "preview-turn"),
            HubSessionActivity(sessionId: "preview-session-2", state: "awaiting_approval", pendingApprovalCount: 1),
        ]
        agents = [
            HubAgent(id: "general", name: "通用 Agent", description: "完整的电脑工作助手", mode: "primary"),
            HubAgent(id: "expert", name: "代码专家", description: "代码审查与修复", mode: "subagent"),
        ]
        models = [HubEnabledModel(
            id: "preview-model", name: "Danmo K3", providerId: "preview",
            catalogProviderId: "preview", availableEfforts: ["medium", "high"], vision: true
        )]
        selectedAgentID = "general"
        selectedModelID = "preview-model"
        selectedEffort = "medium"
        selectedProject = project
        selectedProjectID = project.id
        // -DanmoPreviewList keeps the session list on screen for visual checks.
        if !ProcessInfo.processInfo.arguments.contains("-DanmoPreviewList") {
            selectedSession = session
            selectedSessionID = session.id
        }
        timeline = TimelineSnapshot(
            rows: [
                .message(id: "u1", role: .user, text: "把会话界面适配到 iPhone Duo 的内外屏。"),
                .thinking(id: "t1", text: "外屏保持单栏，内屏并排显示项目、会话和内容。", running: false),
                .message(id: "a1", role: .agent, text: "已完成响应式布局。\n\n- 外屏保持单栏\n- 内屏按宽度展示会话与详情\n- 半折时避开折痕\n\n```swift\nWorkspaceColumnLayout(offeredWidth: width)\n```"),
                .tools(id: "tools-1", cards: [
                    ToolCard(
                        callId: "preview-tool", name: "build", description: "验证 iOS 模拟器构建",
                        status: "completed", input: "{\"scheme\":\"Danmo\"}",
                        output: "** BUILD SUCCEEDED **", error: "", cursor: 30
                    ),
                ]),
                .files(id: "files-preview-turn", turnId: "preview-turn", files: [
                    HubFileChange(
                        seq: 1, turnId: "preview-turn", callId: "preview-tool", tool: "edit",
                        path: "ios/App/SessionView.swift", op: "update", bytes: 2048
                    ),
                    HubFileChange(
                        seq: 2, turnId: "preview-turn", callId: "preview-tool", tool: "write",
                        path: "ios/App/FoldAvoidingSession.swift", op: "create", bytes: 1536
                    ),
                ]),
                .approval(
                    id: "ap1",
                    approvalId: "preview-approval",
                    payload: .object(["reason": .string("dangerous_command"), "description": .string("运行检查命令")]),
                    decided: false
                ),
            ],
            pendingApprovals: [
                .approval(
                    id: "ap1",
                    approvalId: "preview-approval",
                    payload: .object(["reason": .string("dangerous_command"), "description": .string("运行检查命令")]),
                    decided: false
                ),
            ],
            working: true,
            activeTurnId: "preview-turn"
        )
    }
    #endif

    private func handle(_ error: Error) {
        if let hub = error as? HubClientError {
            switch hub {
            case .unauthorized:
                unpair()
                self.error = hub.localizedDescription
            case .deviceOffline:
                offline = true
                self.error = hub.localizedDescription
            default:
                self.error = hub.localizedDescription
            }
            return
        }
        self.error = error.localizedDescription
    }

    private func message(_ error: Error) -> String {
        (error as? HubClientError)?.localizedDescription ?? error.localizedDescription
    }
}
