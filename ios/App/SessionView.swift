import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

struct SessionView: View {
    @EnvironmentObject private var model: AppModel
    let session: HubSession
    @State private var followsTimeline = true
    @State private var showingPlan = false
    @State private var unseenRows = 0
    @State private var lastRowCount = 0
    @FocusState private var composerFocused: Bool

    private let bottomID = "timeline-bottom"

    var body: some View {
        FoldAvoidingSession {
            transcript
        } controls: {
            VStack(spacing: 0) {
                PendingBar()
                composer
            }
        }
        .background(Color(.systemBackground))
        .navigationTitle(session.displayTitle)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                Button { showingPlan = true } label: {
                    Label("工作区", systemImage: "square.grid.2x2")
                }
                if model.timeline.working {
                    if model.timeline.activeTurnId != nil {
                        Button {
                            Task { await model.controlTurn(model.timeline.paused ? .resume : .pause) }
                        } label: {
                            Label(model.timeline.paused ? "继续" : "暂停",
                                  systemImage: model.timeline.paused ? "play.fill" : "pause.fill")
                        }
                        .disabled(model.busy || model.timeline.pausing)
                        .accessibilityIdentifier(model.timeline.paused ? "session.resume" : "session.pause")
                    }
                    Button {
                        Task { await model.stop() }
                    } label: {
                        Label("停止", systemImage: "stop.fill")
                    }
                    .accessibilityIdentifier("session.stop")
                } else if model.timeline.retryTurnId != nil {
                    Button {
                        Task { await model.controlTurn(.retry) }
                    } label: {
                        Label("重试", systemImage: "arrow.clockwise.circle")
                    }
                    .disabled(model.busy)
                    .accessibilityIdentifier("session.retry")
                }
                Menu {
                    Button {
                        Task { await model.openSession(session) }
                    } label: {
                        Label("刷新会话", systemImage: "arrow.clockwise")
                    }
                    Button {
                        #if canImport(UIKit)
                        UIPasteboard.general.string = transcriptText
                        #endif
                    } label: {
                        Label("复制对话", systemImage: "doc.on.doc")
                    }
                    .disabled(model.timeline.rows.isEmpty)
                } label: {
                    Label("更多", systemImage: "ellipsis")
                }
            }
        }
        .sheet(isPresented: $showingPlan) {
            SessionInspectorView(session: session)
        }
        .task(id: session.id) {
            #if DEBUG
            if ProcessInfo.processInfo.arguments.contains("-DanmoPreview") { return }
            #endif
            // Workspace's selection handler normally opens the session. This
            // also covers state restoration when the detail appears directly.
            if model.selectedSession?.id != session.id {
                await model.openSession(session)
            }
        }
    }

    private var transcript: some View {
        VStack(spacing: 0) {
            if model.offline {
                StatusBanner(
                    text: "电脑离线。重新连接后会自动恢复。",
                    systemImage: "wifi.slash",
                    color: .orange
                ) {
                    Task { await model.openSession(session) }
                }
            }
            if !model.error.isEmpty, !model.offline {
                StatusBanner(text: model.error, systemImage: "exclamationmark.triangle", color: .red)
            }

            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 16) {
                        if model.timeline.rows.isEmpty, !model.timeline.working {
                            ContentUnavailableView(
                                "开始新任务",
                                systemImage: "sparkles",
                                description: Text("给电脑上的 Agent 一条明确指令，也可以先选择模型、技能和附件。")
                            )
                            .frame(maxWidth: .infinity)
                            .padding(.top, 64)
                        }
                        ForEach(model.timeline.rows) { row in
                            TimelineRowView(row: row)
                                .id(row.id)
                        }
                        if model.timeline.working {
                            Label(model.timeline.paused ? "已暂停" : (model.timeline.pausing ? "正在暂停…" : "正在电脑上工作"),
                                  systemImage: model.timeline.paused ? "pause.circle" : "sparkles")
                                .font(.footnote)
                                .foregroundStyle(.secondary)
                                .symbolEffect(.pulse)
                                .accessibilityIdentifier("session.working")
                        }
                        Color.clear
                            .frame(height: 1)
                            .id(bottomID)
                            .onAppear {
                                followsTimeline = true
                                unseenRows = 0
                            }
                            .onDisappear { followsTimeline = false }
                    }
                    .padding(.horizontal, 16)
                    .padding(.vertical, 20)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .scrollDismissesKeyboard(.interactively)
                .refreshable { await model.openSession(session) }
                .onChange(of: model.timeline.rows) { _, rows in
                    if followsTimeline {
                        unseenRows = 0
                    } else if rows.count > lastRowCount {
                        unseenRows += rows.count - lastRowCount
                    }
                    lastRowCount = rows.count
                    scrollToBottom(proxy, animated: false)
                }
                .onChange(of: model.timeline.working) { wasWorking, working in
                    if wasWorking, !working {
                        #if canImport(UIKit)
                        let generator = UINotificationFeedbackGenerator()
                        generator.notificationOccurred(
                            model.timeline.pendingApprovals.isEmpty && model.timeline.pendingAsks.isEmpty
                                ? .success : .warning
                        )
                        #endif
                    }
                    scrollToBottom(proxy, animated: true)
                    Task { await model.loadPendingMessages() }
                }
                .overlay(alignment: .bottom) {
                    if !followsTimeline {
                        Button {
                            followsTimeline = true
                            scrollToBottom(proxy, animated: true, force: true)
                        } label: {
                            Label(unseenRows > 0 ? "跳到最新 · \(unseenRows) 条更新" : "跳到最新",
                                  systemImage: "arrow.down")
                                .font(.footnote.weight(.semibold))
                                .padding(.horizontal, 14)
                                .padding(.vertical, 9)
                                .background(.regularMaterial, in: .capsule)
                        }
                        .buttonStyle(.plain)
                        .padding(.bottom, 12)
                        .accessibilityIdentifier("session.jump-latest")
                    }
                }
            }
        }
    }

    private var composer: some View {
        VStack(spacing: 6) {
            PendingQueueView()
            ComposerOptionsBar(attachments: $model.attachments)
            AttachmentStrip(attachments: $model.attachments)
            inputRow
                .padding(.horizontal, 12)
                .padding(.bottom, 8)
        }
        .frame(maxWidth: .infinity)
        // Same semantic background as the transcript: the composer blends into
        // the page instead of sitting on a painted bar rectangle. Opaque so
        // scrolling prose cannot bleed through the action region.
        .background(Color(.systemBackground))
    }

    private var canSend: Bool {
        (!model.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !model.attachments.isEmpty)
            && !model.busy
    }

    /// Messages-style unified capsule: the send action lives inside the field's
    /// trailing edge instead of floating beside a grey slab.
    private var inputRow: some View {
        HStack(alignment: .bottom, spacing: 6) {
            TextField(
                model.timeline.working ? "排队等待，或引导当前任务…" : "发给电脑上的 Agent…",
                text: $model.draft,
                axis: .vertical
            )
            .textFieldStyle(.plain)
            .lineLimit(1...6)
            .focused($composerFocused)
            .padding(.leading, 14)
            .padding(.vertical, 9)
            .accessibilityIdentifier("session.composer")

            Button {
                composerFocused = false
                Task { await model.send() }
            } label: {
                Image(systemName: model.busy ? "hourglass" : (model.timeline.working ? "text.badge.plus" : "arrow.up"))
                    .font(.system(size: 14, weight: .semibold))
                    .frame(width: 32, height: 32)
                    .background(canSend ? Color.accentColor : Color(.quaternarySystemFill), in: .circle)
                    .foregroundStyle(canSend ? Color.white : Color(.tertiaryLabel))
            }
            .buttonStyle(.plain)
            .disabled(!canSend)
            .frame(width: 42, height: 42)
            .contentShape(.rect)
            .padding(.trailing, 3)
            .accessibilityIdentifier("session.send")
            .accessibilityLabel(model.timeline.working ? "加入队列" : "发送")
        }
        .background(Color(.secondarySystemBackground), in: .rect(cornerRadius: 22, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 22, style: .continuous)
                .strokeBorder(Color(.separator).opacity(0.5), lineWidth: 0.5)
        )
    }

    private func scrollToBottom(_ proxy: ScrollViewProxy, animated: Bool, force: Bool = false) {
        guard followsTimeline || force else { return }
        // Let SwiftUI finish laying out inserted/streamed rows before resolving
        // the bottom anchor; scrolling during the update can offset the content.
        DispatchQueue.main.async {
            if animated {
                withAnimation(.easeOut(duration: 0.2)) { proxy.scrollTo(bottomID, anchor: .bottom) }
            } else {
                proxy.scrollTo(bottomID, anchor: .bottom)
            }
        }
    }

    private var transcriptText: String {
        model.timeline.rows.compactMap { row in
            switch row {
            case .message(_, let role, let text):
                return "\(role == .user ? "我" : "Agent")：\(text)"
            case .thinking(_, let text, _):
                return "思考：\(text)"
            case .tools(_, let cards):
                return cards.map { "工具 \($0.name)：\($0.status)" }.joined(separator: "\n")
            case .approval(_, _, let payload, let decided):
                return "\(decided ? "已处理" : "待确认")：\(ApprovalCopy.reason(payload))"
            case .ask(_, _, let question):
                return "提问：\(question)"
            case .files(_, _, let files):
                return "本次变更：" + files.map(\.path).joined(separator: "、")
            }
        }.joined(separator: "\n\n")
    }
}

