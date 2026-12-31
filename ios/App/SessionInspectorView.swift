import SwiftUI
#if canImport(UIKit)
import UIKit
#endif

struct SessionInspectorView: View {
    let session: HubSession
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            TabView {
                SessionPlanView(rows: model.timeline.rows)
                    .tabItem { Label("计划", systemImage: "checklist") }
                if let project = model.selectedProject {
                    RemoteFileBrowserView(project: project)
                        .tabItem { Label("文件", systemImage: "folder") }
                }
                SessionChangesView(session: session)
                    .tabItem { Label("变更", systemImage: "plus.forwardslash.minus") }
                SessionUsageView(session: session)
                    .tabItem { Label("用量", systemImage: "chart.bar") }
            }
            .navigationTitle(session.displayTitle)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { Button("完成") { dismiss() } }
        }
    }
}

struct RemoteFileBrowserView: View {
    let project: HubProject
    @EnvironmentObject private var model: AppModel

    var body: some View {
        RemoteDirectoryView(project: project, path: "", title: project.name)
    }
}

private struct RemoteDirectoryView: View {
    @EnvironmentObject private var model: AppModel
    let project: HubProject
    let path: String
    let title: String
    @State private var nodes: [HubFileNode] = []
    @State private var loading = true
    @State private var error = ""

