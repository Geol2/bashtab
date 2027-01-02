// Small things about folders and versions.

import Foundation

/// The branch checked out in `dir` or the repository around it.
public func branch(at dir: String) -> String? {
    func text(_ url: URL) -> String? {
        (try? Data(contentsOf: url)).flatMap { $0.count < 65536 ? trimmed(String(decoding: $0, as: UTF8.self)) : nil }
    }
    var at = URL(fileURLWithPath: dir)
    while true {
        let dot = at.appendingPathComponent(".git")
        var git = dot
        // a linked worktree or submodule has a file that says where the data is
        if let link = text(dot), link.hasPrefix("gitdir:") {
            let path = trimmed(String(link.dropFirst(7)))
            git = path.hasPrefix("/") ? URL(fileURLWithPath: path) : at.appendingPathComponent(path)
        }
        if let head = text(git.appendingPathComponent("HEAD")) {
            let name = head.hasPrefix("ref: refs/heads/") ? String(head.dropFirst(16)) : String(head.prefix(7))
            return name.isEmpty ? nil : name
        }
        if at.path == "/" { return nil }
        at.deleteLastPathComponent()
    }
}

/// A path as one word for the shell.
public func quoted(_ path: String) -> String {
    let plain = path.unicodeScalars.allSatisfy { CharacterSet.alphanumerics.contains($0) || "/._-+,@%".unicodeScalars.contains($0) }
    return plain && !path.isEmpty ? path : "'" + path.replacingOccurrences(of: "'", with: "'\\''") + "'"
}

/// Whether version `a` ("0.18.0") is later than `b`.
public func isNewer(_ a: String, than b: String) -> Bool {
    let (x, y) = (numbers(a), numbers(b))
    return x != nil && y != nil && y!.lexicographicallyPrecedes(x!)
}

private func numbers(_ v: String) -> [Int]? {
    let n = v.split(separator: ".").map { Int($0) }
    return n.count == 3 && !n.contains(nil) ? n.map { $0! } : nil
}
