import SwiftUI

struct PairView: View {
    @EnvironmentObject private var model: AppModel
    @State private var code = ""

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    Text("在电脑上打开 Danmo Work，进入设置里的 Danmo Hub，生成配对码。手机通过 Hub 连接那台电脑，任务仍在电脑上执行。")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
                Section("Hub") {
                    TextField("https://hub.danmo.work", text: $model.hubURLText)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .keyboardType(.URL)
                }
                Section("配对码") {
                    TextField("电脑上显示的配对码", text: $code)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .textContentType(.oneTimeCode)
                }
                if !model.error.isEmpty {
                    Section {
                        Text(model.error).foregroundStyle(.red)
                    }
                }
                Section {
                    Button {
                        Task { await model.pair(code: code) }
                    } label: {
                        if model.loading {
                            ProgressView()
                        } else {
                            Text("连接")
                        }
                    }
                    .disabled(code.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || model.loading)
                }
            }
            .navigationTitle("Danmo")
            .frame(maxWidth: 640)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }
}