private struct StatusBanner: View {
    let text: String
    let systemImage: String
    let color: Color
    var retry: (() -> Void)?

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: systemImage)
            Text(text).font(.caption).frame(maxWidth: .infinity, alignment: .leading)
            if let retry {
                Button("重试", action: retry).font(.caption.weight(.semibold))
            }
        }
        .foregroundStyle(color)
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .background(color.opacity(0.1))
    }
}

private struct PendingBar: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        let approvals = model.timeline.pendingApprovals
        let asks = model.timeline.pendingAsks
        if !approvals.isEmpty || !asks.isEmpty {
            VStack(alignment: .leading, spacing: 12) {
                Label(asks.isEmpty ? "需要你确认" : "需要你处理", systemImage: "exclamationmark.shield")
                    .font(.subheadline.weight(.semibold))
                ForEach(approvals) { row in
                    if case .approval(_, let approvalId, let payload, _) = row {
                        VStack(alignment: .leading, spacing: 10) {
                            Text(ApprovalCopy.reason(payload))
                                .font(.subheadline)
                                .fixedSize(horizontal: false, vertical: true)
                            ViewThatFits(in: .horizontal) {
                                HStack(spacing: 8) { approvalButtons(approvalId: approvalId, payload: payload) }
                                VStack(alignment: .leading, spacing: 8) { approvalButtons(approvalId: approvalId, payload: payload) }
                            }
                        }
                        .padding(12)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Color(.secondarySystemBackground), in: .rect(cornerRadius: 12))
                    }
                }
                ForEach(asks) { row in
                    if case .ask(_, let askId, let question) = row {
                        VStack(alignment: .leading, spacing: 10) {
                            Text(question).font(.subheadline)
                            if let options = model.timeline.askOptions[askId], !options.isEmpty {
                                ForEach(options, id: \.self) { option in
                                    Button {
                                        model.askDrafts[askId] = option
                                    } label: {
                                        Label(option, systemImage: model.askDrafts[askId] == option ? "checkmark.circle.fill" : "circle")
                                            .frame(maxWidth: .infinity, alignment: .leading)
                                    }
                                    .buttonStyle(.bordered)
                                }
                            }
                            TextField("你的回答", text: askBinding(askId), axis: .vertical)
                                .textFieldStyle(.roundedBorder)
                                .lineLimit(1...4)
                            Button("提交回答") {
                                Task { await model.resolve(askId: askId) }
                            }
                            .buttonStyle(.borderedProminent)
                            .disabled((model.askDrafts[askId] ?? "").trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                        }
                        .padding(12)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Color(.secondarySystemBackground), in: .rect(cornerRadius: 12))
                    }
                }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color(.systemBackground))
            .overlay(alignment: .top) { Color.orange.opacity(0.5).frame(height: 2) }
            .accessibilityIdentifier("session.pending")
        }
    }

    @ViewBuilder
    private func approvalButtons(approvalId: String, payload: JSONValue) -> some View {
        Button("拒绝", role: .destructive) {
            Task { await model.decide(approvalId: approvalId, approved: false, scope: "once") }
        }
        .buttonStyle(.bordered)
        Button("允许一次") {
            Task { await model.decide(approvalId: approvalId, approved: true, scope: "once") }
        }
        .buttonStyle(.borderedProminent)
        if ApprovalCopy.allowsSession(payload) {
            Button("本会话允许") {
                Task { await model.decide(approvalId: approvalId, approved: true, scope: "session") }
            }
            .buttonStyle(.bordered)
        }
    }

    private func askBinding(_ id: String) -> Binding<String> {
        Binding(
            get: { model.askDrafts[id] ?? "" },
            set: { model.askDrafts[id] = $0 }
        )
    }
}

