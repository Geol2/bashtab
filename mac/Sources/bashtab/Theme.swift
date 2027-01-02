import SwiftUI

// The colors of src/paint.rs.
enum Theme {
    static let frame = rgb(23, 23, 26) // tab bar and menu
    static let surface = rgb(29, 29, 33) // the page on it
    static let tile = rgb(37, 37, 43)
    static let tileHover = rgb(48, 48, 56)
    static let selected = rgb(44, 44, 51)
    static let bar = rgb(32, 32, 32)
    static let hover = rgb(46, 46, 50)
    static let line = rgb(62, 62, 66)
    static let card = rgb(28, 28, 32)
    static let cardHover = rgb(40, 40, 46)
    static let cardEdge = rgb(48, 48, 54)
    static let text = rgb(240, 240, 240)
    static let soft = rgb(166, 166, 174)
    static let accent = rgb(241, 78, 50)
    static let accentHover = rgb(255, 122, 92)
    static let onAccent = rgb(14, 14, 16)
    static let star = rgb(240, 180, 60)
    static let ssh = rgb(60, 180, 190)

    private static func rgb(_ r: Double, _ g: Double, _ b: Double) -> Color {
        Color(.sRGB, red: r / 255, green: g / 255, blue: b / 255)
    }
}

/// A button that is only what `label` draws; it is told whether the mouse is on it.
struct Tap<Label: View>: View {
    let action: () -> Void
    @ViewBuilder let label: (Bool) -> Label
    @State private var hovered = false

    var body: some View {
        Button(action: action) { label(hovered).contentShape(Rectangle()) }
            .buttonStyle(.plain)
            .focusable(false)
            .onHover { hovered = $0 }
    }
}

/// A tile with a word in it.
struct TextButton: View {
    let title: String
    var keys = ""
    var main = false
    let action: () -> Void

    var body: some View {
        Tap(action: action) { hovered in
            HStack(spacing: 10) {
                Text(title).font(.system(size: 13, weight: .semibold)).foregroundStyle(main ? Theme.onAccent : Theme.text)
                if !keys.isEmpty { Text(keys).font(.system(size: 12)).foregroundStyle(main ? Theme.onAccent : Theme.soft) }
            }
            .padding(.horizontal, 14)
            .frame(height: 34)
            .background(main ? (hovered ? Theme.accentHover : Theme.accent) : (hovered ? Theme.tileHover : Theme.tile),
                        in: RoundedRectangle(cornerRadius: 9))
        }
    }
}

struct IconButton: View {
    let icon: String
    let help: String
    var on = false
    let action: () -> Void

    var body: some View {
        Tap(action: action) { hovered in
            Image(systemName: icon).font(.system(size: 13)).foregroundStyle(Theme.text)
                .frame(width: 30, height: 28)
                .background(on || hovered ? Theme.selected : .clear, in: RoundedRectangle(cornerRadius: 7))
        }
        .help(help)
        .accessibilityLabel(help)
    }
}
