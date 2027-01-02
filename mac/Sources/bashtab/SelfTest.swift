#if DEBUG
import AppKit
import BashtabCore
import SwiftTerm

/// A window that can be larger than the display.
final class AnySizeWindow: NSWindow {
    override func constrainFrameRect(_ frame: NSRect, to screen: NSScreen?) -> NSRect { frame }
}

/// Uses the real window the way a person would, with real clicks and keys,
/// and leaves pictures of it: BASHTAB_SELFTEST=folder bashtab.app/…/bashtab.
/// Ends with status 1 when something is not as expected. Debug builds only.
@MainActor
final class SelfTest {
    static let out = ProcessInfo.processInfo.environment["BASHTAB_SELFTEST"].map { URL(fileURLWithPath: $0) }
    static let folder: URL? = out.map {
        let d = $0.appendingPathComponent("data")
        let fm = FileManager.default
        try? fm.removeItem(at: d)
        for p in [".ssh", "web/.git", "api 서버", "notes"] { try! fm.createDirectory(at: d.appendingPathComponent(p), withIntermediateDirectories: true) }
        try! "ref: refs/heads/feature/login\n".write(to: d.appendingPathComponent("web/.git/HEAD"), atomically: true, encoding: .utf8)
        try! "# 폴더: 회사\nHost erp\n  HostName 10.0.0.5\n  User admin\n# 폴더:\nHost nowhere\n  HostName 127.0.0.1\n  Port 1\n"
            .write(to: d.appendingPathComponent(".ssh/config"), atomically: true, encoding: .utf8)
        try! d.appendingPathComponent("notes").path.write(to: d.appendingPathComponent("favorites.txt"), atomically: true, encoding: .utf8)
        return d
    }

    private let store: Store
    private let window: NSWindow
    private var failures = 0
    private var last: Data? // the last picture

    init(_ store: Store, _ window: NSWindow) { (self.store, self.window) = (store, window) }

    func run() {
        Task {
            do { try await steps() } catch { check(false, "\(error)") }
            print(failures == 0 ? "self test passed" : "self test: \(failures) failed")
            fflush(stdout)
            store.quit()
            exit(failures == 0 ? 0 : 1)
        }
    }

