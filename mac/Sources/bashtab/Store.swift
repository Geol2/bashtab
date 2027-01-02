import AppKit
import BashtabCore
import SwiftUI

enum Page { case home, servers, options }

@MainActor
final class Tab: ObservableObject, Identifiable {
    @Published var pinned = false
    @Published var panes: [Pane] = []
    @Published var focus = 0
    @Published var x: [Double] = []
    @Published var y: [Double] = []
    @Published var page = Page.home

    var isHome: Bool { panes.isEmpty }
    var pane: Pane? { panes.indices.contains(focus) ? panes[focus] : panes.first }

    func setPanes(_ new: [Pane], focus: Int) {
        panes = new
        self.focus = min(max(focus, 0), max(new.count - 1, 0))
        x = PaneLayout.even(PaneLayout.columns(new.count).count)
        y = PaneLayout.columns(new.count).map { _ in 0.5 }
    }
}

@MainActor
final class Store: ObservableObject {
    @Published private(set) var tabs: [Tab] = []
    @Published var active = 0 { didSet { if active != oldValue { activeChanged() } } }
    @Published private(set) var favorites: [String] = []
    @Published private(set) var recent: [String] = []
    @Published private(set) var branches: [String: String] = [:]
    @Published private(set) var servers: [BashtabCore.Group<Server>] = []
    @Published private(set) var commands: [BashtabCore.Group<Command>] = []
    @Published private(set) var newVersion: String?
    @Published var adding = false // the form for a new server is open
    @Published var panelOpen: Bool { didSet { defaults.set(panelOpen, forKey: "commands_panel") } }
    @Published var toggled: Set<String> { didSet { defaults.set(Array(toggled), forKey: "command_groups") } }
    @Published var restores: Bool { didSet { defaults.set(restores, forKey: "restore_tabs") } }
    @Published var fontName: String { didSet { defaults.set(fontName, forKey: "font"); applyFont() } }
    @Published var fontSize: Double { didSet { defaults.set(fontSize, forKey: "font_size"); applyFont() } }

    let recipes: RecipeBook
    let config: SSHConfig
    weak var window: NSWindow?
    private let defaults: UserDefaults
    private let dir: URL
    private var commandsDate: Date?
    private var saved: Session?
    private var timer: Timer?
    private var checked = Date.distantPast

    static let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.0.0"
    private static let maxRecent = 4

    static func resource(_ name: String) -> URL {
        Bundle.main.resourceURL!.appendingPathComponent(name)
    }

    static func isFolder(_ path: String) -> Bool {
        var dir: ObjCBool = false
        return FileManager.default.fileExists(atPath: path, isDirectory: &dir) && dir.boolValue
    }

    static func folderName(_ path: String) -> String {
        path == NSHomeDirectory() ? "~" : (path as NSString).lastPathComponent
    }

    static func short(_ path: String) -> String { (path as NSString).abbreviatingWithTildeInPath }

    /// `scratch` keeps everything in another folder, for the self test.
    init(scratch: URL? = nil) {
        let fm = FileManager.default
        dir = scratch ?? fm.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("bashtab")
        try? fm.createDirectory(at: dir, withIntermediateDirectories: true)
        defaults = scratch == nil ? .standard : UserDefaults(suiteName: "bashtab-\(UUID().uuidString)")!
        defaults.register(defaults: ["commands_panel": true, "restore_tabs": true, "font": "", "font_size": 13.0])
        panelOpen = defaults.bool(forKey: "commands_panel")
        toggled = Set(defaults.stringArray(forKey: "command_groups") ?? [])
        restores = defaults.bool(forKey: "restore_tabs")
        fontName = defaults.string(forKey: "font") ?? ""
        fontSize = defaults.double(forKey: "font_size")
        recipes = RecipeBook((try? String(contentsOf: Self.resource("recipes.txt"), encoding: .utf8)) ?? "")
        config = SSHConfig(dir: (scratch ?? fm.homeDirectoryForCurrentUser).appendingPathComponent(".ssh"))

        favorites = readList("favorites.txt")
        recent = readList("recent.txt").filter(Self.isFolder)
        if restores, let s = Session.load(sessionFile) { open(s) }
        if tabs.isEmpty { tabs = [Tab()] }
        loadCommands()
        refreshHome()
        let timer = Timer(timeInterval: 1, repeats: true) { [weak self] _ in MainActor.assumeIsolated { self?.poll() } }
        timer.tolerance = 0.3
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
    }

    // MARK: tabs

    var tab: Tab { tabs[min(active, tabs.count - 1)] }
    var activePane: Pane? { tab.pane }

    private func activeChanged() {
        if tab.isHome { refreshHome() }
        focusTerminal()
    }

    /// Opens a terminal in the tab shown if it is a home tab, or in a new one.
    func open(_ profile: Profile, in folder: String? = nil) {
        if let folder, !Self.isFolder(folder) {
            alert("폴더가 없어요", Self.short(folder))
            return
        }
        let pane = Pane(profile, folder: folder, store: self)
        if tab.isHome {
            tab.setPanes([pane], focus: 0)
            objectWillChange.send()
        } else {
            let t = Tab()
            t.setPanes([pane], focus: 0)
            add(t)
        }
        if let folder { remember(folder) }
    }

