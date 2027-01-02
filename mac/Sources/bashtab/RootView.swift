import BashtabCore
import SwiftUI

struct RootView: View {
    @ObservedObject var store: Store

    var body: some View {
        VStack(spacing: 0) {
            TabBar(store: store)
            TabPage(store: store, tab: store.tab).id(store.tab.id)
        }
        .background(Theme.frame)
        .ignoresSafeArea()
        .preferredColorScheme(.dark)
        .tint(Theme.accent)
    }
}

private struct TabPage: View {
    @ObservedObject var store: Store
    @ObservedObject var tab: Tab

    var body: some View {
        if tab.isHome {
            HomePage(store: store, tab: tab)
        } else {
            HStack(spacing: 0) {
                Panes(store: store, tab: tab)
                if store.panelOpen {
                    Theme.line.frame(width: 1)
                    CommandPanel(store: store).frame(width: 260)
                }
            }
        }
    }
}

// MARK: tab bar

struct TabBar: View {
    static let height: CGFloat = 40
    @ObservedObject var store: Store
    @State private var fullScreen = false

    var body: some View {
        HStack(spacing: 4) {
            GeometryReader { geo in
                let plus: CGFloat = 36
                let width = min(190, max(96, (geo.size.width - plus) / CGFloat(store.tabs.count) - 4))
                let all = (width + 4) * CGFloat(store.tabs.count)
                HStack(spacing: 4) {
                    ScrollViewReader { scroll in
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 4) {
                                ForEach(Array(store.tabs.enumerated()), id: \.element.id) { i, tab in
                                    TabButton(store: store, tab: tab, index: i, width: width)
                                }
                            }
                            .frame(height: Self.height)
                        }
                        .frame(width: min(all, geo.size.width - plus))
                        .onChange(of: store.active) { _ in scroll.scrollTo(store.tab.id) }
                    }
                    IconButton(icon: "plus", help: "새 탭 (⌘N)") { store.newHome() }
                }
            }
            if !store.tab.isHome {
                IconButton(icon: "rectangle.split.2x1", help: "화면 나누기 (⌘D)") { store.split() }
                IconButton(icon: "terminal", help: "명령 패널 (⇧⌘P)", on: store.panelOpen) { store.panelOpen.toggle() }
            }
        }
        .padding(.leading, fullScreen ? 10 : 80) // the window's own buttons
        .padding(.trailing, 10)
        .frame(height: Self.height)
        .background(WindowDrag())
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didEnterFullScreenNotification)) { _ in fullScreen = true }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.willExitFullScreenNotification)) { _ in fullScreen = false }
    }
}

private struct TabButton: View {
    @ObservedObject var store: Store
    @ObservedObject var tab: Tab
    let index: Int
    let width: CGFloat
    @State private var hovered = false
    @State private var start: Int? // where the tab was when it was grabbed

    private var title: String {
        guard let pane = tab.pane else { return ["홈", "SSH 접속", "옵션"][tab.page == .home ? 0 : tab.page == .servers ? 1 : 2] }
        return pane.title
    }

