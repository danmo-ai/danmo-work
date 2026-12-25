import SwiftUI
import PhotosUI
#if canImport(UIKit)
import UIKit
#endif

struct ComposerOptionsBar: View {
    @EnvironmentObject private var model: AppModel
    @Binding var attachments: [HubImageAttachment]
    @State private var photoItem: PhotosPickerItem?

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                Menu {
                    ForEach(model.primaryAgents) { agent in
                        Button {
                            model.selectedAgentID = agent.id
                        } label: {
                            Label(agent.name, systemImage: agent.id == model.selectedAgentID ? "checkmark" : "person")
                        }
                    }
                } label: {
                    ComposerChip(
                        title: model.selectedAgent?.name ?? "Agent",
                        systemImage: "person.crop.circle"
                    )
                }
                .disabled(model.primaryAgents.isEmpty)

                Menu {
                    ForEach(model.models) { item in
                        Button {
                            model.selectedModelID = item.id
                            model.selectedEffort = item.availableEfforts.contains("medium")
                                ? "medium" : (item.availableEfforts.first ?? "")
                        } label: {
                            Label(item.name, systemImage: item.id == model.selectedModelID ? "checkmark" : "cpu")
                        }
                    }
                } label: {
                    ComposerChip(title: model.selectedModel?.name ?? "模型", systemImage: "cpu")
                }
                .disabled(model.models.isEmpty)

                if let selected = model.selectedModel, !selected.availableEfforts.isEmpty {
                    Menu {
                        ForEach(selected.availableEfforts, id: \.self) { effort in
                            Button {
                                model.selectedEffort = effort
                            } label: {
                                Label(effort, systemImage: effort == model.selectedEffort ? "checkmark" : "gauge")
                            }
                        }
                    } label: {
                        ComposerChip(title: model.selectedEffort.isEmpty ? "强度" : model.selectedEffort, systemImage: "gauge")
                    }
                }

                Button {
                    Task { await model.setPlanMode(!model.planMode) }
                } label: {
                    ComposerChip(title: "Plan", systemImage: model.planMode ? "checklist.checked" : "checklist")
                        .foregroundStyle(model.planMode ? Color.accentColor : Color.secondary)
                }
                .accessibilityLabel(model.planMode ? "关闭 Plan Mode" : "开启 Plan Mode")

                PhotosPicker(selection: $photoItem, matching: .images) {
                    ComposerChip(title: "图片", systemImage: "photo.on.rectangle")
                }
                .onChange(of: photoItem) { _, item in
                    guard let item else { return }
                    Task { await importPhoto(item) }
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 4)
        }
    }

    private func importPhoto(_ item: PhotosPickerItem) async {
        defer { photoItem = nil }
        guard let data = try? await item.loadTransferable(type: Data.self) else { return }
        #if canImport(UIKit)
        guard let image = UIImage(data: data) else { return }
        let maxDimension: CGFloat = 2_048
        let scale = min(1, maxDimension / max(image.size.width, image.size.height))
        let resized: UIImage
        if scale < 1 {
            let size = CGSize(width: image.size.width * scale, height: image.size.height * scale)
            let format = UIGraphicsImageRendererFormat.default()
            format.scale = 1
            resized = UIGraphicsImageRenderer(size: size, format: format).image { _ in
                image.draw(in: CGRect(origin: .zero, size: size))
            }
        } else {
            resized = image
        }
        var quality: CGFloat = 0.86
        guard var encoded = resized.jpegData(compressionQuality: quality) else { return }
        while encoded.count > 8 * 1_024 * 1_024, quality > 0.35 {
            quality -= 0.1
            if let smaller = resized.jpegData(compressionQuality: quality) { encoded = smaller }
        }
        guard encoded.count <= 10 * 1_024 * 1_024 else {
            model.error = "图片过大，请选择较小的图片"
            return
        }
        attachments.append(HubImageAttachment(
            name: "photo-\(Int(Date().timeIntervalSince1970)).jpg",
            mimeType: "image/jpeg",
            data: encoded.base64EncodedString()
        ))
        #endif
    }
}

