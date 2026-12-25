import CoreGraphics
import Foundation

/// Places two panes on either side of a fold. Frames use the container's coordinates.
public struct FoldSplit: Equatable, Sendable {
    public enum Axis: Equatable, Sendable {
        case none
        case vertical
        case horizontal
    }

    public var axis: Axis
    public var primary: CGRect
    public var gap: CGRect
    public var secondary: CGRect

    public init(axis: Axis, primary: CGRect, gap: CGRect, secondary: CGRect) {
        self.axis = axis
        self.primary = primary
        self.gap = gap
        self.secondary = secondary
    }
}

public enum FoldSplitLayout {
    /// `division` is the fold frame in the same coordinate space as `size`.
    /// A taller-than-wide fold splits side by side; a wider fold stacks the panes.
    public static func split(size: CGSize, division: CGRect?) -> FoldSplit {
        let bounds = CGRect(origin: .zero, size: size)
        guard let division, division.width > 0 || division.height > 0 else {
            return FoldSplit(axis: .none, primary: bounds, gap: .zero, secondary: .zero)
        }
        let clipped = division.intersection(bounds)
        guard !clipped.isNull, clipped.width > 0 || clipped.height > 0 else {
            return FoldSplit(axis: .none, primary: bounds, gap: .zero, secondary: .zero)
        }
        if clipped.height >= clipped.width {
            let leading = max(0, clipped.minX)
            let trailing = max(0, size.width - clipped.maxX)
            return FoldSplit(
                axis: .vertical,
                primary: CGRect(x: 0, y: 0, width: leading, height: size.height),
                gap: CGRect(x: clipped.minX, y: 0, width: clipped.width, height: size.height),
                secondary: CGRect(x: clipped.maxX, y: 0, width: trailing, height: size.height)
            )
        }
        let top = max(0, clipped.minY)
        let bottom = max(0, size.height - clipped.maxY)
        return FoldSplit(
            axis: .horizontal,
            primary: CGRect(x: 0, y: 0, width: size.width, height: top),
            gap: CGRect(x: 0, y: clipped.minY, width: size.width, height: clipped.height),
            secondary: CGRect(x: 0, y: clipped.maxY, width: size.width, height: bottom)
        )
    }
}
