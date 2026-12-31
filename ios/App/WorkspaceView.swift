import SwiftUI

/// Three-column workspace. Compact width, including the iPhone Duo outer display,
/// collapses to one pane. Regular width shows projects, sessions, and the session together.
struct WorkspaceView: View {
    @EnvironmentObject private var model: AppModel
    @State private var columnVisibility = NavigationSplitViewVisibility.automatic
    @State private var layout = WorkspaceColumnLayout.compact
    @State private var foldActive = false

    var body: some View {
        Group {
            if layout == .sessionDetail {
                NavigationSplitView(columnVisibility: $columnVisibility) {
                    SessionColumn(showsProjectPicker: true)
                        .navigationSplitViewColumnWidth(min: 240, ideal: 280, max: 340)
                } detail: {
                    SessionDetail()
                }
            } else {
                NavigationSplitView(columnVisibility: $columnVisibility) {
                    ProjectColumn()
                        .navigationSplitViewColumnWidth(min: 200, ideal: 240, max: 300)
                } content: {
                    SessionColumn()
                        .navigationSplitViewColumnWidth(min: 220, ideal: 260, max: 320)
                } detail: {
                    SessionDetail()
                }
            }
        }
        .navigationSplitViewStyle(.balanced)
        .onGeometryChange(for: CGFloat.self) { proxy in
            proxy.size.width
        } action: { width in
            let next = WorkspaceColumnLayout(offeredWidth: width)
            guard next != layout else { return }
            layout = next
            // Only reset visibility when crossing a layout tier. A user's
            // manual sidebar toggle survives resizes within the same tier.
            if foldActive {
                columnVisibility = .detailOnly
            } else {
                switch next {
                case .compact: columnVisibility = .automatic
                case .sessionDetail: columnVisibility = .doubleColumn
                case .threeColumn: columnVisibility = .all
                }
            }
        }
        .onGeometryChange(for: Bool.self) { proxy in
            if #available(iOS 27.1, *) {
                return proxy.reservedRegions(kind: .division).contains { $0.isActive && !$0.frame.isEmpty }
            }
            return false
        } action: { active in
            guard active != foldActive else { return }
            foldActive = active
            if active {
                columnVisibility = .detailOnly
            } else {
                switch layout {
                case .compact: columnVisibility = .automatic
                case .sessionDetail: columnVisibility = .doubleColumn
                case .threeColumn: columnVisibility = .all
                }
            }
        }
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
    @State private var query = ""
    @State private var confirmUnpair = false
    @State private var showingNewProject = false
    @State private var showingLibrary = false
    @State private var showingFiles = false
    @State private var projectName = ""
    @State private var projectDirectory = ""
    @State private var renameProject: HubProject?
    @State private var deleteProject: HubProject?

    private var filteredProjects: [HubProject] {
        guard !query.isEmpty else { return model.projects }
        return model.projects.filter {
            $0.name.localizedCaseInsensitiveContains(query) || ($0.directory ?? "").localizedCaseInsensitiveContains(query)
        }
    }

