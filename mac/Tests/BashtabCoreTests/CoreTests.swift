import XCTest
@testable import BashtabCore

final class CoreTests: XCTestCase {
    static let text = try! String(contentsOf: URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().appendingPathComponent("../../../recipes.txt"), encoding: .utf8)
    let book = RecipeBook(CoreTests.text)

    func testRecipesAreComplete() {
        XCTAssertEqual(book.all.count, lines(Self.text).filter { $0.hasPrefix("[") }.count)
        for shell in [Shell.mac, .ssh] {
            let here = book.all.filter { $0.command(shell) != nil }
            XCTAssertEqual(Set(here.map(\.name)).count, here.count, "one recipe of a name")
            XCTAssertEqual(book.groups(shell).map(\.items.count).reduce(0, +), here.count)
        }
        for r in book.all {
            guard let c = r.command(.mac) else { continue }
            XCTAssertFalse(r.help(.mac).isEmpty, r.name)
            for w in ["Windows", "winpty", "taskkill", "powershell", "explorer", "Ubuntu", "변경 내용 보기", "Tortoise"] {
                XCTAssertFalse((c + r.help(.mac) + r.caution).contains(w), "\(r.name): \(w)")
            }
            XCTAssertTrue(keys(c).allSatisfy(\.isASCII), c)
        }
    }

    func testFindsWhatPeopleAsk() {
        for (query, name) in [
            ("큰파일", "용량 큰 파일 찾기"), ("8080 포트 죽이기", "포트 쓰는 프로그램 끄기"), ("포트 누가 쓰는지", "포트 쓰는 프로그램 찾기"),
            ("폴더를 지우고 싶어", "폴더 지우기"), ("압축", "압축하기"), ("커밋 취소", "마지막 커밋 취소하기"), ("숨김파일", "파일 목록 보기"),
            ("내 아이피", "내 IP 주소 보기"), ("파인더로 열기", "Finder로 폴더 열기"), ("파이썬 라이브러리 설치", "파이썬 패키지 설치하기"),
            ("컴퓨터가 느려요", "메모리 많이 쓰는 프로그램 보기"), ("스프링 서버 켜기", "Gradle로 스프링 부트 실행하기"), ("db 백업", "MySQL 백업하기"),
        ] {
            XCTAssertEqual(book.search(query, .mac).first?.name, name, query)
        }
        for q in ["", "  ", "ㅍ", "zzqq", "쀍쀍쀍"] { XCTAssertTrue(book.search(q, .mac).isEmpty, q) }
        for q in ["포ㅌ", "포트 ㄲ", "용량 큰 팡", "?포트"] { XCTAssertFalse(book.search(q, .mac).isEmpty, q) }
    }

    func testCommandsFitTheShell() {
        func command(_ q: String, _ s: Shell) -> String { book.search(q, s).first?.command(s) ?? "" }
        XCTAssertTrue(command("포트 쓰는 프로그램 끄기", .mac).hasPrefix("kill"))
        XCTAssertTrue(command("포트 쓰는 프로그램 끄기", .ssh).hasPrefix("fuser"))
        XCTAssertEqual(keys("git switch ‹이름›"), "git switch ")
        XCTAssertEqual(keys("rm -i \"‹파일›\""), "rm -i \"\"\u{1b}[D")
    }

    func testReadsCommandsByGroup() {
        let text = "\u{feff}# 설명\r\n[상태] git status\n# 그룹: 서버\n[로그] tail -f a.log\n#그룹:빌드\nmvn package\n# 메모\n[빈 줄]\n"
            + "# 그룹: 서버\n[켜기] ./run.sh\n# 그룹:\nls\n"
        let got = parseCommands(text).map { g in g.name + ": " + g.items.map { "\($0.name)=\($0.command)" }.joined(separator: ", ") }
        XCTAssertEqual(got, [": 상태=git status, ls=ls", "서버: 로그=tail -f a.log, 켜기=./run.sh", "빌드: mvn package=mvn package"])
        XCTAssertEqual(parseCommands(defaultCommands).map(\.items.count), [4])
    }