    var body: some View {
        List {
            if !error.isEmpty {
                Label(error, systemImage: "exclamationmark.triangle").foregroundStyle(.red)
            }
            ForEach(nodes, id: \.path) { node in
                if node.isDir {
                    NavigationLink {
                        RemoteDirectoryView(project: project, path: node.path, title: node.name)
                    } label: {
                        Label(node.name, systemImage: "folder")
                    }
                } else {
                    NavigationLink {
                        RemoteFileContentView(project: project, path: node.path, name: node.name)
                    } label: {
                        HStack {
                            Label(node.name, systemImage: icon(for: node.name))
                            Spacer()
                            if let size = node.size {
                                Text(ByteCountFormatter.string(fromByteCount: Int64(size), countStyle: .file))
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                }
            }
        }
        .overlay {
            if loading { ProgressView() }
            if !loading, nodes.isEmpty, error.isEmpty {
                ContentUnavailableView("空目录", systemImage: "folder")
            }
        }
        .navigationTitle(title)
        .navigationBarTitleDisplayMode(.inline)
        .task(id: path) { await load() }
        .refreshable { await load() }
    }

    private func load() async {
        guard let client = model.client else { return }
        loading = true
        defer { loading = false }
        do {
            nodes = try await client.projectFiles(projectId: project.id, path: path)
            error = ""
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func icon(for name: String) -> String {
        fileIconSymbol(for: name)
    }
}

/// Shared file-type symbol for browsers, change lists and turn-end file cards.
func fileIconSymbol(for name: String) -> String {
    switch (name as NSString).pathExtension.lowercased() {
    case "swift", "rs", "go", "ts", "js", "json", "yaml", "yml": "chevron.left.forwardslash.chevron.right"
    case "md", "txt": "text.document"
    case "png", "jpg", "jpeg", "gif", "webp": "photo"
    default: "doc"
    }
}

private extension HubFileContent {
    var binaryData: Data? {
        let encoded = content.split(separator: ",").last.map(String.init) ?? content
        return Data(base64Encoded: encoded)
    }
}

struct RemoteFileContentView: View {
    @EnvironmentObject private var model: AppModel
    let project: HubProject
    let path: String
    let name: String
    @State private var file: HubFileContent?
    @State private var error = ""
    @State private var editing = false

    var body: some View {
        ScrollView {
            Group {
                if let file {
                    if file.binary, let data = file.binaryData,
                       let image = UIImage(data: data) {
                        Image(uiImage: image)
                            .resizable()
                            .scaledToFit()
                            .frame(maxWidth: .infinity)
                    } else if file.binary {
                        ContentUnavailableView(
                            "二进制文件",
                            systemImage: "doc",
                            description: Text("\(ByteCountFormatter.string(fromByteCount: Int64(file.size), countStyle: .file))")
                        )
                    } else if path.hasSuffix(".md") {
                        MarkdownContentView(text: file.content)
                    } else {
                        Text(file.content)
                            .font(.caption.monospaced())
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                } else if !error.isEmpty {
                    ContentUnavailableView("无法读取文件", systemImage: "exclamationmark.triangle", description: Text(error))
                } else {
                    ProgressView()
                }
            }
            .padding()
            .frame(maxWidth: 900)
            .frame(maxWidth: .infinity)
        }
        .navigationTitle(name)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if let file, !file.binary {
                Button("编辑") { editing = true }
            }
        }
        .sheet(isPresented: $editing) {
            if let file {
                RemoteTextEditorSheet(project: project, file: file) { updated in
                    self.file?.content = updated
                }
            }
        }
        .task { await load() }
    }

    private func load() async {
        guard let client = model.client else { return }
        do { file = try await client.projectFileContent(projectId: project.id, path: path) }
        catch { self.error = error.localizedDescription }
    }
}

private struct RemoteTextEditorSheet: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    let project: HubProject
    let file: HubFileContent
    let onSave: (String) -> Void
    @State private var draft: String
    @State private var saving = false
    @State private var confirmDiscard = false
    @State private var error = ""

    init(project: HubProject, file: HubFileContent, onSave: @escaping (String) -> Void) {
        self.project = project
        self.file = file
        self.onSave = onSave
        _draft = State(initialValue: file.content)
    }

    var body: some View {
        NavigationStack {
            TextEditor(text: $draft)
                .font(.body.monospaced())
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
                .scrollDismissesKeyboard(.interactively)
                .padding(8)
                .navigationTitle(file.name)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("取消") {
                            if draft != file.content { confirmDiscard = true } else { dismiss() }
                        }
                    }
                    ToolbarItem(placement: .confirmationAction) {
                        Button(saving ? "保存中" : "保存") { Task { await save() } }
                            .disabled(saving || draft == file.content)
                    }
                }
                .confirmationDialog("放弃未保存的修改？", isPresented: $confirmDiscard) {
                    Button("放弃修改", role: .destructive) { dismiss() }
                    Button("继续编辑", role: .cancel) {}
                }
                .alert("保存失败", isPresented: Binding(get: { !error.isEmpty }, set: { if !$0 { error = "" } })) {
                    Button("好") { error = "" }
                } message: { Text(error) }
        }
        .interactiveDismissDisabled(draft != file.content)
    }

    private func save() async {
        guard let client = model.client else { return }
        saving = true
        defer { saving = false }
        do {
            try await client.writeProjectFile(projectId: project.id, path: file.path, content: draft)
            onSave(draft)
            model.notice = "文件已保存"
            dismiss()
        } catch {
            self.error = error.localizedDescription
        }
    }
}

private struct SessionChangesView: View {
    @EnvironmentObject private var model: AppModel
    let session: HubSession
    @State private var changes: [HubFileChange] = []
    @State private var loading = true
    @State private var error = ""

    var body: some View {
        List {
            if !error.isEmpty { Text(error).foregroundStyle(.red) }
            ForEach(changes, id: \.seq) { change in
                DisclosureGroup {
                    VStack(alignment: .leading, spacing: 8) {
                        Label(change.op, systemImage: "pencil")
                        if change.op != "delete", let project = model.selectedProject {
                            let relative = change.projectRelativePath(directory: project.directory)
                            NavigationLink {
                                RemoteFileContentView(
                                    project: project,
                                    path: relative,
                                    name: (relative as NSString).lastPathComponent
                                )
                            } label: {
                                Label("查看文件", systemImage: "doc.text.magnifyingglass")
                            }
                        }
                        if let diff = change.diff, !diff.isEmpty {
                            CodeBlockView(code: diff, language: "diff")
                        } else {
                            Text("这个操作没有文本 diff").font(.caption).foregroundStyle(.secondary)
                        }
                    }
                    .padding(.top, 8)
                } label: {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(change.path).font(.subheadline.weight(.medium)).lineLimit(2)
                        Text("\(change.tool) · \(change.op)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
        }
        .overlay {
            if loading { ProgressView() }
            if !loading, changes.isEmpty, error.isEmpty {
                ContentUnavailableView("暂无文件变更", systemImage: "doc.on.doc")
            }
        }
        .task { await load() }
        .refreshable { await load() }
    }

    private func load() async {
        guard let client = model.client else { return }
        loading = true
        defer { loading = false }
        do {
            changes = try await client.sessionFileChanges(sessionId: session.id)
            error = ""
        } catch {
            self.error = error.localizedDescription
        }
    }
}

private struct SessionUsageView: View {
    @EnvironmentObject private var model: AppModel
    let session: HubSession
    @State private var usage: HubUsageBreakdown?
    @State private var error = ""

    var body: some View {
        Form {
            if let usage {
                Section("总计") {
                    LabeledContent("Token", value: usage.summary.totalTokens.formatted())
                    LabeledContent("输入", value: usage.summary.promptTokens.formatted())
                    LabeledContent("输出", value: usage.summary.completionTokens.formatted())
                    LabeledContent("模型调用", value: usage.summary.callCount.formatted())
                    LabeledContent("任务轮次", value: usage.summary.turnCount.formatted())
                }
                if let models = usage.models, !models.isEmpty {
                    Section("按模型") {
                        ForEach(models, id: \.refId) { row in
                            LabeledContent(row.model ?? row.refId, value: row.totalTokens.formatted())
                        }
                    }
                }
            } else if !error.isEmpty {
                Text(error).foregroundStyle(.red)
            } else {
                ProgressView()
            }
        }
        .task { await load() }
        .refreshable { await load() }
    }

    private func load() async {
        guard let client = model.client else { return }
        do { usage = try await client.sessionUsage(sessionId: session.id) }
        catch { self.error = error.localizedDescription }
    }
}