    var body: some View {
        let active = store.tab === tab
        HStack(spacing: 7) {
            if let pane = tab.pane {
                Circle().fill(pane.profile == .shell ? Theme.accent : Theme.ssh).frame(width: 7, height: 7)
            } else {
                Image(systemName: "house").font(.system(size: 11))
            }
            Text(title).font(.system(size: 12.5)).lineLimit(1).truncationMode(.middle)
            Spacer(minLength: 0)
            if tab.pinned {
                Image(systemName: "pin.fill").font(.system(size: 9)).foregroundStyle(Theme.soft)
            } else if active || hovered {
                Tap { store.closeTab(tab) } label: { on in
                    Image(systemName: "xmark").font(.system(size: 9, weight: .semibold))
                        .frame(width: 18, height: 18)
                        .background(on ? Theme.line : .clear, in: RoundedRectangle(cornerRadius: 5))
                }
                .accessibilityLabel("탭 닫기")
            }
        }
        .foregroundStyle(active ? Theme.text : Theme.soft)
        .padding(.leading, 11)
        .padding(.trailing, 7)
        .frame(width: width, height: 30)
        .background(active ? Theme.selected : hovered ? Theme.tile : .clear, in: RoundedRectangle(cornerRadius: 8))
        .contentShape(Rectangle())
        .onHover { on in
            hovered = on
            // dragging a tab must move the tab and not the window
            store.window?.isMovable = !on
        }
        .onDisappear { store.window?.isMovable = true }
        .gesture(DragGesture(minimumDistance: 0, coordinateSpace: .global)
            .onChanged { drag in
                if start == nil {
                    start = index
                    store.select(index)
                }
                let by = Int((drag.translation.width / (width + 4)).rounded())
                if by != 0 || start != index { store.move(tab, to: min(max(start! + by, 0), store.tabs.count - 1)) }
            }
            .onEnded { _ in start = nil })
        .help(tab.pane?.folder.map(Store.short) ?? title)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isButton)
        .contextMenu {
            if tab.pane?.profile == .shell {
                let places = store.recent + store.favorites.filter { !store.recent.contains($0) }
                Menu("이 탭에서 폴더로 이동") {
                    ForEach(places, id: \.self) { path in
                        Button(Store.short(path)) {
                            store.select(index)
                            store.type("cd \(quoted(path))\r")
                        }
                    }
                }
                .disabled(places.isEmpty)
                Divider()
            }
            Button(tab.pinned ? "탭 고정 풀기" : "탭 고정") { store.togglePin(tab) }
            Button("탭 닫기") { store.closeTab(tab) }
        }
    }
}

/// The empty part of the tab bar moves the window, as a title bar does.
private struct WindowDrag: NSViewRepresentable {
    final class Handle: NSView {
        override func mouseDown(with event: NSEvent) {
            if event.clickCount == 2 { window?.performZoom(nil) } else { window?.performDrag(with: event) }
        }
    }

    func makeNSView(context: Context) -> Handle { Handle() }
    func updateNSView(_ view: Handle, context: Context) {}
}

// MARK: terminals

private struct Panes: View {
    let store: Store
    @ObservedObject var tab: Tab

    var body: some View {
        GeometryReader { geo in
            let layout = PaneLayout(count: tab.panes.count, in: geo.size, x: tab.x, y: tab.y)
            ZStack(alignment: .topLeading) {
                Theme.line
                ForEach(Array(tab.panes.enumerated()), id: \.element.id) { i, pane in
                    let f = layout.frames[i]
                    TerminalHost(pane: pane, store: store)
                        .overlay { if tab.panes.count > 1, i == tab.focus { Rectangle().strokeBorder(Theme.accent, lineWidth: 1).allowsHitTesting(false) } }
                        .frame(width: f.width, height: f.height)
                        .offset(x: f.minX, y: f.minY)
                }
                ForEach(layout.xs.indices, id: \.self) { i in
                    Divide(rect: layout.xs[i], cursor: .resizeLeftRight) { p in
                        tab.x = PaneLayout.moved(tab.x, i, to: p.x / geo.size.width)
                    }
                }
                ForEach(layout.ys.indices.filter { layout.ys[$0].height > 0 }, id: \.self) { i in
                    Divide(rect: layout.ys[i], cursor: .resizeUpDown) { p in
                        tab.y[i] = PaneLayout.moved([tab.y[i]], 0, to: p.y / geo.size.height)[0]
                    }
                }
            }
            .coordinateSpace(name: "panes")
        }
    }
}

/// A line between two panes that can be dragged.
private struct Divide: View {
    let rect: CGRect
    let cursor: NSCursor
    let moved: (CGPoint) -> Void

    var body: some View {
        Theme.line
            .contentShape(Rectangle())
            .frame(width: rect.width, height: rect.height)
            .onHover { $0 ? cursor.push() : NSCursor.pop() }
            .gesture(DragGesture(minimumDistance: 1, coordinateSpace: .named("panes")).onChanged { moved($0.location) })
            .offset(x: rect.minX, y: rect.minY)
    }
}
