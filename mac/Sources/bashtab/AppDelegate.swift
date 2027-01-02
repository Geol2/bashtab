import AppKit
import SwiftTerm
import SwiftUI

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate {
    private var store: Store!
    private var window: NSWindow!
    private var focusWatch: NSKeyValueObservation?
    private var keyWatch: Any?

    func applicationDidFinishLaunching(_ note: Notification) {
        #if DEBUG
        let scratch = SelfTest.folder
        #else
        let scratch: URL? = nil
        #endif
        store = Store(scratch: scratch)
        let size = NSRect(x: 0, y: 0, width: 1080, height: 700)
        let style: NSWindow.StyleMask = [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView]
        #if DEBUG
        window = scratch == nil ? NSWindow(contentRect: size, styleMask: style, backing: .buffered, defer: false)
            : AnySizeWindow(contentRect: size, styleMask: style, backing: .buffered, defer: false)
        #else
        window = NSWindow(contentRect: size, styleMask: style, backing: .buffered, defer: false)
        #endif
        window.title = "bashtab"
        window.titleVisibility = .hidden
        window.titlebarAppearsTransparent = true
        window.appearance = NSAppearance(named: .darkAqua)
        window.backgroundColor = NSColor(Theme.frame)
        window.minSize = NSSize(width: 640, height: 400)
        window.isReleasedWhenClosed = false
        window.tabbingMode = .disallowed
        window.delegate = self
        window.contentView = NSHostingView(rootView: RootView(store: store))
        window.setContentSize(NSSize(width: 1080, height: 700))
        window.center()
        if scratch == nil { window.setFrameAutosaveName("main") }
        store.window = window
        focusWatch = window.observe(\.firstResponder) { [weak self] window, _ in
            MainActor.assumeIsolated { self?.store.focused(window.firstResponder) }
        }
        keyWatch = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
            MainActor.assumeIsolated { (self?.window.firstResponder as? TerminalText)?.awake() }
            return event
        }
        NSApp.mainMenu = menu()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        placeButtons()
        store.focusTerminal()
        #if DEBUG
        if scratch != nil { SelfTest(store, window).run() } else { store.checkVersion() }
        #else
        store.checkVersion()
        #endif
    }

    func applicationDidBecomeActive(_ note: Notification) {
        guard let store, window?.isVisible == true else { return }
        if store.tab.isHome { store.refreshHome() }
        #if DEBUG
        if SelfTest.folder != nil { return }
        #endif
        store.checkVersion()
    }

    /// The Dock icon brings a minimized window back.
    func applicationShouldHandleReopen(_ app: NSApplication, hasVisibleWindows: Bool) -> Bool {
        window.makeKeyAndOrderFront(nil)
        return true
    }

    func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool { true }

    func applicationShouldTerminate(_ app: NSApplication) -> NSApplication.TerminateReply {
        guard store.confirm(store.tabs.flatMap(\.panes), "bashtab을 끝낼까요?") else { return .terminateCancel }
        store.quit()
        return .terminateNow
    }

    func windowShouldClose(_ window: NSWindow) -> Bool {
        NSApp.terminate(nil)
        return false
    }

    // MARK: the window's own buttons, in the middle of the taller tab bar

    func windowDidResize(_ note: Notification) { placeButtons() }
    func windowDidBecomeKey(_ note: Notification) { placeButtons() }
    func windowDidResignKey(_ note: Notification) { placeButtons() }
    func windowDidExitFullScreen(_ note: Notification) { placeButtons() }

    private func placeButtons() {
        guard !window.styleMask.contains(.fullScreen) else { return }
        for (i, kind) in [NSWindow.ButtonType.closeButton, .miniaturizeButton, .zoomButton].enumerated() {
            guard let b = window.standardWindowButton(kind), let bar = b.superview else { continue }
            let y = bar.frame.height - (TabBar.height + b.frame.height) / 2
            b.setFrameOrigin(NSPoint(x: 14 + CGFloat(i) * 20, y: max(0, y)))
        }
    }

    // MARK: menu

    private func menu() -> NSMenu {
        let main = NSMenu()
        func add(_ title: String, _ items: [NSMenuItem]) {
            let menu = NSMenu(title: title)
            items.forEach(menu.addItem)
            let item = NSMenuItem()
            item.submenu = menu
            main.addItem(item)
        }
        func item(_ title: String, _ action: Selector, _ key: String, _ mods: NSEvent.ModifierFlags = .command, tag: Int = 0) -> NSMenuItem {
            let i = NSMenuItem(title: title, action: action, keyEquivalent: key)
            (i.keyEquivalentModifierMask, i.tag) = (mods, tag)
            return i
        }
        let line = NSMenuItem.separator
        add("bashtab", [
            item("bashtab에 관하여", #selector(NSApplication.orderFrontStandardAboutPanel(_:)), ""), line(),
            item("옵션…", #selector(showOptions), ","), line(),
            item("bashtab 가리기", #selector(NSApplication.hide(_:)), "h"),
            item("기타 가리기", #selector(NSApplication.hideOtherApplications(_:)), "h", [.command, .option]), line(),
            item("bashtab 끝내기", #selector(NSApplication.terminate(_:)), "q"),
        ])
        add("셸", [
            item("새 터미널", #selector(newTerminal), "t"),
            item("새 탭", #selector(newHome), "n"),
            item("화면 나누기", #selector(splitPane), "d"),
            item("SSH 접속…", #selector(showServers), "k", [.command, .shift]), line(),
            item("닫기", #selector(closePane), "w"),
        ])
        let find = #selector(TerminalView.performFindPanelAction(_:))
        add("편집", [
            item("실행 취소", Selector(("undo:")), "z"), line(),
            item("잘라내기", #selector(NSText.cut(_:)), "x"),
            item("복사", #selector(NSText.copy(_:)), "c"),
            item("붙여넣기", #selector(NSText.paste(_:)), "v"),
            item("모두 선택", #selector(NSText.selectAll(_:)), "a"), line(),
            item("찾기…", find, "f", tag: Int(NSFindPanelAction.showFindPanel.rawValue)),
            item("다음 찾기", find, "g", tag: Int(NSFindPanelAction.next.rawValue)),
            item("이전 찾기", find, "g", [.command, .shift], tag: Int(NSFindPanelAction.previous.rawValue)),
        ])
        add("보기", [
            item("명령 패널", #selector(togglePanel), "p", [.command, .shift]), line(),
            item("글자 크게", #selector(zoomIn), "="),
            item("글자 작게", #selector(zoomOut), "-"),
            item("글자 원래 크기", #selector(zoomReset), "0"), line(),
            item("전체 화면", #selector(NSWindow.toggleFullScreen(_:)), "f", [.command, .control]),
        ])
        add("윈도우", [
            item("최소화", #selector(NSWindow.performMiniaturize(_:)), "m"), line(),
            item("이전 탭", #selector(previousTab), "[", [.command, .shift]),
            item("다음 탭", #selector(nextTab), "]", [.command, .shift]),
            item("이전 탭", #selector(previousTab), "\t", [.control, .shift]),
            item("다음 탭", #selector(nextTab), "\t", [.control]), line(),
        ] + (1...9).map { item($0 == 9 ? "마지막 탭" : "\($0)번째 탭", #selector(selectTab(_:)), "\($0)", tag: $0) })
        add("시험", [item("타이핑 시험 (1분)", #selector(trial), ""), line()] // TEMP
            + Trial.Way.allCases.map { item($0.name, #selector(way(_:)), "", tag: $0.rawValue) })
        return main
    }

    // TEMP: see Trial.swift
    @objc func way(_ item: NSMenuItem) {
        guard let view = store.activePane?.view, let way = Trial.Way(rawValue: item.tag) else { return }
        Trial.use(way, view)
        item.menu?.items.forEach { $0.state = $0 === item ? .on : .off }
    }

    @objc func trial() {
        guard let view = store.activePane?.view else { return }
        Task {
            let report = await Trial.run(view, window)
            guard !report.isEmpty else { return }
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(report, forType: .string)
            let alert = NSAlert()
            alert.messageText = "시험이 끝났어요. 결과를 복사해 두었으니 대화창에 붙여 넣어 주세요."
            alert.informativeText = report
            alert.runModal()
        }
    }

    @objc func newTerminal() { store.open(.shell, in: store.tab.isHome ? nil : store.activePane?.folder) }
    @objc func newHome() { store.newHome() }
    @objc func splitPane() { store.split() }
    @objc func closePane() { store.closePane() }
    @objc func togglePanel() { store.panelOpen.toggle() }
    @objc func showOptions() { show(.options) }
    @objc func showServers() { show(.servers) }
    @objc func zoomIn() { store.zoom(1) }
    @objc func zoomOut() { store.zoom(-1) }
    @objc func zoomReset() { store.zoom(0) }
    @objc func previousTab() { store.cycle(-1) }
    @objc func nextTab() { store.cycle(1) }
    @objc func selectTab(_ item: NSMenuItem) { store.select(item.tag == 9 ? store.tabs.count - 1 : item.tag - 1) }

    private func show(_ page: Page) {
        if store.tab.isHome { store.tab.page = page } else { store.newHome(page) }
    }
}
