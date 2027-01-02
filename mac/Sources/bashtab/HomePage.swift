import BashtabCore
import SwiftUI
import UniformTypeIdentifiers

struct HomePage: View {
    @ObservedObject var store: Store
    @ObservedObject var tab: Tab

    var body: some View {
        HStack(spacing: 0) {
            menu.frame(width: 200)
            Color.clear.overlay(alignment: .topLeading) {
                ScrollView {
                    Group {
                        switch tab.page {
                        case .home: Folders(store: store)
                        case .servers: Servers(store: store)
                        case .options: Options(store: store)
                        }
                    }
                    .frame(maxWidth: 860, alignment: .leading)
                    .padding(.horizontal, 36)
                    .padding(.vertical, 28)
                    .frame(maxWidth: .infinity)
                }
            }
            .background(Theme.surface, in: UnevenCorner(radius: 14))
        }
    }

    private var menu: some View {
        VStack(alignment: .leading, spacing: 2) {
            entry("홈", "house", .home)
            entry("SSH 접속", "network", .servers, count: store.servers.map(\.items.count).reduce(0, +))
            Spacer()
            if let v = store.newVersion {
                TextButton(title: "새 버전 v\(v) 받기", main: true) { store.openRelease(v) }.padding(.bottom, 6)
            }
            entry("옵션", "slider.horizontal.3", .options)
            Tap { store.openRelease(Store.version) } label: { on in
                Text("v\(Store.version)").font(.system(size: 11)).foregroundStyle(on ? Theme.text : Theme.soft)
                    .padding(.leading, 12).frame(height: 24)
            }
            .help("이 버전의 변경 내용 보기")
        }
        .padding(10)
    }

    private func entry(_ title: String, _ icon: String, _ page: Page, count: Int = 0) -> some View {
        Tap { tab.page = page; store.refreshHome() } label: { hovered in
            HStack(spacing: 10) {
                Image(systemName: icon).font(.system(size: 13)).frame(width: 18)
                    .foregroundStyle(tab.page == page ? Theme.accent : Theme.soft)
                Text(title).font(.system(size: 13, weight: tab.page == page ? .semibold : .regular))
                Spacer()
                if count > 0 { Text("\(count)").font(.system(size: 12)).foregroundStyle(Theme.soft) }
            }
            .foregroundStyle(tab.page == page ? Theme.text : Theme.soft)
            .padding(.horizontal, 11)
            .frame(height: 36)
            .background(tab.page == page ? Theme.selected : hovered ? Theme.tile : .clear, in: RoundedRectangle(cornerRadius: 9))
        }
    }
}

/// The page is rounded only where the menu and the tab bar meet.
private struct UnevenCorner: Shape {
    let radius: CGFloat
    func path(in r: CGRect) -> Path {
        var p = Path()
        p.move(to: CGPoint(x: r.minX, y: r.maxY))
        p.addLine(to: CGPoint(x: r.minX, y: r.minY + radius))
        p.addQuadCurve(to: CGPoint(x: r.minX + radius, y: r.minY), control: CGPoint(x: r.minX, y: r.minY))
        p.addLine(to: CGPoint(x: r.maxX, y: r.minY))
        p.addLine(to: CGPoint(x: r.maxX, y: r.maxY))
        return p
    }
}

private struct Title: View {
    let text: String
    init(_ text: String) { self.text = text }
    var body: some View { Text(text).font(.system(size: 26, weight: .semibold)).foregroundStyle(Theme.text) }
}

/// A box that says what will be here.
private struct Hint: View {
    let text: String
    init(_ text: String) { self.text = text }
    var body: some View {
        Text(text).font(.system(size: 13)).foregroundStyle(Theme.soft).multilineTextAlignment(.center)
            .frame(maxWidth: .infinity, minHeight: 72)
            .background(Theme.tile, in: RoundedRectangle(cornerRadius: 14))
    }
}

// MARK: folders

