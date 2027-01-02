// Servers in ~/.ssh/config, like src/ssh.rs: reading them for the list, and
// adding one. bashtab never sees a password: ssh asks for it in the terminal.

import Foundation

public struct Server: Equatable {
    public let alias: String
    public internal(set) var host = "" // HostName; empty when the alias is the address
    public internal(set) var user = ""
    public internal(set) var port = ""
    public internal(set) var folder = "" // empty when it is in none

    /// "user@address:port", leaving out what the config doesn't say.
    public var address: String {
        (user.isEmpty ? "" : user + "@") + (host.isEmpty ? alias : host) + (port.isEmpty || port == "22" ? "" : ":" + port)
    }
}

/// What the "서버 추가" form asks for.
public struct NewHost {
    public var alias = "", host = "", user = "", port = "", key = "", folder = ""
    public init() {}
}

public struct Problem: Error, Equatable {
    public let text: String
}

public struct SSHConfig {
    let dir: URL
    public var file: URL { dir.appendingPathComponent("config") }

    public init(dir: URL) { self.dir = dir }

    /// Servers in the config and the files it includes, in file order within
    /// each folder; those in no folder are last.
    public func load() -> [Group<Server>] {
        var out: [Server] = []
        read(file, 0, &out)
        let all = grouped(out) { $0.folder }
        return all.filter { !$0.name.isEmpty } + all.filter { $0.name.isEmpty }
    }

    private func read(_ file: URL, _ depth: Int, _ out: inout [Server]) {
        guard let data = try? Data(contentsOf: file) else { return }
        var current: [Int] = [] // hosts the lines apply to
        var folder = ""
        for line in lines(String(decoding: data, as: UTF8.self)) {
            if let f = marked(line, "폴더:") {
                folder = f
                continue
            }
            guard let (key, args) = directive(line) else { continue }
            switch key {
            case "host":
                current = args.filter(isName).map { alias in
                    if let known = out.firstIndex(where: { $0.alias == alias }) { return known }
                    out.append(Server(alias: alias, folder: folder))
                    return out.count - 1
                }
            case "match":
                current = []
            case "include" where depth < 8:
                for f in args.flatMap(included) { read(f, depth + 1, &out) }
            case "hostname", "user", "port":
                guard let value = args.first else { continue }
                let field: WritableKeyPath<Server, String> = key == "hostname" ? \.host : key == "user" ? \.user : \.port
                for i in current where out[i][keyPath: field].isEmpty { // like ssh, the first one counts
                    out[i][keyPath: field] = value
                }
            default:
                break
            }
        }
    }

    /// Files an Include names: relative to ~/.ssh, wildcards in the last part.
    private func included(_ arg: String) -> [URL] {
        let url = arg.hasPrefix("~/") ? dir.deletingLastPathComponent().appendingPathComponent(String(arg.dropFirst(2)))
            : arg.hasPrefix("/") ? URL(fileURLWithPath: arg) : dir.appendingPathComponent(arg)
        let name = url.lastPathComponent
        guard name.contains(where: { "*?[".contains($0) }) else { return [url] }
        let parent = url.deletingLastPathComponent()
        let names = (try? FileManager.default.contentsOfDirectory(atPath: parent.path)) ?? []
        return names.filter { fnmatch(name, $0, FNM_PERIOD) == 0 }.sorted().map { parent.appendingPathComponent($0) }
    }