    func scratch() throws -> URL {
        let d = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: d, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: d) }
        return d
    }

    func testReadsServers() throws {
        let d = try scratch()
        let text = "\u{feff}# mine\r\nUser everyone\r\nHost web  \"db 1\" *.corp !old -oProxyCommand=x\r\n  hostname = web.example.com # here\r\n\tPORT 2222\r\n"
            + "  User me\r\n  User later\r\nMatch host x\r\n  User nobody\r\nHost *\r\n  User any\r\nInclude *.conf config\r\n# 폴더: 회사\r\nHost erp\r\n"
        try text.write(to: d.appendingPathComponent("config"), atomically: true, encoding: .utf8)
        try "Host more\n".write(to: d.appendingPathComponent("a.conf"), atomically: true, encoding: .utf8)
        try "Host skipped\n".write(to: d.appendingPathComponent("a.txt"), atomically: true, encoding: .utf8)
        let groups = SSHConfig(dir: d).load()
        XCTAssertEqual(groups.map(\.name), ["회사", ""])
        XCTAssertEqual(groups[1].items.map(\.alias), ["web", "db 1", "more"])
        XCTAssertEqual(groups[1].items[0].address, "me@web.example.com:2222")
    }

    func testAddsAServerAndKeepsTheRest() throws {
        let d = try scratch().appendingPathComponent(".ssh"), config = SSHConfig(dir: d)
        var new = NewHost()
        (new.alias, new.host) = ("first", "web.example.com")
        try config.add(new)
        XCTAssertEqual(try String(contentsOf: config.file, encoding: .utf8), "Host first\n    HostName web.example.com\n")
        let mode = try FileManager.default.attributesOfItem(atPath: config.file.path)[.posixPermissions] as? Int
        XCTAssertEqual(mode, 0o600)
        try Data("Host old\r\n  Port 1".utf8).write(to: config.file)
        (new.alias, new.user, new.port, new.folder) = ("운영-1", "me", "2200", "집")
        try config.add(new)
        XCTAssertEqual(try Data(contentsOf: config.file), Data("Host old\r\n  Port 1\r\n\r\n# 폴더: 집\r\nHost 운영-1\r\n    HostName web.example.com\r\n    User me\r\n    Port 2200\r\n".utf8))
        new.alias = "OLD"
        XCTAssertThrowsError(try config.add(new))
    }

    func testRefusesValuesThatCouldAddOptions() throws {
        let config = SSHConfig(dir: try scratch())
        let changes: [(inout NewHost) -> Void] = [
            { $0.alias = "" }, { $0.alias = "a b" }, { $0.alias = "a\nProxyCommand x" }, { $0.alias = "-a" }, { $0.alias = "*" },
            { $0.host = "" }, { $0.host = "b c" }, { $0.host = "-oProxyCommand=x" }, { $0.user = "me\nProxyCommand x" }, { $0.user = "a b" },
            { $0.port = "0" }, { $0.port = "+22" }, { $0.port = "70000" }, { $0.key = "/no/such/key" }, { $0.key = "a\"\nProxyCommand x" },
            { $0.folder = "x\nHost y" }, { $0.folder = "x\r\nHost y" },
        ]
        for (i, change) in changes.enumerated() {
            var new = NewHost()
            (new.alias, new.host) = ("a", "b")
            change(&new)
            XCTAssertThrowsError(try config.add(new), "case \(i)")
        }
        XCTAssertFalse(FileManager.default.fileExists(atPath: config.file.path))
    }

    func testBranches() throws {
        let d = try scratch(), git = d.appendingPathComponent(".git"), sub = d.appendingPathComponent("a/b")
        XCTAssertNil(branch(at: d.path))
        try FileManager.default.createDirectory(at: git, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: sub, withIntermediateDirectories: true)
        try "ref: refs/heads/feature/login\n".write(to: git.appendingPathComponent("HEAD"), atomically: true, encoding: .utf8)
        XCTAssertEqual(branch(at: sub.path), "feature/login")
    }

    func testPaneLayout() {
        for n in 1...maxPanes {
            let l = PaneLayout(count: n, in: CGSize(width: 900, height: 600), x: [], y: [])
            XCTAssertEqual(l.frames.count, n)
            for (i, a) in l.frames.enumerated() {
                XCTAssertTrue(a.width > 200 && a.height > 200, "\(n): \(a)")
                for b in l.frames.dropFirst(i + 1) { XCTAssertFalse(a.intersects(b), "\(n)") }
            }
        }
        XCTAssertEqual(PaneLayout.moved([0.3, 0.6], 0, to: 0.9), [0.5, 0.6])
    }

    func testSessionComesBack() throws {
        let file = try scratch().appendingPathComponent("s.json")
        let s = Session(active: 1, tabs: [
            SavedTab(pinned: true, focus: 0, x: [], y: [], panes: []),
            SavedTab(pinned: false, focus: 1, x: [0.4], y: [0.5, 0.5],
                     panes: [SavedPane(profile: .shell, folder: "/tmp/한글"), SavedPane(profile: .ssh("web"), folder: nil)]),
        ])
        s.save(file)
        XCTAssertEqual(Session.load(file), s)
        try Data("{".utf8).write(to: file)
        XCTAssertNil(Session.load(file))
    }

    func testSmallThings() {
        XCTAssertEqual(quoted("/Users/me/한글"), "/Users/me/한글")
        XCTAssertEqual(quoted("/a b/it's"), "'/a b/it'\\''s'")
        XCTAssertTrue(isNewer("0.18.0", than: "0.9.9"))
        XCTAssertFalse(isNewer("0.17.0", than: "0.17.0"))
        XCTAssertFalse(isNewer("x", than: "0.17.0"))
    }
}
