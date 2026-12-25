import SwiftUI

struct MobileLibraryView: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            TabView {
                ActivityCenterView()
                    .tabItem { Label("任务", systemImage: "bolt.horizontal.circle") }
                AgentCatalogView()
                    .tabItem { Label("Agent", systemImage: "person.crop.circle.badge.checkmark") }
                SkillCatalogView()
                    .tabItem { Label("技能", systemImage: "puzzlepiece.extension") }
                MemoryBrowserView()
                    .tabItem { Label("记忆", systemImage: "brain") }
                ConnectionSettingsView()
                    .tabItem { Label("连接", systemImage: "link") }
            }
            .navigationTitle("资源库")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("完成") { dismiss() } }
        }
    }
}

private struct ActivityCenterView: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        List {
            ForEach(model.activities) { activity in
                VStack(alignment: .leading, spacing: 6) {
                    Label(activityTitle(activity), systemImage: icon(activity.state))
                    Text(activity.sessionId).font(.caption.monospaced()).foregroundStyle(.secondary)
                    if let count = activity.pendingApprovalCount, count > 0 {
                        Text("\(count) 项等待确认").font(.caption).foregroundStyle(.orange)
                    }
                }
                .contentShape(Rectangle())
                .onTapGesture { open(activity) }
            }
        }
        .overlay {
            if model.activities.isEmpty {
                ContentUnavailableView("没有进行中的任务", systemImage: "checkmark.circle")
            }
        }
        .task { await model.refreshActivity() }
        .refreshable { await model.refreshActivity() }
    }

    private func open(_ activity: HubSessionActivity) {
        guard let session = model.sessions.first(where: { $0.id == activity.sessionId }) else { return }
        model.selectedSessionID = session.id
        dismiss()
    }

    private func activityTitle(_ activity: HubSessionActivity) -> String {
        model.sessions.first { $0.id == activity.sessionId }?.displayTitle ?? activity.state
    }

    private func icon(_ state: String) -> String {
        state == "waiting" ? "exclamationmark.circle" : "arrow.triangle.2.circlepath"
    }
}

private struct AgentCatalogView: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        List(model.agents) { agent in
            NavigationLink {
                ScrollView {
                    VStack(alignment: .leading, spacing: 16) {
                        Label(agent.name, systemImage: agent.mode == "primary" ? "person.crop.circle" : "person.2")
                            .font(.title2.bold())
                        if !agent.description.isEmpty { Text(agent.description).foregroundStyle(.secondary) }
                        LabeledContent("类型", value: agent.mode == "primary" ? "主 Agent" : "专家")
                        if !agent.persona.isEmpty {
                            Text("角色").font(.headline)
                            MarkdownContentView(text: agent.persona)
                        }
                        if let skills = agent.skillIds, !skills.isEmpty {
                            Text("技能").font(.headline)
                            Text(skills.joined(separator: "、"))
                        }
                        if let tools = agent.tools, !tools.isEmpty {
                            Text("工具").font(.headline)
                            ForEach(tools, id: \.toolId) { tool in
                                Label(tool.toolId, systemImage: "wrench.and.screwdriver")
                            }
                        }
                    }
                    .padding()
                    .frame(maxWidth: 720, alignment: .leading)
                    .frame(maxWidth: .infinity)
                }
                .navigationTitle(agent.name)
            } label: {
                VStack(alignment: .leading, spacing: 4) {
                    Text(agent.name).font(.headline)
                    Text(agent.description.isEmpty ? agent.mode : agent.description)
                        .font(.caption).foregroundStyle(.secondary).lineLimit(2)
                }
            }
        }
        .task { if model.agents.isEmpty { await model.loadComposerOptions() } }
    }
}

private struct SkillCatalogView: View {
    @EnvironmentObject private var model: AppModel
    @State private var skills: [HubSkill] = []
    @State private var error = ""

    var body: some View {
        List(skills) { skill in
            NavigationLink {
                ScrollView {
                    VStack(alignment: .leading, spacing: 16) {
                        Text(skill.description).foregroundStyle(.secondary)
                        if !skill.systemHint.isEmpty { MarkdownContentView(text: skill.systemHint) }
                        if !skill.body.isEmpty { MarkdownContentView(text: skill.body) }
                    }
                    .padding()
                    .frame(maxWidth: 720, alignment: .leading)
                    .frame(maxWidth: .infinity)
                }
                .navigationTitle(skill.name)
            } label: {
                VStack(alignment: .leading, spacing: 4) {
                    Label(skill.name, systemImage: skill.builtin ? "checkmark.seal" : "puzzlepiece.extension")
                    Text(skill.description).font(.caption).foregroundStyle(.secondary).lineLimit(2)
                }
            }
        }
        .overlay {
            if skills.isEmpty, error.isEmpty { ProgressView() }
            if !error.isEmpty { ContentUnavailableView("无法加载技能", systemImage: "exclamationmark.triangle", description: Text(error)) }
        }
        .task { await load() }
        .refreshable { await load() }
    }

    private func load() async {
        guard let client = model.client else { return }
        do {
            skills = try await client.skills(projectId: model.selectedProjectID)
            error = ""
        } catch { self.error = error.localizedDescription }
    }
}

private struct ConnectionSettingsView: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        Form {
            Section("Danmo Hub") {
                LabeledContent("状态", value: model.offline ? "电脑离线" : "已配对")
                LabeledContent("Hub") { Text(model.hubURLText).textSelection(.enabled) }
                LabeledContent("设备 ID") { Text(model.deviceId).textSelection(.enabled) }
            }
            Section("当前项目") {
                LabeledContent("名称", value: model.selectedProject?.name ?? "未选择")
                if let directory = model.selectedProject?.directory {
                    LabeledContent("目录") { Text(directory).textSelection(.enabled) }
                }
            }
            Section("模型") {
                ForEach(model.models) { item in
                    VStack(alignment: .leading, spacing: 4) {
                        Label(item.name, systemImage: item.vision ? "eye" : "cpu")
                        Text("\(item.providerId) · 上下文 \(item.contextWindow.formatted())")
                            .font(.caption).foregroundStyle(.secondary)
                    }
                }
            }
        }
    }
}

private struct MemoryBrowserView: View {
    @EnvironmentObject private var model: AppModel
    @State private var memories: [HubMemory] = []
    @State private var error = ""

    var body: some View {
        List {
            ForEach(memories) { memory in
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Text(memory.key).font(.headline)
                        Spacer()
                        Text(memory.scope).font(.caption).foregroundStyle(.secondary)
                    }
                    Text(memory.content).font(.subheadline).textSelection(.enabled)
                }
                .swipeActions(edge: .trailing) {
                    Button("删除", role: .destructive) {
                        Task { await delete(memory) }
                    }
                }
            }
        }
        .overlay {
            if memories.isEmpty, error.isEmpty {
                ContentUnavailableView("暂无记忆", systemImage: "brain")
            }
            if !error.isEmpty { ContentUnavailableView("无法加载记忆", systemImage: "exclamationmark.triangle", description: Text(error)) }
        }
        .task { await load() }
        .refreshable { await load() }
    }

    private func load() async {
        guard let client = model.client else { return }
        do {
            memories = try await client.memories(projectId: model.selectedProjectID, allAgents: true)
            error = ""
        } catch { self.error = error.localizedDescription }
    }

    private func delete(_ memory: HubMemory) async {
        guard let client = model.client else { return }
        do {
            try await client.deleteMemory(memory)
            memories.removeAll { $0.id == memory.id }
        } catch { self.error = error.localizedDescription }
    }
}