    /// Add a server at the end of the config. What is there stays as it is.
    public func add(_ new: NewHost) throws {
        try check(new)
        let fm = FileManager.default
        do {
            try fm.createDirectory(at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            if !fm.fileExists(atPath: file.path) {
                guard fm.createFile(atPath: file.path, contents: nil, attributes: [.posixPermissions: 0o600]) else {
                    throw CocoaError(.fileWriteNoPermission)
                }
            }
            let old = String(decoding: try Data(contentsOf: file), as: UTF8.self)
            let gap = old.isEmpty ? "" : old.last!.isNewline ? "\n" : "\n\n"
            let last = lines(old).reversed().lazy.compactMap { marked($0, "폴더:") }.first ?? ""
            let lead = last == new.folder ? "" : trimmed("# 폴더: \(new.folder)") + "\n"
            var text = gap + lead + block(new)
            if old.contains("\r\n") { text = text.replacingOccurrences(of: "\n", with: "\r\n") }
            let f = try FileHandle(forWritingTo: file)
            defer { try? f.close() }
            try f.seekToEnd()
            try f.write(contentsOf: Data(text.utf8))
        } catch {
            throw Problem(text: "설정 파일에 쓰지 못했어요: \(error.localizedDescription)")
        }
    }

    /// Throws the first problem, in words for the user. Only plain characters
    /// are let through, so no field can add a line or an option to the config.
    private func check(_ new: NewHost) throws {
        func plain(_ s: String, _ extra: String) -> Bool {
            !s.hasPrefix("-") && s.unicodeScalars.allSatisfy { $0.isASCII && (CharacterSet.alphanumerics.contains($0) || extra.unicodeScalars.contains($0)) }
        }
        func control(_ s: String) -> Bool { s.unicodeScalars.contains { CharacterSet.controlCharacters.contains($0) } }
        func need(_ ok: Bool, _ text: String) throws { if !ok { throw Problem(text: text) } }

        let named = !new.alias.isEmpty && !new.alias.hasPrefix("-") && new.alias.allSatisfy { $0.isLetter || $0.isNumber || "._-".contains($0) }
        try need(named, "이름은 글자, 숫자, . _ - 만 쓸 수 있어요 (빈칸 없이)")
        let known = load().flatMap(\.items).contains { $0.alias.lowercased() == new.alias.lowercased() }
        try need(!known, "'\(new.alias)'은(는) 이미 있는 이름이에요")
        try need(!new.host.isEmpty && plain(new.host, ".-_:"), "주소를 확인해 주세요 (예: 192.168.0.10, server.example.com)")
        try need(plain(new.user, "._-@+"), "사용자 이름에 쓸 수 없는 글자가 있어요")
        try need(new.port.isEmpty || plain(new.port, "") && (UInt16(new.port) ?? 0) > 0, "포트는 1~65535 사이 숫자예요 (비우면 22)")
        try need(!control(new.folder), "폴더 이름에 쓸 수 없는 글자가 있어요")
        if !new.key.isEmpty {
            try need(!new.key.contains { "\"$".contains($0) } && !control(new.key), "키 파일 경로에 쓸 수 없는 글자가 있어요")
            guard let data = FileManager.default.contents(atPath: (new.key as NSString).expandingTildeInPath) else {
                throw Problem(text: "키 파일을 열 수 없어요")
            }
            let text = String(decoding: data.prefix(64), as: UTF8.self)
            try need(!text.hasPrefix("PuTTY-User-Key-File"), "PuTTY 키(.ppk)는 쓸 수 없어요. PuTTYgen에서 OpenSSH 형식으로 내보내 주세요")
            try need(!text.hasPrefix("ssh-") && !text.hasPrefix("ecdsa-"), "공개 키(.pub)예요. 확장자가 없는 개인 키를 골라 주세요")
        }
    }

    private func block(_ new: NewHost) -> String {
        var s = "Host \(new.alias)\n    HostName \(new.host)\n"
        if !new.user.isEmpty { s += "    User \(new.user)\n" }
        if !new.port.isEmpty { s += "    Port \(new.port)\n" }
        if !new.key.isEmpty { s += "    IdentityFile \"\(new.key.replacingOccurrences(of: "%", with: "%%"))\"\n" } // ssh expands %
        return s
    }
}

/// A server's name, as opposed to a pattern ("*", "!old") or an ssh option.
private func isName(_ alias: String) -> Bool {
    !alias.isEmpty && !alias.hasPrefix("-") && !alias.hasPrefix("!") && !alias.contains { "*?".contains($0) }
        && !alias.unicodeScalars.contains { CharacterSet.controlCharacters.contains($0) }
}

/// Keyword (lower case) and arguments of a config line: `Key a "b c"` or
/// `Key=a`. nil for comments and blank lines.
private func directive(_ line: String) -> (String, [String])? {
    let line = trimmed(line)
    guard !line.isEmpty, !line.hasPrefix("#") else { return nil }
    let key = line.prefix { !$0.isWhitespace && $0 != "=" }
    var rest = line.dropFirst(key.count).drop(while: \.isWhitespace)
    if rest.first == "=" { rest = rest.dropFirst() }
    var args: [String] = []
    var arg = "", quoted = false, started = false
    for c in rest {
        if c == "\"" {
            quoted.toggle()
            started = true
        } else if c == "#", !quoted, !started {
            break // comment after the value
        } else if c.isWhitespace, !quoted {
            if started { args.append(arg) }
            (arg, started) = ("", false)
        } else {
            arg.append(c)
            started = true
        }
    }
    if started { args.append(arg) }
    return (key.lowercased(), args)
}
