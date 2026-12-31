import SwiftUI

@main
struct DanmoApp: App {
    @StateObject private var model = AppModel()

    var body: some Scene {
        WindowGroup {
            RootView()
                .environmentObject(model)
                .onOpenURL { url in
                    model.handlePairURL(url)
                }
        }
    }
}
