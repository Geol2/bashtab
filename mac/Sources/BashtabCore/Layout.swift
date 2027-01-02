// Where the panes of a split tab go: 2 side by side, 3 as one and two, 4 as
// 2x2, 5 and 6 in three columns.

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
        let edges = [0] + x.map { CGFloat($0) * size.width } + [size.width]
        var (frames, xs, ys): ([CGRect], [CGRect], [CGRect]) = ([], [], [])
        for (c, rows) in columns.enumerated() {
            let left = edges[c] + (c == 0 ? 0 : gap / 2)
            let width = max(0, edges[c + 1] - (c == columns.count - 1 ? 0 : gap / 2) - left)
            if c > 0 { xs.append(CGRect(x: edges[c] - gap / 2, y: 0, width: gap, height: size.height)) }
            if rows == 1 {
                frames.append(CGRect(x: left, y: 0, width: width, height: size.height))
            } else {
                let mid = CGFloat(y[c]) * size.height
                frames.append(CGRect(x: left, y: 0, width: width, height: max(0, mid - gap / 2)))
                frames.append(CGRect(x: left, y: mid + gap / 2, width: width, height: max(0, size.height - mid - gap / 2)))
            }
            ys.append(CGRect(x: left, y: CGFloat(y[c]) * size.height - gap / 2, width: width, height: rows == 1 ? 0 : gap))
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
