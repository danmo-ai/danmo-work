import SwiftUI

/// Keeps the transcript and the composer on opposite sides of an active fold.
/// Every pane is constrained to the geometry offered by the system so long
/// Markdown/code content cannot widen or offset the session container.
struct FoldAvoidingSession<Transcript: View, Controls: View>: View {
    @ViewBuilder var transcript: Transcript
    @ViewBuilder var controls: Controls

    var body: some View {
        GeometryReader { proxy in
            let split = FoldSplitLayout.split(size: proxy.size, division: activeDivision(in: proxy))
            switch split.axis {
            case .none:
                transcript
                    .safeAreaInset(edge: .bottom, spacing: 0) { controls }
                    .frame(width: proxy.size.width, height: proxy.size.height)
                    .clipped()
            case .vertical:
                HStack(spacing: 0) {
                    transcript
                        .frame(width: split.primary.width, height: split.primary.height)
                        .clipped()
                    Color.clear.frame(width: split.gap.width)
                    controls
                        .frame(width: split.secondary.width, height: split.secondary.height, alignment: .bottom)
                        .clipped()
                }
            case .horizontal:
                VStack(spacing: 0) {
                    transcript
                        .frame(width: split.primary.width, height: split.primary.height)
                        .clipped()
                    Color.clear.frame(height: split.gap.height)
                    controls
                        .frame(width: split.secondary.width, height: split.secondary.height, alignment: .bottom)
                        .clipped()
                }
            }
        }
    }

    private func activeDivision(in proxy: GeometryProxy) -> CGRect? {
        if #available(iOS 27.1, *) {
            return proxy.reservedRegions(kind: .division)
                .first(where: { $0.isActive && !$0.frame.isEmpty })?.frame
        }
        return nil
    }
}