    func newHome(_ page: Page = .home) {
        let t = Tab()
        t.page = page
        add(t)
    }

    private func add(_ t: Tab) {
        tabs.append(t)
        active = tabs.count - 1
    }

    /// Splits the tab shown; the new terminal is like the chosen one.
    func split() {
        guard let pane = tab.pane, tab.panes.count < maxPanes else { return }
        let new = Pane(pane.profile, folder: pane.folder, store: self)
        tab.setPanes(tab.panes + [new], focus: tab.panes.count)
        objectWillChange.send()
    }

    func closeTab(_ t: Tab) {
        guard confirm(t.panes, "이 탭을 닫을까요?") else { return }
        t.panes.forEach { $0.close() }
        drop(t)
    }

    func closePane() {
        guard let pane = tab.pane, tab.panes.count > 1 else { return tab.pinned ? () : closeTab(tab) }
        guard confirm([pane], "이 창을 닫을까요?") else { return }
        pane.close()
        remove(pane)
    }

    /// Takes away a pane whose shell has ended.
    func remove(_ pane: Pane) {
        guard let t = tabs.first(where: { $0.panes.contains { $0 === pane } }) else { return }
        if t.panes.count == 1 { return drop(t) }
        let i = t.panes.firstIndex { $0 === pane }!
        t.setPanes(t.panes.filter { $0 !== pane }, focus: t.focus > i ? t.focus - 1 : t.focus)
        objectWillChange.send()
        focusTerminal()
    }

    private func drop(_ t: Tab) {
        guard let i = tabs.firstIndex(where: { $0 === t }) else { return }
        var left = tabs
        left.remove(at: i)
        if left.isEmpty { left = [Tab()] }
        let next = min(active > i ? active - 1 : active, left.count - 1)
        if next > active { tabs = left }
        active = next
        tabs = left
        activeChanged()
    }

    func select(_ i: Int) {
        if tabs.indices.contains(i) { active = i }
    }

    func cycle(_ by: Int) { active = (active + by + tabs.count) % tabs.count }

    /// Moves a tab; pinned tabs stay before the others.
    func move(_ t: Tab, to i: Int) {
        guard let from = tabs.firstIndex(where: { $0 === t }) else { return }
        let pins = tabs.filter(\.pinned).count
        let to = t.pinned ? min(i, pins - 1) : max(i, pins)
        guard to != from, tabs.indices.contains(to) else { return }
        let shown = tab
        tabs.insert(tabs.remove(at: from), at: to)
        active = tabs.firstIndex { $0 === shown }!
    }

    func togglePin(_ t: Tab) {
        let shown = tab
        t.pinned.toggle()
        tabs = tabs.filter(\.pinned) + tabs.filter { !$0.pinned }
        active = tabs.firstIndex { $0 === shown }!
    }

    /// Asks once about everything that closing would stop.
    func confirm(_ panes: [Pane], _ question: String) -> Bool {
        let running = panes.compactMap(\.running)
        guard !running.isEmpty else { return true }
        let a = NSAlert()
        a.messageText = question
        a.informativeText = "아직 실행 중이에요. 닫으면 멈춰요.\n\n" + running.map { "• \($0)" }.joined(separator: "\n")
        a.addButton(withTitle: "닫기")
        a.addButton(withTitle: "취소")
        return a.runModal() == .alertFirstButtonReturn
    }

    private func alert(_ title: String, _ text: String) {
        let a = NSAlert()
        (a.messageText, a.informativeText) = (title, text)
        a.runModal()
    }

    /// Ends every shell when the program quits.
    func quit() {
        save()
        tabs.flatMap(\.panes).forEach { $0.close() }
    }

    // MARK: typing in the terminal shown

    func focusTerminal() {
        DispatchQueue.main.async { [self] in
            guard let view = activePane?.view, view.window === window else { return }
            window?.makeFirstResponder(view)
        }
    }

    /// Follows the keyboard focus to the pane that was clicked.
    func focused(_ responder: NSResponder?) {
        guard let view = responder as? NSView, let i = tab.panes.firstIndex(where: { view.isDescendant(of: $0.view) }), i != tab.focus else { return }
        tab.focus = i
    }

    func type(_ text: String) {
        activePane?.type(text)
        focusTerminal()
    }

    /// What the commands in the panel are for; nil in SFTP, which is no shell.
    var shell: BashtabCore.Shell? {
        switch activePane?.profile {
        case .shell: return .mac
        case .ssh: return .ssh
        default: return nil
        }
    }

    /// The font that comes with the program: Korean letters are exactly twice
    /// as wide as Latin ones, and it has the icons some prompts use.
    static let ownFont = "D2KodingLigatureNF"
    static let systemFont = "system"

    var terminalFont: NSFont {
        let named = fontName == Self.systemFont ? nil : NSFont(name: fontName.isEmpty ? Self.ownFont : fontName, size: fontSize)
        return named ?? .monospacedSystemFont(ofSize: fontSize, weight: .regular)
    }

