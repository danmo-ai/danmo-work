import SwiftUI

/// Keeps the transcript and the composer on opposite sides of an active fold.
/// Split views already adapt; this custom session chrome does not, so it reads the division itself.
struct FoldAvoidingSession<Transcript: View, Controls: View>: View {
    @ViewBuilder var transcript: Transcript
    @ViewBuilder var controls: Controls

    var body: some View {
        GeometryReader { proxy in
            let split = FoldSplitLayout.split(size: proxy.size, division: activeDivision(in: proxy))
            switch split.axis {
            case .none:
                VStack(spacing: 0) {
                    transcript
                    controls
                }
            case .vertical:
                HStack(spacing: 0) {
                    transcript.frame(width: split.primary.width, height: split.primary.height)
                    Color.clear.frame(width: split.gap.width)
                    controls.frame(width: split.secondary.width, height: split.secondary.height)
                }
            case .horizontal:
                VStack(spacing: 0) {
                    transcript.frame(width: split.primary.width, height: split.primary.height)
                    Color.clear.frame(height: split.gap.height)
                    controls.frame(width: split.secondary.width, height: split.secondary.height)
                }
            }
        }
    }

    private func activeDivision(in proxy: GeometryProxy) -> CGRect? {
        if #available(iOS 27.1, *) {
            return proxy.reservedRegions(kind: .division).first?.frame
        }
        return nil
    }
}
