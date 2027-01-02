// The same as src/server_groups.rs: a comment line `# 폴더: 이름` or
// `# 그룹: 이름` puts the lines below it in that group.

import Foundation

/// What follows `key` in a comment line that starts with it.
func marked(_ line: String, _ key: String) -> String? {
    let line = trimmed(line)
    guard line.hasPrefix("#") else { return nil }
    let rest = trimmed(String(line.dropFirst()))
    guard rest.hasPrefix(key) else { return nil }
    return trimmed(String(rest.dropFirst(key.count)))
}

func trimmed(_ s: String) -> String {
    s.trimmingCharacters(in: CharacterSet.whitespacesAndNewlines.union(CharacterSet(charactersIn: "\u{feff}")))
}

/// Lines ending in \n or \r\n (which Swift takes for one character).
func lines(_ text: String) -> [String] {
    text.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline).map(String.init)
}

/// A list cut where the group changes.
public struct Group<Item> {
    public let name: String
    public let items: [Item]
}

/// Put items of one group together, groups in the order they first appear.
func grouped<T>(_ list: [T], by name: (T) -> String) -> [Group<T>] {
    var order: [String] = []
    var items: [String: [T]] = [:]
    for x in list {
        let g = name(x)
        if items[g] == nil { order.append(g) }
        items[g, default: []].append(x)
    }
    return order.map { Group(name: $0, items: items[$0]!) }
}
