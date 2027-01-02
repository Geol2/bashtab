import AppKit
import BashtabCore
import SwiftTerm
import SwiftUI

/// One terminal: a shell, or a connection to a server.
@MainActor
final class Pane: NSObject, ObservableObject, Identifiable, LocalProcessTerminalViewDelegate {
    let profile: Profile
    let view: TerminalText
    @Published private(set) var folder: String?
    private unowned let store: Store
    private var started = false
    private var ended = false
    private var waiting = "" // typed before the shell started

    init(_ profile: Profile, folder: String?, store: Store) {
        self.profile = profile
        self.store = store
        self.folder = folder
        view = TerminalText(frame: NSRect(x: 0, y: 0, width: 800, height: 500))
        super.init()
        view.processDelegate = self
        view.nativeBackgroundColor = .black
        view.nativeForegroundColor = NSColor(white: 0.9, alpha: 1)
        view.caretColor = NSColor(Theme.accent)
        // Option types what the keyboard layout has on it: with a Korean
        // layout Option+₩ is the only way to get a backtick.
        view.optionAsMetaKey = false
        view.optionAsMetaKeyForFunctionalKeys = true
        view.font = store.terminalFont
    }

    var title: String {
        switch profile {
        case .shell: return folder.map(Store.folderName) ?? "~"
        case .ssh(let host): return host
        case .sftp(let host): return "SFTP \(host)"
        }
    }

    /// Starts the shell once the size of its terminal is known.
    func start() {
        guard !started else { return }
        started = true
        var dir = NSHomeDirectory()
        if let folder, Store.isFolder(folder) { dir = folder }
        switch profile {
        case .shell:
            let shell = Processes.shell
            // a name starting with "-" makes it a login shell, as in Terminal
            view.startProcess(executable: shell, environment: Processes.environment(),
                              execName: "-" + (shell as NSString).lastPathComponent, currentDirectory: dir)
        case .ssh(let host):
            connect(["BASHTAB_SSH_HOST": host], NSHomeDirectory())
        case .sftp(let host):
            let downloads = NSHomeDirectory() + "/Downloads"
            connect(["BASHTAB_SSH_HOST": host, "BASHTAB_SFTP": "1"], Store.isFolder(downloads) ? downloads : NSHomeDirectory())
        }
        if !waiting.isEmpty { view.send(txt: waiting) }
    }

    private func connect(_ env: [String: String], _ dir: String) {
        view.startProcess(executable: "/bin/zsh", args: ["-f", Store.resource("ssh-tab.zsh").path],
                          environment: Processes.environment(env), currentDirectory: dir)
    }

    func type(_ text: String) {
        view.finish()
        if started { view.send(txt: text) } else { waiting += text }
    }

    /// Picks up where `cd` went. Returns the folder when it changed.
    func poll() -> String? {
        guard started, !ended, profile == .shell, let now = Processes.folder(of: view.process.shellPid), now != folder else { return nil }
        let first = folder == nil
        folder = now
        return first && now == NSHomeDirectory() ? nil : now
    }

    /// The program that would be stopped by closing this.
    var running: String? {
        guard started, !ended else { return nil }
        let pid = view.process.shellPid
        switch profile {
        case .shell: return Processes.running(in: pid)
        case .ssh(let host), .sftp(let host): return Processes.hasChildren(pid) ? "\(host) 접속" : nil
        }
    }

    /// Ends the shell the way closing a terminal window does. An interactive
    /// shell ignores SIGTERM, but passes a hang-up on to what it started.
    func close() {
        guard started, !ended else { return }
        ended = true
        let pid = view.process.shellPid
        if pid > 0 { kill(pid, SIGHUP) }
    }

    // MARK: what the terminal tells us

    func sizeChanged(source: LocalProcessTerminalView, newCols: Int, newRows: Int) {}
    func setTerminalTitle(source: LocalProcessTerminalView, title: String) {}
    func hostCurrentDirectoryUpdate(source: TerminalView, directory: String?) {}

    func processTerminated(source: TerminalView, exitCode: Int32?) {
        guard !ended else { return }
        ended = true
        store.remove(self)
    }

    func processFailedToStart(source: TerminalView, error: LocalProcessError) {
        view.feed(text: "\r\n셸을 시작하지 못했어요: \(Processes.shell)\r\n")
    }
}

/// Shows a pane's terminal, which lives on while its tab is not shown.
struct TerminalHost: NSViewRepresentable {
    let pane: Pane
    let store: Store

    func makeNSView(context: Context) -> TerminalBox { TerminalBox(pane, store) }
    func updateNSView(_ box: TerminalBox, context: Context) {}
}

final class TerminalBox: NSView {
    private let pane: Pane
    private let store: Store
    private var shown = false

    init(_ pane: Pane, _ store: Store) {
        (self.pane, self.store) = (pane, store)
        super.init(frame: .zero)
        wantsLayer = true
        layer?.backgroundColor = .black
        registerForDraggedTypes([.fileURL])
    }

    required init?(coder: NSCoder) { nil }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        guard window != nil else { return }
        addSubview(pane.view)
        // Without this every key waits for the window server to let go of the
        // last picture. It stays as it was on a Mac that can't do it.
        try? pane.view.setUseMetal(true)
        pane.view.menu = terminalMenu()
        needsLayout = true
    }

    override func layout() {
        super.layout()
        // not while SwiftUI is still finding the size: a shell would wrap its
        // lines to a few columns
        guard pane.view.superview === self, bounds.width > 60, bounds.height > 40 else { return }
        pane.view.frame = bounds.insetBy(dx: 6, dy: 4)
        pane.start()
        // typing goes to the chosen terminal as soon as its tab is shown;
        // before this SwiftUI may still move the view, which loses the focus
        if !shown, store.activePane === pane { store.focusTerminal() }
        shown = true
    }

    private func terminalMenu() -> NSMenu {
        let menu = NSMenu()
        menu.addItem(withTitle: "복사", action: #selector(TerminalView.copy(_:)), keyEquivalent: "")
        menu.addItem(withTitle: "붙여넣기", action: #selector(TerminalView.paste(_:)), keyEquivalent: "")
        menu.addItem(.separator())
        menu.addItem(withTitle: "화면 나누기", action: #selector(AppDelegate.splitPane), keyEquivalent: "")
        menu.addItem(withTitle: "이 창 닫기", action: #selector(AppDelegate.closePane), keyEquivalent: "")
        return menu
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation { .copy }

    /// A dropped file is typed as its path.
    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        let files = sender.draggingPasteboard.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL] ?? []
        guard !files.isEmpty else { return false }
        pane.type(files.map { quoted($0.path) }.joined(separator: " ") + " ")
        return true
    }
}