    var body: some View {
        List(selection: $model.selectedProjectID) {
            if model.offline {
                Text("电脑离线。请确认电脑上的 Danmo Work 已打开，并且 Hub 已连接。")
                    .foregroundStyle(.orange)
            }
            if !model.error.isEmpty, !model.offline, model.selectedSessionID == nil {
                Text(model.error).foregroundStyle(.red)
            }
            ForEach(filteredProjects) { project in
                VStack(alignment: .leading, spacing: 4) {
                    Label(project.name, systemImage: "folder.fill")
                        .font(.headline)
                    if let directory = project.directory, !directory.isEmpty {
                        Text(directory).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                    }
                }
                .tag(project.id)
                .accessibilityIdentifier("project.row.\(project.id)")
                .contextMenu {
                    Button("浏览文件", systemImage: "folder") {
                        model.selectedProjectID = project.id
                        showingFiles = true
                    }
                    Button("重命名或移动", systemImage: "pencil") {
                        projectName = project.name
                        projectDirectory = project.directory ?? ""
                        renameProject = project
                    }
                    Button("删除项目", systemImage: "trash", role: .destructive) {
                        deleteProject = project
                    }
                }
            }
        }
        .searchable(text: $query, prompt: "搜索项目")
        .navigationTitle("项目")
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                Button { showingNewProject = true } label: {
                    Label("新建项目", systemImage: "folder.badge.plus")
                }
                Menu {
                    Button { showingLibrary = true } label: {
                        Label("资源库", systemImage: "square.grid.2x2")
                    }
                    if let project = model.selectedProject {
                        Button { showingFiles = true } label: {
                            Label("浏览 \(project.name) 的文件", systemImage: "folder")
                        }
                    }
                    Divider()
                    Button(role: .destructive) { confirmUnpair = true } label: {
                        Label("解除配对", systemImage: "link.badge.minus")
                    }
                } label: {
                    Label("更多", systemImage: "ellipsis")
                }
            }
        }
        .sheet(isPresented: $showingNewProject) {
            NavigationStack {
                Form {
                    Section("项目") {
                        TextField("项目名称", text: $projectName)
                        TextField("电脑上的目录（留空自动创建）", text: $projectDirectory)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                    }
                    Section {
                        Button("创建项目") {
                            Task {
                                await model.createProject(name: projectName, directory: projectDirectory)
                                if model.error.isEmpty {
                                    projectName = ""
                                    projectDirectory = ""
                                    showingNewProject = false
                                }
                            }
                        }
                        .disabled(projectName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                }
                .navigationTitle("新建项目")
                .toolbar { Button("取消") { showingNewProject = false } }
            }
        }
        .sheet(isPresented: $showingLibrary) {
            MobileLibraryView()
        }
        .sheet(isPresented: $showingFiles) {
            NavigationStack {
                if let project = model.selectedProject {
                    RemoteFileBrowserView(project: project)
                        .toolbar { Button("完成") { showingFiles = false } }
                }
            }
        }
        .alert("编辑项目", isPresented: Binding(
            get: { renameProject != nil },
            set: { if !$0 { renameProject = nil } }
        )) {
            TextField("项目名称", text: $projectName)
            TextField("电脑上的目录", text: $projectDirectory)
            Button("保存") {
                if let project = renameProject {
                    Task { await model.renameProject(project, name: projectName, directory: projectDirectory) }
                }
                renameProject = nil
            }
            Button("取消", role: .cancel) { renameProject = nil }
        }
        .confirmationDialog("删除项目及其会话？此操作不可撤销。", isPresented: Binding(
            get: { deleteProject != nil },
            set: { if !$0 { deleteProject = nil } }
        ), titleVisibility: .visible) {
            if let project = deleteProject {
                Button("删除项目", role: .destructive) {
                    Task { await model.deleteProject(project) }
                    deleteProject = nil
                }
            }
            Button("取消", role: .cancel) { deleteProject = nil }
        }
        .confirmationDialog("解除这台电脑的配对？", isPresented: $confirmUnpair, titleVisibility: .visible) {
            Button("解除配对", role: .destructive) { model.unpair() }
            Button("取消", role: .cancel) {}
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
    var showsProjectPicker = false
    @State private var query = ""
    @State private var showingNewSession = false
    @State private var renameSession: HubSession?
    @State private var deleteSession: HubSession?
    @State private var renameText = ""

    private var filteredSessions: [HubSession] {
        guard !query.isEmpty else { return model.sessions }
        return model.sessions.filter { $0.displayTitle.localizedCaseInsensitiveContains(query) }
    }

    var body: some View {
        List(selection: $model.selectedSessionID) {
            ForEach(filteredSessions) { session in
                let status = liveStatus(session)
                VStack(alignment: .leading, spacing: 6) {
                    Text(session.displayTitle).lineLimit(2)
                    HStack(spacing: 6) {
                        Image(systemName: "circle.fill")
                            .font(.system(size: 6))
                            .foregroundStyle(status.color)
                            .symbolEffect(.pulse, options: .repeating, isActive: status.live)
                        Text(status.title)
                        if let time = sessionTimeText(session.updatedAt), !time.isEmpty {
                            Text("·")
                            Text(time)
                        }
                    }
                    .font(.caption)
                    .foregroundStyle(.secondary)
                }
                .padding(.vertical, 3)
                .tag(session.id)
                .accessibilityIdentifier("session.row.\(session.id)")
                .contextMenu {
                    Button("重命名", systemImage: "pencil") {
                        renameText = session.displayTitle
                        renameSession = session
                    }
                    Button(model.showingArchivedSessions ? "取消归档" : "归档", systemImage: "archivebox") {
                        Task { await model.setSessionArchived(session, archived: !model.showingArchivedSessions) }
                    }
                    Button("删除", systemImage: "trash", role: .destructive) {
                        deleteSession = session
                    }
                }
                .swipeActions(edge: .trailing) {
                    Button(model.showingArchivedSessions ? "取消归档" : "归档") {
                        Task { await model.setSessionArchived(session, archived: !model.showingArchivedSessions) }
                    }
                    .tint(.orange)
                    Button("删除", role: .destructive) {
                        deleteSession = session
                    }
                    .tint(.red)
                }
            }
        }
        .searchable(text: $query, prompt: "搜索会话")
        .navigationTitle(model.selectedProject?.name ?? "会话")
        .toolbar {
            if showsProjectPicker {
                ToolbarItem(placement: .topBarLeading) {
                    Menu {
                        ForEach(model.projects) { project in
                            Button {
                                model.selectedProjectID = project.id
                            } label: {
                                Label(project.name, systemImage: project.id == model.selectedProjectID ? "checkmark" : "folder")
                            }
                        }
                    } label: {
                        Label("项目", systemImage: "folder")
                    }
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                Button {
                    Task { await model.setShowingArchivedSessions(!model.showingArchivedSessions) }
                } label: {
                    Label(model.showingArchivedSessions ? "返回会话" : "已归档会话",
                          systemImage: model.showingArchivedSessions ? "tray" : "archivebox")
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                Button {
                    showingNewSession = true
                } label: {
                    Label("新会话", systemImage: "square.and.pencil")
                }
                .disabled(model.selectedProjectID == nil || model.showingArchivedSessions)
                .accessibilityIdentifier("session.new")
            }
        }
        .sheet(isPresented: $showingNewSession) {
            NewSessionView()
        }
        .alert("重命名会话", isPresented: Binding(
            get: { renameSession != nil },
            set: { if !$0 { renameSession = nil } }
        )) {
            TextField("会话名称", text: $renameText)
            Button("保存") {
                if let session = renameSession {
                    Task { await model.renameSession(session, title: renameText) }
                }
                renameSession = nil
            }
            Button("取消", role: .cancel) { renameSession = nil }
        }
        .confirmationDialog("删除这个会话？此操作不可撤销。", isPresented: Binding(
            get: { deleteSession != nil },
            set: { if !$0 { deleteSession = nil } }
        ), titleVisibility: .visible) {
            if let session = deleteSession {
                Button("删除", role: .destructive) {
                    Task { await model.deleteSession(session) }
                    deleteSession = nil
                }
            }
            Button("取消", role: .cancel) { deleteSession = nil }
        }
        .refreshable { await model.loadSessions() }
        .task(id: "\(model.selectedProjectID ?? "")-\(model.showingArchivedSessions)") {
            #if DEBUG
            if ProcessInfo.processInfo.arguments.contains("-DanmoPreview") { return }
            #endif
            guard model.selectedProjectID != nil, !model.showingArchivedSessions else { return }
            while !Task.isCancelled {
                let before = Set(model.activities.map(\.sessionId))
                await model.refreshActivity()
                let after = Set(model.activities.map(\.sessionId))
                // A finished turn drops its activity entry; refresh the
                // persisted statuses so rows do not stay "运行中".
                if !before.subtracting(after).isEmpty {
                    await model.loadSessions()
                }
                try? await Task.sleep(for: .seconds(5))
            }
        }
        .overlay {
            if model.selectedProjectID == nil {
                ContentUnavailableView("选择项目", systemImage: "folder", description: Text("从项目列表里选一个项目。"))
            } else if model.sessions.isEmpty {
                ContentUnavailableView("暂无会话", systemImage: "bubble.left.and.bubble.right", description: Text("新建会话，或在电脑上开始一个会话。"))
            }
        }
    }

    /// Live activity wins over the persisted session status: the list shows
    /// running/waiting state without reopening the session.
    private func liveStatus(_ session: HubSession) -> (title: String, color: Color, live: Bool) {
        if let activity = model.activities.first(where: { $0.sessionId == session.id }) {
            if activity.state == "awaiting_approval" {
                return ("待确认", .orange, false)
            }
            if activity.state == "running" {
                return ("运行中", .green, true)
            }
        }
        let status = session.status
        return (statusTitle(status), statusColor(status), status == "running" || status == "queued")
    }

    private func sessionTimeText(_ raw: String?) -> String? {
        guard let raw, !raw.isEmpty else { return nil }
        let parser = ISO8601DateFormatter()
        parser.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        var date = parser.date(from: raw)
        if date == nil {
            parser.formatOptions = [.withInternetDateTime]
            date = parser.date(from: raw)
        }
        guard let date else { return String(raw.prefix(10)) }
        let calendar = Calendar.current
        if calendar.isDateInToday(date) {
            return date.formatted(date: .omitted, time: .shortened)
        }
        if calendar.isDateInYesterday(date) { return "昨天" }
        if calendar.isDate(date, equalTo: .now, toGranularity: .year) {
            return date.formatted(.dateTime.month(.twoDigits).day(.twoDigits))
        }
        return date.formatted(.dateTime.year().month(.twoDigits).day(.twoDigits))
    }

    private func statusColor(_ status: String?) -> Color {
        switch status {
        case "running", "queued": .green
        case "waiting_accept", "waiting", "blocked": .orange
        case "failed": .red
        default: .secondary
        }
    }

    private func statusTitle(_ status: String?) -> String {
        switch status {
        case "running": "运行中"
        case "queued": "排队中"
        case "waiting_accept", "waiting": "等待处理"
        case "failed": "失败"
        case "archived": "已归档"
        default: "空闲"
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