private struct ComposerChip: View {
    let title: String
    let systemImage: String

    var body: some View {
        Label(title, systemImage: systemImage)
            .font(.caption.weight(.medium))
            .lineLimit(1)
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
            .background(Color.secondary.opacity(0.09), in: .capsule)
    }
}

struct AttachmentStrip: View {
    @Binding var attachments: [HubImageAttachment]

    var body: some View {
        if !attachments.isEmpty {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(Array(attachments.enumerated()), id: \.offset) { index, attachment in
                        ZStack(alignment: .topTrailing) {
                            if let image = image(for: attachment) {
                                Image(uiImage: image)
                                    .resizable()
                                    .scaledToFill()
                                    .frame(width: 52, height: 52)
                                    .clipShape(.rect(cornerRadius: 9))
                            } else {
                                Label("图片", systemImage: "photo")
                                    .frame(width: 52, height: 52)
                                    .background(.quaternary, in: .rect(cornerRadius: 9))
                            }
                            Button { attachments.remove(at: index) } label: {
                                Image(systemName: "xmark.circle.fill")
                                    .foregroundStyle(.white, .black.opacity(0.55))
                            }
                            .accessibilityLabel("移除图片")
                        }
                    }
                }
                .padding(.horizontal, 12)
                .padding(.top, 6)
            }
        }
    }

    private func image(for attachment: HubImageAttachment) -> UIImage? {
        guard let data = Data(base64Encoded: attachment.data) else { return nil }
        return UIImage(data: data)
    }
}

struct PendingQueueView: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        if !model.pendingMessages.isEmpty {
            DisclosureGroup("待发送 \(model.pendingMessages.count) 条") {
                VStack(spacing: 8) {
                    ForEach(model.pendingMessages) { pending in
                        HStack(alignment: .top, spacing: 8) {
                            Text(pending.content)
                                .font(.caption)
                                .lineLimit(3)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            if model.timeline.working {
                                Button("引导") { Task { await model.steerPending(pending) } }
                                    .font(.caption.weight(.semibold))
                            }
                            Button(role: .destructive) {
                                Task { await model.deletePending(pending) }
                            } label: {
                                Image(systemName: "trash")
                            }
                            .accessibilityLabel("删除待发送消息")
                        }
                        .padding(8)
                        .background(Color.secondary.opacity(0.07), in: .rect(cornerRadius: 8))
                    }
                }
                .padding(.top, 8)
            }
            .font(.footnote)
            .padding(.horizontal, 14)
            .padding(.top, 8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color(.systemBackground))
        }
    }
}

struct NewSessionView: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var prompt = ""

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    Text("新任务")
                        .font(.title2.bold())
                    Text("第一条消息会在电脑上创建会话并立即开始执行。")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)

                    ComposerOptionsBar(attachments: $model.attachments)
                        .padding(.horizontal, -12)
                    AttachmentStrip(attachments: $model.attachments)
                        .padding(.horizontal, -12)

                    TextField("要电脑上的 Agent 做什么？", text: $prompt, axis: .vertical)
                        .lineLimit(4...12)
                        .textFieldStyle(.roundedBorder)
                        .accessibilityIdentifier("new-session.prompt")

                    Button {
                        Task {
                            await model.startSession(prompt: prompt)
                            if model.error.isEmpty { dismiss() }
                        }
                    } label: {
                        if model.busy {
                            ProgressView().frame(maxWidth: .infinity)
                        } else {
                            Label("创建并开始", systemImage: "arrow.up.circle.fill")
                                .frame(maxWidth: .infinity)
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled((prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && model.attachments.isEmpty) || model.busy)
                }
                .padding()
                .frame(maxWidth: 680)
                .frame(maxWidth: .infinity)
            }
            .navigationTitle(model.selectedProject?.name ?? "新会话")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("取消") { dismiss() }
                }
            }
            .task {
                model.attachments = []
                if model.primaryAgents.isEmpty || model.models.isEmpty { await model.loadComposerOptions() }
            }
        }
    }
}
