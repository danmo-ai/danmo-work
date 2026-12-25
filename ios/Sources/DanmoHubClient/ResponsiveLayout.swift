import CoreGraphics
import Foundation

/// Width-driven workspace geometry. Size classes describe traits, not whether
/// three useful columns fit; Duo can be regular-width in either pose.
public enum WorkspaceColumnLayout: Equatable, Sendable {
    case compact
    case sessionDetail
    case threeColumn

    public init(offeredWidth: CGFloat) {
        switch offeredWidth {
        case ..<760:
            self = .compact
        case 760..<1_200:
            self = .sessionDetail
        default:
            self = .threeColumn
        }
    }

    public var showsProjects: Bool { self == .threeColumn }

    /// A readable detail column needs more than a regular-width trait. Duo
    /// inner portrait stays single-column; inner landscape can show both.
    public var minimumDetailWidth: CGFloat { self == .compact ? 0 : 360 }
}