    private func steps() async throws {
        let data = Self.folder!
        await wait(1)
        picture("1-home-empty")

        store.open(.shell)
        await until("the terminal has the keyboard") { self.window.firstResponder === self.store.activePane?.view }
        await until("the shell starts") { self.screen.contains("$ ") || self.screen.contains("% ") }
        check(store.tabs.count == 1 && !store.tab.isHome, "the home tab becomes the terminal")

        keyboard("echo 안녕$((40+2)) $LANG\r")
        await until("typing reaches the shell") { self.screen.contains("안녕42") && self.screen.contains("UTF-8") }
        for name in ["api 서버", "web"] {
            store.type("cd \(quoted(data.appendingPathComponent(name).path)) && clear\r")
            await until("the tab is named after the folder") { self.store.activePane?.title.precomposedStringWithCanonicalMapping == name }
        }
        check(store.recent.count == 2 && store.recent[0].hasSuffix("/web"), "recent folders: \(store.recent)")

        store.type("sleep 30\r")
        await until("a running program is seen") { self.store.activePane?.running == "sleep" }
        store.type("\u{3}")
        await until("and seen to end") { self.store.activePane?.running == nil }

        store.toggled = ["all:프로그램과 포트"]
        store.type("git status\r")
        await wait(1)
        picture("2-terminal")

        // what an input method does while 한 is put together and then ended
        let view = store.activePane!.view
        for part in ["ㅎ", "하", "한"] { view.setMarkedText(part, selectedRange: NSRange(location: 1, length: 0), replacementRange: NSRange(location: NSNotFound, length: 0)) }
        check(!screen.contains("ㅎ"), "letters still being put together are not typed")
        view.insertText("한", replacementRange: NSRange(location: NSNotFound, length: 0))
        view.insertText("글", replacementRange: NSRange(location: NSNotFound, length: 0))
        await until("Korean is typed once") { self.screen.contains("한글") && !self.screen.contains("한한") }
        store.type("\u{5}\u{15}")
        // the input method stops, and then another tab is chosen, before the syllable is ended
        let none = NSRange(location: NSNotFound, length: 0)
        view.setMarkedText("해", selectedRange: NSRange(location: 1, length: 0), replacementRange: none)
        view.unmarkText()
        view.setMarkedText("보", selectedRange: NSRange(location: 1, length: 0), replacementRange: none)
        store.newHome()
        await wait(0.5)
        store.closeTab(store.tab)
        await until("a syllable is kept when another tab is chosen") { self.screen.contains("해보") && !self.screen.contains("해보보") }
        await until("the terminal has the keyboard again") { self.window.firstResponder === view }
        store.type("\u{5}\u{15}")
        check(store.terminalFont.fontName == Store.ownFont, "the terminal uses its own font, not \(store.terminalFont.fontName)")
        for font in ["", Store.systemFont] {
            store.fontName = font
            try await composing(font.isEmpty ? "own font" : "system font")
        }
        store.fontName = ""

        check(view.isUsingMetalRenderer, "the terminal is drawn by the graphics processor")
        var seen = false
        for _ in 0..<12 where !seen { // it blinks
            picture("cursor")
            seen = cursorSeen(at: view.caretFrame)
            await wait(0.15)
        }
        check(seen, "the cursor is seen")
        // the display must not slow down between two keys, and may after them
        keyboard("a")
        var drawn = view.diagnostics.renders
        await wait(0.8)
        let awake = view.diagnostics.renders - drawn
        await wait(0.7)
        drawn = view.diagnostics.renders
        await wait(0.8)
        let asleep = view.diagnostics.renders - drawn
        check(awake > 24 && asleep < 10, "it draws all the time only while typing: \(awake) frames, then \(asleep)")
        store.type("\u{5}\u{15}")
        await speed("the shell")
        print(await Trial.run(view, window)) // TEMP
        store.type("zsh -f\r")
        await wait(1)
        await speed("zsh")
        store.type("PS1='\\e[44m%n\\e[0m %~ %# '; clear; ls -la /usr/bin | head -200\r")
        await wait(1)
        await speed("zsh on a full screen")
        let frame = window.frame
        window.setFrame(window.screen!.visibleFrame, display: true)
        store.type("clear; ls -la /usr/bin | head -300\r")
        await wait(1)
        await speed("zsh in a window of \(Int(window.frame.width))x\(Int(window.frame.height))")
        // as large as on a big display, though most of it is off this one
        window.setFrame(NSRect(x: 0, y: 0, width: 3000, height: 1700), display: true)
        store.type("clear; ls -la /usr/bin | head -300\r")
        await wait(1)
        await speed("zsh in a window of \(Int(window.frame.width))x\(Int(window.frame.height))")
        window.setFrame(frame, display: true)
        window.toggleFullScreen(nil)
        await wait(3)
        store.type("clear; ls -la /usr/bin | head -300\r")
        await wait(1)
        check(window.styleMask.contains(.fullScreen), "the window has the display for itself")
        await speed("zsh in full screen mode, \(Int(window.frame.width))x\(Int(window.frame.height))")
        window.toggleFullScreen(nil)
        await wait(3)
        window.setFrame(frame, display: true)
        store.type("exit\r")
        await wait(0.5)
        store.type("clear\r")
        await wait(0.5)

        store.type(keys("lsof -i:‹포트›/x"))
        keyboard("80")
        await until("the cursor is in the blank") { self.screen.contains("lsof -i:80/x") }
        store.type("\u{5}\u{15}") // to the end, and erase the line

        store.split()
        store.split()
        await until("a split starts in the same folder") {
            self.store.tab.panes.count == 3 && self.store.tab.panes.allSatisfy { $0.folder?.hasSuffix("/web") == true && $0.view.process.running }
        }
        await wait(1)
        let first = store.tab.panes[0].view
        click(first.convert(NSPoint(x: first.bounds.midX, y: first.bounds.midY), to: nil))
        await until("a click chooses a pane") { self.store.tab.focus == 0 }
        picture("3-split")
        keyboard("exit\r")
        await until("exit closes one pane") { self.store.tab.panes.count == 2 }

        store.newHome()
        await wait(1)
        picture("4-home")
        // the first tab, in the part that macOS would take for the title bar
        click(NSPoint(x: 120, y: window.contentView!.bounds.height - 14))
        await until("a click chooses a tab") { self.store.active == 0 }
        press("t", 17, .command)
        await until("⌘T opens a terminal") { self.store.tabs.count == 3 && self.store.active == 2 }
        store.move(store.tab, to: 0)
        check(store.active == 0, "a moved tab stays shown")
        store.closeTab(store.tab)
        check(store.tabs.count == 2, "a tab at its prompt closes without asking")

        store.select(1)
        store.tab.page = .servers
        await wait(0.7)
        picture("5-servers")
        store.open(.ssh("nowhere"))
        await until("ssh offers to connect again") { self.screen.contains("다시 접속") }
        picture("6-ssh")
        let pane = store.activePane
        keyboard("q")
        await until("q closes the tab") { !self.store.tabs.contains { $0.panes.contains { $0 === pane } } }

        store.newHome(.options)
        await wait(0.7)
        picture("7-options")
        await wait(1.2)
        let saved = Session.load(data.appendingPathComponent("session.json"))
        check(saved?.tabs.map(\.panes.count) == [2, 0], "the session is saved: \(String(describing: saved))")
        let again = Store(scratch: data)
        check(again.tabs.count == 2 && again.tabs[0].panes.first?.folder?.hasSuffix("/web") == true, "the tabs come back")
    }