    private func applyFont() {
        for p in tabs.flatMap(\.panes) { p.view.font = terminalFont }
    }

    func zoom(_ by: Double) {
        fontSize = by == 0 ? 13 : min(max(fontSize + by, 8), 32)
    }

    // MARK: folders, servers and commands

    private func file(_ name: String) -> URL { dir.appendingPathComponent(name) }
    private var sessionFile: URL { file("session.json") }

    private func readList(_ name: String) -> [String] {
        ((try? String(contentsOf: file(name), encoding: .utf8)) ?? "").split(whereSeparator: \.isNewline).map(String.init)
    }

    private func writeList(_ name: String, _ list: [String]) {
        try? list.joined(separator: "\n").write(to: file(name), atomically: true, encoding: .utf8)
    }

    func addFavorite(_ path: String) {
        guard Self.isFolder(path), !favorites.contains(path) else { return }
        favorites.append(path)
        writeList("favorites.txt", favorites)
    }

    func removeFavorite(_ path: String) {
        favorites.removeAll { $0 == path }
        writeList("favorites.txt", favorites)
    }

    func pickFavorite() {
        let p = NSOpenPanel()
        (p.canChooseDirectories, p.canChooseFiles, p.allowsMultipleSelection) = (true, false, true)
        p.prompt = "추가"
        p.message = "즐겨찾기에 추가할 폴더를 고르세요"
        if p.runModal() == .OK { p.urls.forEach { addFavorite($0.path) } }
    }

    private func remember(_ path: String) {
        guard path != NSHomeDirectory(), path != recent.first else { return }
        recent = Array(([path] + recent.filter { $0 != path }).prefix(Self.maxRecent))
        writeList("recent.txt", recent)
    }

    func forget(_ path: String) {
        recent.removeAll { $0 == path }
        writeList("recent.txt", recent)
    }

    func refreshHome() {
        servers = config.load()
        branches = Dictionary(uniqueKeysWithValues: recent.compactMap { p in branch(at: p).map { (p, $0) } })
    }

    func addServer(_ new: NewHost) throws {
        try config.add(new)
        refreshHome()
    }

    private var commandsFile: URL { file("commands.txt") }

    private func loadCommands() {
        if !FileManager.default.fileExists(atPath: commandsFile.path) {
            try? defaultCommands.write(to: commandsFile, atomically: true, encoding: .utf8)
        }
        let date = (try? FileManager.default.attributesOfItem(atPath: commandsFile.path))?[.modificationDate] as? Date
        guard date != commandsDate else { return }
        commandsDate = date
        commands = parseCommands(String(decoding: (try? Data(contentsOf: commandsFile)) ?? Data(), as: UTF8.self))
    }

    func editCommands() { edit(commandsFile) }

    func editServers() {
        if FileManager.default.fileExists(atPath: config.file.path) { edit(config.file) } else { adding = true }
    }

    /// Opens a text file in TextEdit: ssh's config has no extension to go by.
    private func edit(_ file: URL) {
        let editor = URL(fileURLWithPath: "/System/Applications/TextEdit.app")
        NSWorkspace.shared.open([file], withApplicationAt: editor, configuration: NSWorkspace.OpenConfiguration())
    }

    // MARK: once a second

    private func poll() {
        for p in tabs.flatMap(\.panes) {
            if let folder = p.poll() {
                remember(folder)
                objectWillChange.send() // the tab is named after it
            }
        }
        loadCommands()
        save()
    }

    private func save() {
        let now = Session(active: active, tabs: tabs.map { t in
            SavedTab(pinned: t.pinned, focus: t.focus, x: t.x, y: t.y, panes: t.panes.map { SavedPane(profile: $0.profile, folder: $0.folder) })
        })
        guard now != saved else { return }
        saved = now
        now.save(sessionFile)
    }

    private func open(_ s: Session) {
        tabs = s.tabs.map { old in
            let t = Tab()
            t.setPanes(old.panes.map { Pane($0.profile, folder: $0.folder.flatMap { Self.isFolder($0) ? $0 : nil }, store: self) }, focus: old.focus)
            t.pinned = old.pinned
            if old.x.count == t.x.count, old.y.count == t.y.count { (t.x, t.y) = (old.x, old.y) }
            return t
        }
        active = min(max(s.active, 0), tabs.count - 1)
    }

    // MARK: new versions

    /// Looks at most once an hour whether there is a later release.
    func checkVersion() {
        guard Date().timeIntervalSince(checked) > 3600 else { return }
        checked = Date()
        Task {
            struct Manifest: Decodable { let version: String }
            let url = URL(string: "https://raw.githubusercontent.com/Geol2/bashtab/main/bucket/bashtab.json")!
            let request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData)
            guard let (data, _) = try? await URLSession.shared.data(for: request),
                  let m = try? JSONDecoder().decode(Manifest.self, from: data), isNewer(m.version, than: Self.version) else { return }
            newVersion = m.version
        }
    }

    func openRelease(_ version: String) {
        NSWorkspace.shared.open(URL(string: "https://github.com/Geol2/bashtab/releases/tag/v\(version)")!)
    }
}