private struct TimelineRowView: View {
    let row: TimelineRow

    var body: some View {
        switch row {
        case .message(_, let role, let text):
            HStack(alignment: .top) {
                if role == .user { Spacer(minLength: 32) }
                Group {
                    if role == .user {
                        Text(text).textSelection(.enabled)
                    } else {
                        MarkdownContentView(text: text)
                    }
                }
                .padding(role == .user ? 12 : 0)
                .background(role == .user ? Color.accentColor.opacity(0.14) : Color.clear,
                            in: .rect(cornerRadius: 18, style: .continuous))
                .contextMenu {
                    Button("复制", systemImage: "doc.on.doc") {
                        #if canImport(UIKit)
                        UIPasteboard.general.string = text
                        #endif
                    }
                }
                if role == .user { EmptyView() } else { Spacer(minLength: 24) }
            }
        case .thinking(_, let text, let running):
            DisclosureGroup {
                MarkdownContentView(text: text)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .padding(.top, 8)
            } label: {
                Label(running ? "思考中" : "思考过程", systemImage: "brain")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
            }
        case .tools(_, let cards):
            VStack(alignment: .leading, spacing: 8) {
                ForEach(cards) { card in ToolCallCardView(card: card) }
            }
        case .approval(_, _, let payload, let decided):
            Label(
                decided ? "已处理：\(ApprovalCopy.reason(payload))" : ApprovalCopy.reason(payload),
                systemImage: decided ? "checkmark.circle" : "exclamationmark.shield"
            )
            .font(.footnote)
            .foregroundStyle(.secondary)
        case .ask:
            EmptyView()
        case .files(_, let turnId, let files):
            TurnFilesCardView(turnId: turnId, files: files)
        }
    }
}