private struct Folders: View {
    @ObservedObject var store: Store

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            HStack {
                Title(store.recent.isEmpty ? "시작하기" : "이어서 작업하기")
                Spacer()
                TextButton(title: "새 터미널", keys: "⌘T") { store.open(.shell) }
            }
            if store.recent.isEmpty {
                Hint("터미널에서 cd로 옮겨 간 폴더가 여기에 모여요")
            } else {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 240), spacing: 12)], spacing: 12) {
                    ForEach(Array(store.recent.enumerated()), id: \.element) { i, path in tile(path, first: i == 0) }
                }
            }
            favorites
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
        .onDrop(of: [.fileURL], isTargeted: nil) { items in
            for item in items {
                _ = item.loadObject(ofClass: URL.self) { url, _ in
                    if let url { Task { @MainActor in store.addFavorite(url.path) } }
                }
            }
            return true
        }
    }

    private func tile(_ path: String, first: Bool) -> some View {
        Tap { store.open(.shell, in: path) } label: { hovered in
            VStack(alignment: .leading) {
                HStack {
                    Text(Store.folderName(path)).font(.system(size: 18, weight: .semibold)).layoutPriority(1)
                    Spacer()
                    if let branch = store.branches[path] {
                        Image(systemName: "arrow.triangle.branch").font(.system(size: 11))
                        Text(branch).font(.system(size: 12, design: .monospaced))
                    }
                }
                Spacer()
                Text(Store.short(path)).font(.system(size: 12)).foregroundStyle(first ? Theme.onAccent : Theme.soft).truncationMode(.middle)
            }
            .lineLimit(1)
            .foregroundStyle(first ? Theme.onAccent : Theme.text)
            .padding(18)
            .frame(maxWidth: .infinity, alignment: .leading)
            .frame(height: 112)
            .background(first ? (hovered ? Theme.accentHover : Theme.accent) : (hovered ? Theme.tileHover : Theme.tile),
                        in: RoundedRectangle(cornerRadius: 14))
        }
        .contextMenu {
            Button("즐겨찾기에 추가") { store.addFavorite(path) }.disabled(store.favorites.contains(path))
            finder(path)
            Button("최근 폴더에서 빼기") { store.forget(path) }
        }
    }

    private func finder(_ path: String) -> some View {
        Button("Finder에서 열기") { NSWorkspace.shared.open(URL(fileURLWithPath: path)) }
    }

    private var favorites: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("즐겨찾는 폴더").font(.system(size: 14, weight: .semibold))
                Spacer()
                TextButton(title: "+ 폴더 추가") { store.pickFavorite() }
            }
            .padding(.bottom, 8)
            if store.favorites.isEmpty {
                Hint("폴더를 여기로 끌어다 놓거나 '+ 폴더 추가'를 누르세요")
            }
            ForEach(store.favorites, id: \.self) { path in
                Row(icon: "star", color: Theme.star, name: Store.folderName(path), detail: Store.short(path)) { store.open(.shell, in: path) }
                    .contextMenu {
                        finder(path)
                        Button("즐겨찾기에서 빼기") { store.removeFavorite(path) }
                    }
            }
        }
        .foregroundStyle(Theme.text)
    }
}

private struct Row: View {
    let icon: String
    let color: Color
    let name: String
    let detail: String
    let action: () -> Void

    var body: some View {
        Tap(action: action) { hovered in
            HStack(spacing: 12) {
                Image(systemName: icon).foregroundStyle(color).frame(width: 20)
                Text(name).font(.system(size: 13, weight: .semibold)).frame(width: 190, alignment: .leading)
                Text(detail).font(.system(size: 13)).foregroundStyle(Theme.soft).truncationMode(.middle)
                Spacer(minLength: 0)
            }
            .lineLimit(1)
            .foregroundStyle(Theme.text)
            .padding(.horizontal, 10)
            .frame(height: 42)
            .background(hovered ? Theme.tile : .clear, in: RoundedRectangle(cornerRadius: 9))
        }
    }
}

// MARK: servers

private struct Servers: View {
    @ObservedObject var store: Store

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 8) {
                Title("SSH 접속")
                Spacer()
                TextButton(title: "설정 파일 열기") { store.editServers() }
                TextButton(title: "+ 서버 추가", main: true) { store.adding = true }
            }
            if store.servers.isEmpty {
                Hint("'+ 서버 추가'로 자주 접속하는 서버를 등록하세요.\n~/.ssh/config에 있는 서버는 저절로 나와요.")
            }
            ForEach(store.servers, id: \.name) { group in
                VStack(alignment: .leading, spacing: 0) {
                    if store.servers.count > 1 || !group.name.isEmpty {
                        Text(group.name.isEmpty ? "폴더 없음" : group.name).font(.system(size: 12, weight: .semibold))
                            .foregroundStyle(Theme.soft).padding(.leading, 10).padding(.bottom, 4)
                    }
                    ForEach(group.items, id: \.alias) { host in
                        Row(icon: "network", color: Theme.ssh, name: host.alias, detail: host.address) { store.open(.ssh(host.alias)) }
                            .contextMenu {
                                Button("SSH 접속") { store.open(.ssh(host.alias)) }
                                Button("SFTP 파일 전송") { store.open(.sftp(host.alias)) }
                            }
                    }
                }
            }
            if !store.servers.isEmpty {
                Text("클릭하면 접속하고, 우클릭하면 SFTP로 파일을 주고받을 수 있어요").font(.system(size: 12)).foregroundStyle(Theme.soft)
            }
        }
        .sheet(isPresented: $store.adding) { ServerForm(store: store) }
    }
}

