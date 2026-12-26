import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

struct SessionView: View {
    @EnvironmentObject private var model: AppModel
    let session: HubSession
    @State private var followsTimeline = true
    @State private var showingPlan = false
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
                            .onAppear { followsTimeline = true }
                            .onDisappear { followsTimeline = false }
                    }
                    .padding(.horizontal, 16)
                    .padding(.vertical, 20)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .scrollDismissesKeyboard(.interactively)
                .onChange(of: model.timeline.rows) { _, _ in
                    scrollToBottom(proxy, animated: false)
                }
                .onChange(of: model.timeline.working) { _, _ in
                    scrollToBottom(proxy, animated: true)
                    Task { await model.loadPendingMessages() }
                }
                .overlay(alignment: .bottom) {
                    if !followsTimeline {
                        Button {
                            followsTimeline = true
                            scrollToBottom(proxy, animated: true, force: true)
                        } label: {
                            Label("跳到最新", systemImage: "arrow.down")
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
        VStack(spacing: 2) {
            PendingQueueView()
            ComposerOptionsBar(attachments: $model.attachments)
            AttachmentStrip(attachments: $model.attachments)
            HStack(alignment: .bottom, spacing: 10) {
                TextField(
                    model.timeline.working ? "排队等待，或引导当前任务…" : "发给电脑上的 Agent…",
                    text: $model.draft,
                    axis: .vertical
                )
                .textFieldStyle(.plain)
                .lineLimit(1...6)
                .focused($composerFocused)
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
                .background(Color(.secondarySystemBackground), in: .rect(cornerRadius: 20, style: .continuous))
                .accessibilityIdentifier("session.composer")

                Button {
                    composerFocused = false
                    Task { await model.send() }
                } label: {
                    Label(
                        model.timeline.working ? "加入队列" : "发送",
                        systemImage: model.busy ? "hourglass" : (model.timeline.working ? "text.badge.plus" : "arrow.up")
                    )
                    .labelStyle(.iconOnly)
                    .font(.headline.weight(.semibold))
                    .frame(width: 40, height: 40)
                }
                .buttonStyle(.borderedProminent)
                .buttonBorderShape(.circle)
                .disabled((model.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && model.attachments.isEmpty) || model.busy)
                .accessibilityIdentifier("session.send")
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
        }
        .frame(maxWidth: .infinity)
        .background(.bar)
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
