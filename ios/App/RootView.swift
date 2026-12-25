import SwiftUI

struct RootView: View {
    @EnvironmentObject private var model: AppModel

    var body: some View {
        Group {
            if model.paired {
                WorkspaceView()
            } else {
                PairView()
            }
        }
        .overlay(alignment: .top) {
            if !model.notice.isEmpty {
                Label(model.notice, systemImage: "checkmark.circle.fill")
                    .font(.subheadline.weight(.medium))
                    .padding(.horizontal, 16)
                    .padding(.vertical, 11)
                    .background(.regularMaterial, in: .capsule)
                    .padding(.top, 8)
                    .onAppear {
                        Task {
                            try? await Task.sleep(for: .seconds(2.5))
                            model.notice = ""
                        }
                    }
            }
        }
        .tint(Color(red: 0.16, green: 0.45, blue: 0.38))
    }
}