private struct ToolCallCardView: View {
    let card: ToolCard

    private var statusColor: Color {
        switch card.status {
        case "completed": .green
        case "error": .red
        case "cancelled": .orange
        case "running", "pending": .accentColor
        default: .secondary
        }
    }

    private var statusIcon: String {
        switch card.status {
        case "completed": "checkmark.circle.fill"
        case "error": "xmark.circle.fill"
        case "cancelled": "slash.circle.fill"
        case "running": "arrow.triangle.2.circlepath"
        case "pending": "clock"
        default: "wrench.and.screwdriver"
        }
    }

    private var statusTitle: String {
        switch card.status {
        case "completed": "完成"
        case "error": "失败"
        case "cancelled": "已取消"
        case "running": "运行中"
        case "pending": "等待中"
        default: card.status
        }
    }

    var body: some View {
        DisclosureGroup {
            VStack(alignment: .leading, spacing: 10) {
                if !card.description.isEmpty {
                    Text(card.description).font(.caption).foregroundStyle(.secondary)
                }
                if !card.input.isEmpty {
                    Text("输入").font(.caption.weight(.semibold))
                    CodeBlockView(code: card.input, language: "json")
                }
                if !card.output.isEmpty {
                    Text("输出").font(.caption.weight(.semibold))
                    CodeBlockView(code: card.output, language: "text")
                }
                if !card.error.isEmpty {
                    Text(card.error).font(.caption).foregroundStyle(.red)
                }
            }
            .padding(.top, 8)
        } label: {
            HStack(spacing: 9) {
                Image(systemName: statusIcon).foregroundStyle(statusColor)
                Text(card.name.isEmpty ? "工具" : card.name)
                    .font(.subheadline.weight(.medium))
                    .lineLimit(1)
                Spacer(minLength: 4)
                Text(statusTitle)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(10)
        .background(Color.secondary.opacity(0.07), in: .rect(cornerRadius: 12, style: .continuous))
    }
}

/// Turn-end changed-files list, the mobile counterpart of the IM channel
/// final report: tap a file to read it on the PC, tap a deletion for its diff.
private struct TurnFilesCardView: View {
    @EnvironmentObject private var model: AppModel
    let turnId: String
    let files: [HubFileChange]
    @State private var openedFile: OpenedRemoteFile?
    @State private var openedDiff: OpenedFileDiff?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Label("本次变更 · \(files.count) 个文件", systemImage: "doc.on.doc")
                .font(.footnote.weight(.semibold))
                .foregroundStyle(.secondary)
            ForEach(files, id: \.seq) { change in
                Button {
                    open(change)
                } label: {
                    row(change)
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("session.file.\(turnId).\(change.seq)")
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.secondary.opacity(0.07), in: .rect(cornerRadius: 12, style: .continuous))
        .sheet(item: $openedFile) { target in
            NavigationStack {
                RemoteFileContentView(project: target.project, path: target.path, name: target.name)
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button("完成") { openedFile = nil }
                        }
                    }
            }
        }
        .sheet(item: $openedDiff) { target in
            NavigationStack {
                ScrollView {
                    VStack(alignment: .leading, spacing: 12) {
                        if let diff = target.change.diff, !diff.isEmpty {
                            CodeBlockView(code: diff, language: "diff")
                        } else {
                            ContentUnavailableView(
                                "文件已删除",
                                systemImage: "trash",
                                description: Text("这个操作没有文本 diff。")
                            )
                        }
                    }
                    .padding()
                    .frame(maxWidth: 900)
                    .frame(maxWidth: .infinity)
                }
                .navigationTitle(target.name)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("完成") { openedDiff = nil }
                    }
                }
            }
        }
    }

    private func row(_ change: HubFileChange) -> some View {
        let relative = change.projectRelativePath(directory: model.selectedProject?.directory)
        let name = (relative as NSString).lastPathComponent
        let directory = (relative as NSString).deletingLastPathComponent
        return HStack(spacing: 9) {
            Image(systemName: fileIconSymbol(for: name))
                .foregroundStyle(.secondary)
                .frame(width: 18)
            VStack(alignment: .leading, spacing: 2) {
                Text(name).font(.subheadline.weight(.medium)).lineLimit(1)
                if !directory.isEmpty, directory != "." {
                    Text(directory).font(.caption2).foregroundStyle(.secondary).lineLimit(1)
                }
            }
            Spacer(minLength: 4)
            if let bytes = change.bytes, bytes > 0 {
                Text(ByteCountFormatter.string(fromByteCount: bytes, countStyle: .file))
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
            Text(opTitle(change.op))
                .font(.caption2.weight(.semibold))
                .foregroundStyle(opColor(change.op))
            Image(systemName: change.op == "delete" ? "text.magnifyingglass" : "chevron.right")
                .font(.caption2)
                .foregroundStyle(.tertiary)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
        .background(Color.secondary.opacity(0.06), in: .rect(cornerRadius: 8, style: .continuous))
        .contentShape(.rect)
    }

    private func open(_ change: HubFileChange) {
        if change.op == "delete" {
            openedDiff = OpenedFileDiff(change: change)
            return
        }
        guard let project = model.selectedProject else { return }
        let relative = change.projectRelativePath(directory: project.directory)
        openedFile = OpenedRemoteFile(
            project: project,
            path: relative,
            name: (relative as NSString).lastPathComponent
        )
    }

    private func opTitle(_ op: String) -> String {
        switch op {
        case "create": "新建"
        case "delete": "删除"
        default: "修改"
        }
    }

    private func opColor(_ op: String) -> Color {
        switch op {
        case "create": .green
        case "delete": .red
        default: .orange
        }
    }
}

private struct OpenedRemoteFile: Identifiable {
    var id: String { path }
    let project: HubProject
    let path: String
    let name: String
}

private struct OpenedFileDiff: Identifiable {
    var id: String { change.path }
    let change: HubFileChange
    var name: String { (change.path as NSString).lastPathComponent }
}
