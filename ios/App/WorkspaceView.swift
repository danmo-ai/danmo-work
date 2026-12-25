import SwiftUI

/// Three-column workspace. Compact width, including the iPhone Duo outer display,
/// collapses to one pane. Regular width shows projects, sessions, and the session together.
struct WorkspaceView: View {
    @EnvironmentObject private var model: AppModel
    @State private var columnVisibility = NavigationSplitViewVisibility.all

    var body: some View {
        NavigationSplitView(columnVisibility: $columnVisibility) {
            ProjectColumn()
                .navigationSplitViewColumnWidth(min: 220, ideal: 260, max: 320)
        } content: {
            SessionColumn()
                .navigationSplitViewColumnWidth(min: 240, ideal: 300, max: 380)
        } detail: {
            SessionDetail()
        }
        .navigationSplitViewStyle(.balanced)
        .task {
            #if DEBUG
            if ProcessInfo.processInfo.arguments.contains("-DanmoPreview") { return }
            #endif
            await model.loadProjects()
        }
        .onChange(of: model.selectedProjectID) { _, id in
            guard let id, let project = model.projects.first(where: { $0.id == id }) else {
                model.sessions = []
                model.selectedSessionID = nil
                return
            }
            #if DEBUG
            if ProcessInfo.processInfo.arguments.contains("-DanmoPreview") { return }
            #endif
            Task { await model.openProject(project) }
        }
        .onChange(of: model.selectedSessionID) { _, id in
            guard let id, let session = model.sessions.first(where: { $0.id == id }) else { return }
            #if DEBUG
            if ProcessInfo.processInfo.arguments.contains("-DanmoPreview") { return }
            #endif
            Task { await model.openSession(session) }
        }
    }
}

private struct ProjectColumn: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        List(selection: $model.selectedProjectID) {
            if model.offline {
                Text("电脑离线。请确认电脑上的 Danmo Work 已打开，并且 Hub 已连接。")
                    .foregroundStyle(.orange)
            }
            if !model.error.isEmpty, !model.offline, model.selectedSessionID == nil {
                Text(model.error).foregroundStyle(.red)
            }
            ForEach(model.projects) { project in
                VStack(alignment: .leading, spacing: 4) {
                    Text(project.name).font(.headline)
                    if let directory = project.directory, !directory.isEmpty {
                        Text(directory).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                    }
                }
                .tag(project.id)
            }
        }
        .navigationTitle("项目")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button {
                    model.unpair()
                } label: {
                    Label("解除配对", systemImage: "link.badge.minus")
                }
            }
        }
        .refreshable { await model.loadProjects() }
        .overlay {
            if model.loading && model.projects.isEmpty {
                ProgressView()
            } else if model.projects.isEmpty && !model.loading {
                ContentUnavailableView("暂无项目", systemImage: "folder", description: Text("在电脑上的 Danmo Work 里创建项目后，这里会同步出现。"))
            }
        }
    }
}

private struct SessionColumn: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        List(selection: $model.selectedSessionID) {
            ForEach(model.sessions) { session in
                VStack(alignment: .leading, spacing: 4) {
                    Text(session.displayTitle)
                    Text(session.status ?? "idle")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                .tag(session.id)
            }
        }
        .navigationTitle(model.selectedProject?.name ?? "会话")
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Button {
                    Task { await model.createSession() }
                } label: {
                    Label("新会话", systemImage: "square.and.pencil")
                }
                .disabled(model.selectedProjectID == nil)
            }
        }
        .refreshable { await model.loadSessions() }
        .overlay {
            if model.selectedProjectID == nil {
                ContentUnavailableView("选择项目", systemImage: "folder", description: Text("从项目列表里选一个项目。"))
            } else if model.sessions.isEmpty {
                ContentUnavailableView("暂无会话", systemImage: "bubble.left.and.bubble.right", description: Text("新建会话，或在电脑上开始一个会话。"))
            }
        }
    }
}

private struct SessionDetail: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        if let session = model.selectedSession {
            SessionView(session: session)
        } else {
            ContentUnavailableView("选择会话", systemImage: "bubble.left", description: Text("打开一个会话后，这里显示电脑上的进度。"))
        }
    }
}