private struct ServerForm: View {
    let store: Store
    @State private var new = NewHost()
    @State private var problem = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("서버 추가").font(.system(size: 18, weight: .semibold))
            Form {
                TextField("이름", text: $new.alias, prompt: Text("예: 회사서버"))
                TextField("주소", text: $new.host, prompt: Text("예: server.example.com"))
                TextField("사용자", text: $new.user, prompt: Text("비우면 내 맥의 사용자 이름"))
                TextField("포트", text: $new.port, prompt: Text("22"))
                HStack {
                    TextField("키 파일", text: $new.key, prompt: Text("없으면 비워 두세요"))
                    Button("고르기…", action: pickKey)
                }
                TextField("폴더", text: $new.folder, prompt: Text("목록에서 묶을 이름 (없어도 돼요)"))
            }
            Text(problem).font(.system(size: 12)).foregroundStyle(Theme.accentHover).fixedSize(horizontal: false, vertical: true)
            HStack {
                Text("비밀번호는 저장하지 않아요. 접속할 때 물어봐요.").font(.system(size: 11)).foregroundStyle(Theme.soft)
                Spacer()
                Button("취소") { store.adding = false }.keyboardShortcut(.cancelAction)
                Button("추가", action: add).keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 460)
    }

    private func add() {
        var clean = new
        for field in [\NewHost.alias, \.host, \.user, \.port, \.key, \.folder] {
            clean[keyPath: field] = clean[keyPath: field].trimmingCharacters(in: .whitespaces)
        }
        do {
            try store.addServer(clean)
            store.adding = false
        } catch {
            problem = (error as? Problem)?.text ?? error.localizedDescription
        }
    }

    private func pickKey() {
        let p = NSOpenPanel()
        p.showsHiddenFiles = true
        p.directoryURL = store.config.file.deletingLastPathComponent()
        if p.runModal() == .OK, let url = p.url { new.key = url.path }
    }
}

// MARK: options

private struct Options: View {
    @ObservedObject var store: Store

    private static let fonts = NSFontManager.shared.availableFontFamilies.filter { family in
        guard !family.hasPrefix("D2Koding"), let font = NSFont(name: family, size: 100) else { return false }
        // some fonts with the same width for every letter don't say so
        func width(_ letter: String) -> CGFloat { (letter as NSString).size(withAttributes: [.font: font]).width }
        return font.isFixedPitch || abs(width("i") - width("W")) < 0.1
    }

    private static let keys = [
        ("새 터미널", "⌘T"), ("새 탭 (홈 화면)", "⌘N"), ("화면 나누기", "⌘D"), ("이 창 닫기 (하나뿐이면 탭)", "⌘W"),
        ("이전 / 다음 탭", "⇧⌘[  ⇧⌘]"), ("1~8번째 탭 / 마지막 탭", "⌘1~8  ⌘9"), ("명령 패널", "⇧⌘P"),
        ("화면에서 찾기", "⌘F"), ("글자 크게 / 작게 / 원래대로", "⌘+  ⌘-  ⌘0"),
    ]

    var body: some View {
        VStack(alignment: .leading, spacing: 22) {
            Title("옵션")
            box("터미널 글꼴") {
                Picker("글꼴", selection: $store.fontName) {
                    Text("기본 (D2Coding)").tag("")
                    Text("SF Mono").tag(Store.systemFont)
                    ForEach(Self.fonts, id: \.self) { Text($0).tag($0) }
                }
                .fixedSize()
                Stepper("크기 \(Int(store.fontSize))", value: $store.fontSize, in: 8...32)
            }
            box("켤 때") {
                Toggle("열려 있던 탭과 폴더를 다시 열기", isOn: $store.restores)
            }
            box("단축키") {
                Grid(alignment: .leading, horizontalSpacing: 32, verticalSpacing: 8) {
                    ForEach(Self.keys, id: \.0) { what, key in
                        GridRow {
                            Text(what)
                            Text(key).foregroundStyle(Theme.soft)
                        }
                    }
                }
            }
        }
        .font(.system(size: 13))
        .foregroundStyle(Theme.text)
    }

    private func box<V: View>(_ title: String, @ViewBuilder _ content: () -> V) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(title).font(.system(size: 14, weight: .semibold))
            content()
        }
        .padding(18)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Theme.tile, in: RoundedRectangle(cornerRadius: 14))
    }
}