    /// A syllable looks the same while it is put together as it does after.
    private func composing(_ font: String) async throws {
        let view = store.activePane!.view, none = NSRange(location: NSNotFound, length: 0)
        store.type("clear\r")
        await wait(0.6)
        let start = view.caretFrame
        view.setMarkedText("한", selectedRange: NSRange(location: 1, length: 0), replacementRange: none)
        await wait(0.3)
        picture("composing \(font)")
        let before = ink(start)
        // the next key ends the syllable and starts another at once
        view.insertText("한", replacementRange: none)
        view.setMarkedText("ㅇ", selectedRange: NSRange(location: 1, length: 0), replacementRange: none)
        await until("\(font): the next letter goes after the syllable") {
            let at = view.window!.convertFromScreen(view.firstRect(forCharacterRange: NSRange(location: 0, length: 1), actualRange: nil))
            return abs(view.convert(at, from: nil).minX - start.minX - 2 * start.width) < 1
        }
        let (after, _) = await drawn(start, "next \(font)")
        check(before != nil && after != nil && zip(before!, after!).allSatisfy { abs($0 - $1) <= 1 },
              "\(font): a syllable stays in its place: \(before ?? []) then \(after ?? [])")
        view.insertText("", replacementRange: none)
        view.unmarkText()
        store.type("\u{5}\u{15}")

        // and it never goes missing in between
        var took: [Double] = []
        for _ in 0..<12 {
            await wait(0.15)
            view.setMarkedText("한", selectedRange: NSRange(location: 1, length: 0), replacementRange: none)
            await wait(0.1)
            view.insertText("한", replacementRange: none)
            view.setMarkedText("ㅇ", selectedRange: NSRange(location: 1, length: 0), replacementRange: none)
            await wait(0.05)
            took.append(await drawn(start, "next \(font)").seconds)
            view.insertText("", replacementRange: none)
            store.type("\u{5}\u{15}")
        }
        check(took.max()! < 0.5, "\(font): an ended syllable is drawn at once: \(took.map { Int($0 * 1000) }) ms")
    }

    /// The ink in the cells at `cell` as soon as there is some, and how long that took.
    private func drawn(_ cell: CGRect, _ name: String) async -> (ink: [Int]?, seconds: Double) {
        let start = CACurrentMediaTime()
        while true {
            let asked = CACurrentMediaTime() - start
            picture(name)
            if let found = ink(cell) { return (found, asked) }
            if asked > 3 { return (nil, asked) }
            await wait(0.02)
        }
    }

    /// Whether the last picture has the cursor's color in the cell at `cell`.
    private func cursorSeen(at cell: CGRect) -> Bool {
        guard let image = last.flatMap({ NSBitmapImageRep(data: $0) }), let view = store.activePane?.view else { return false }
        let scale = CGFloat(image.pixelsWide) / window.frame.width
        let r = view.convert(cell, to: nil)
        let color = image.colorAt(x: Int(r.midX * scale), y: Int((window.frame.height - r.midY) * scale))?.usingColorSpace(.deviceRGB)
        return color.map { $0.redComponent > 0.4 && $0.redComponent > 2 * $0.blueComponent } ?? false
    }

