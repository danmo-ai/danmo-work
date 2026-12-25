import SwiftUI

struct SessionView: View {
    @EnvironmentObject private var model: AppModel
    let session: HubSession

    var body: some View {
        FoldAvoidingSession {
            transcript
        } controls: {
            VStack(spacing: 0) {
                PendingBar()
                composer
            }
        }
        .navigationTitle(session.displayTitle)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if model.timeline.working {
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        Task { await model.stop() }
                    } label: {
                        Label("停止", systemImage: "stop.fill")
                    }
                }
            }
        }
        .task(id: session.id) {
            #if DEBUG
            if ProcessInfo.processInfo.arguments.contains("-DanmoPreview") { return }
            #endif
            await model.openSession(session)
        }
    }

    private var transcript: some View {
        VStack(spacing: 0) {
            if model.offline {
                Text("电脑离线")
                    .font(.caption)
                    .frame(maxWidth: .infinity)
                    .padding(6)
                    .background(Color.orange.opacity(0.15))
            }
            if !model.error.isEmpty {
                Text(model.error)
                    .font(.caption)
                    .foregroundStyle(.red)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal)
            }
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 12) {
                        ForEach(model.timeline.rows) { row in
                            TimelineRowView(row: row)
                                .id(row.id)
                        }
                    }
                    .padding()
                    .frame(maxWidth: 760)
                    .frame(maxWidth: .infinity)
                }
                .onChange(of: model.timeline.rows.count) { _, _ in
                    if let last = model.timeline.rows.last {
                        proxy.scrollTo(last.id, anchor: .bottom)
                    }
                }
            }
        }
    }

    private var composer: some View {
        HStack(alignment: .bottom, spacing: 8) {
            TextField("发给电脑上的 Agent…", text: $model.draft, axis: .vertical)
                .textFieldStyle(.roundedBorder)
                .lineLimit(1...5)
            Button {
                Task { await model.send() }
            } label: {
                Label("发送", systemImage: "arrow.up.circle.fill")
            }
            .buttonStyle(.borderedProminent)
            .disabled(model.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || model.busy)
        }
        .padding()
        .frame(maxWidth: .infinity)
        .background(.bar)
    }
}

private struct PendingBar: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        let approvals = model.timeline.pendingApprovals
        let asks = model.timeline.pendingAsks
        if !approvals.isEmpty || !asks.isEmpty {
            VStack(alignment: .leading, spacing: 10) {
                Text(asks.isEmpty ? "需要你确认" : "需要你处理")
                    .font(.subheadline.weight(.semibold))
                ForEach(approvals) { row in
                    if case .approval(_, let approvalId, let payload, _) = row {
                        VStack(alignment: .leading, spacing: 8) {
                            Text(ApprovalCopy.reason(payload)).font(.subheadline)
                            HStack {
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
                        }
                    }
                }
                ForEach(asks) { row in
                    if case .ask(_, let askId, let question) = row {
                        VStack(alignment: .leading, spacing: 8) {
                            Text(question)
                            TextField("你的回答", text: askBinding(askId), axis: .vertical)
                                .textFieldStyle(.roundedBorder)
                            Button("提交") {
                                Task { await model.resolve(askId: askId) }
                            }
                            .buttonStyle(.borderedProminent)
                            .disabled((model.askDrafts[askId] ?? "").trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                        }
                    }
                }
            }
            .padding()
            .background(Color.orange.opacity(0.08))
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
            HStack {
                if role == .user { Spacer(minLength: 40) }
                Text(text)
                    .padding(10)
                    .background(role == .user ? Color.accentColor.opacity(0.15) : Color.secondary.opacity(0.12))
                    .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                if role != .user { Spacer(minLength: 40) }
            }
        case .thinking(_, let text, let running):
            DisclosureGroup(running ? "思考中" : "思考") {
                Text(text).font(.footnote).foregroundStyle(.secondary)
            }
        case .tools(_, let cards):
            VStack(alignment: .leading, spacing: 6) {
                ForEach(cards) { card in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(card.name.isEmpty ? "工具" : card.name).font(.subheadline.weight(.semibold))
                        Text(card.status).font(.caption).foregroundStyle(.secondary)
                        if !card.description.isEmpty {
                            Text(card.description).font(.caption)
                        }
                    }
                    .padding(8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color.secondary.opacity(0.08))
                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                }
            }
        case .approval(_, _, let payload, let decided):
            Text(decided ? "已处理：\(ApprovalCopy.reason(payload))" : ApprovalCopy.reason(payload))
                .font(.footnote)
                .foregroundStyle(.secondary)
        case .ask:
            EmptyView()
        }
    }
}
