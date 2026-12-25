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
        .tint(Color(red: 0.16, green: 0.45, blue: 0.38))
    }
}