    /// How long a key takes to show, and how long the program is busy with it.
    private func speed(_ what: String) async {
        let view = store.activePane!.view
        var shown: [Double] = [], busy: [Double] = []
        for i in 0..<40 {
            let before = view.caretFrame, start = CACurrentMediaTime()
            keyboard(String(Character(UnicodeScalar(97 + UInt8(i % 26)))))
            var last = CACurrentMediaTime(), longest = last - start
            while view.caretFrame == before, last - start < 1 {
                try? await Task.sleep(nanoseconds: 300_000)
                let now = CACurrentMediaTime()
                (longest, last) = (max(longest, now - last), now)
            }
            shown.append((last - start) * 1000)
            busy.append(longest * 1000)
            await wait(0.06)
        }
        (shown, busy) = (shown.sorted(), busy.sorted())
        let text = String(format: "median %.1f ms, slowest %.1f ms; busy %.1f ms, at most %.1f ms", shown[20], shown[39], busy[20], busy[39])
        check(shown[20] < 50, "\(what): typing shows quickly: \(text)")
        store.type("\u{5}\u{15}")
        await wait(0.2)
    }

    /// Edges of what is drawn in the two cells at `cell`, in pixels of the last picture.
    private func ink(_ cell: CGRect) -> [Int]? {
        guard let image = last.flatMap({ NSBitmapImageRep(data: $0) }), let view = store.activePane?.view else { return nil }
        let scale = CGFloat(image.pixelsWide) / window.frame.width
        let r = view.convert(cell, to: nil)
        let xs = Int(r.minX * scale)..<Int((r.minX + 2 * r.width) * scale)
        let ys = Int((window.frame.height - r.maxY) * scale)..<Int((window.frame.height - r.minY) * scale)
        var found: [(Int, Int)] = []
        for x in xs { for y in ys where (image.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB)?.blueComponent ?? 0) > 0.5 { found.append((x - xs.lowerBound, y - ys.lowerBound)) } }
        guard !found.isEmpty else { return nil }
        let (x, y) = (found.map(\.0), found.map(\.1))
        return [x.min()!, x.max()!, y.min()!, y.max()!]
    }

    private var screen: String {
        guard let view = store.activePane?.view else { return "" }
        return String(decoding: view.getBufferAsData(), as: UTF8.self).replacingOccurrences(of: "\0", with: "")
    }

    private func check(_ ok: Bool, _ what: String) {
        print(ok ? "ok    " : "FAILED", what)
        if !ok { failures += 1 }
    }

    private func wait(_ seconds: Double) async { try? await Task.sleep(nanoseconds: UInt64(seconds * 1e9)) }

    private func until(_ what: String, _ done: () -> Bool) async {
        for _ in 0..<100 where !done() { await wait(0.1) }
        check(done(), what)
        if !done() { print(screen) }
    }

    private func keyboard(_ text: String) {
        for c in text { press(String(c), c == "\r" ? 36 : 0, []) }
    }

    private func press(_ c: String, _ code: UInt16, _ mods: NSEvent.ModifierFlags) {
        for type in [NSEvent.EventType.keyDown, .keyUp] {
            NSApp.sendEvent(NSEvent.keyEvent(with: type, location: .zero, modifierFlags: mods, timestamp: ProcessInfo.processInfo.systemUptime,
                                             windowNumber: window.windowNumber, context: nil, characters: c, charactersIgnoringModifiers: c,
                                             isARepeat: false, keyCode: code)!)
        }
    }

    private func click(_ at: NSPoint) {
        // a view that follows the mouse waits for the button to come up
        for type in [NSEvent.EventType.leftMouseUp, .leftMouseDown] {
            let e = NSEvent.mouseEvent(with: type, location: at, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                                       windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
            if type == .leftMouseUp { NSApp.postEvent(e, atStart: false) } else { NSApp.sendEvent(e) }
        }
    }

    private func picture(_ name: String) {
        let file = Self.out!.appendingPathComponent(name + ".png")
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        p.arguments = ["-x", "-o", "-l", "\(window.windowNumber)", file.path]
        try? p.run()
        p.waitUntilExit()
        last = try? Data(contentsOf: file)
        check(last != nil, "picture \(name)")
    }
}
#endif
