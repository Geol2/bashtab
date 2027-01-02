// Where the panes of a split tab go: 2 side by side, 3 as one and two, 4 as
// 2x2, 5 and 6 in three columns.

import CoreGraphics
import Foundation

public let maxPanes = 6

public struct PaneLayout {
    /// Panes in each column, left to right.
    public static func columns(_ n: Int) -> [Int] {
        switch n {
        case ...1: return [1]
        case 2: return [1, 1]
        case 3: return [1, 2]
        case 4: return [2, 2]
        case 5: return [1, 2, 2]
        default: return [2, 2, 2]
        }
    }

    public let frames: [CGRect]
    /// Lines between the columns, and between the two rows of a column.
    public let xs: [CGRect]
    public let ys: [CGRect]

    /// `x` are the places of the lines between the columns and `y` of the
    /// ones between rows, as parts of the whole; missing ones are even.
    public init(count: Int, in size: CGSize, x: [Double], y: [Double], gap: CGFloat = 5) {
        let columns = Self.columns(count)
        let x = x.count == columns.count - 1 ? x : Self.even(columns.count)
        let y = y.count == columns.count ? y : columns.map { _ in 0.5 }
        let half = gap / 2
        var edges: [CGFloat] = x.map { CGFloat($0) * size.width }
        edges = [0] + edges + [size.width]
        var frames: [CGRect] = [], xs: [CGRect] = [], ys: [CGRect] = []
        for (c, rows) in columns.enumerated() {
            let left: CGFloat = c == 0 ? 0 : edges[c] + half
            let right: CGFloat = c == columns.count - 1 ? size.width : edges[c + 1] - half
            let width: CGFloat = max(0, right - left)
            let mid: CGFloat = CGFloat(y[c]) * size.height
            if c > 0 { xs.append(CGRect(x: edges[c] - half, y: 0, width: gap, height: size.height)) }
            if rows == 1 {
                frames.append(CGRect(x: left, y: 0, width: width, height: size.height))
            } else {
                let below: CGFloat = mid + half
                frames.append(CGRect(x: left, y: 0, width: width, height: max(0, mid - half)))
                frames.append(CGRect(x: left, y: below, width: width, height: max(0, size.height - below)))
            }
            ys.append(CGRect(x: left, y: mid - half, width: width, height: rows == 1 ? 0 : gap))
        }
        (self.frames, self.xs, self.ys) = (frames, xs, ys)
    }

    public static func even(_ columns: Int) -> [Double] {
        (1..<max(columns, 1)).map { Double($0) / Double(columns) }
    }

    /// Line `i` moved to `to`, kept away from its neighbours.
    public static func moved(_ lines: [Double], _ i: Int, to: Double) -> [Double] {
        var out = lines
        let low = (i == 0 ? 0 : lines[i - 1]) + 0.1
        let high = (i == lines.count - 1 ? 1 : lines[i + 1]) - 0.1
        out[i] = min(max(to, low), max(low, high))
        return out
    }
}
