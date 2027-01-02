// Finds a command by what the user wants to do (recipes.txt), like src/find.rs.

import Foundation

public enum Shell: Equatable {
    case mac
    case ssh // taken for a Linux server
}

public struct Recipe: Identifiable, Equatable {
    public let id: Int
    public let name: String
    public let group: String
    var words = ""
    var anyHelp = ""
    var macHelp: String?
    public internal(set) var caution = "" // empty when there is nothing to lose
    var any: String?
    var linux: String?
    var mac: String?

    /// The command as written in recipes.txt, or nil if this shell has none.
    public func command(_ shell: Shell) -> String? {
        switch shell {
        case .mac: return mac ?? any
        case .ssh: return linux ?? any
        }
    }

    public func help(_ shell: Shell) -> String {
        shell == .mac ? macHelp ?? anyHelp : anyHelp
    }
}

/// What to type for `command`: its ‹blank› left empty, with the cursor moved
/// back into it by Left keys.
public func keys(_ command: String) -> String {
    guard let open = command.firstIndex(of: "‹"), let close = command[open...].firstIndex(of: "›") else { return command }
    let after = command[command.index(after: close)...]
    return command[..<open] + after + String(repeating: "\u{1b}[D", count: after.count)
}

public struct RecipeBook {
    public let all: [Recipe]

    public init(_ text: String) {
        var out: [Recipe] = []
        var group = ""
        for line in lines(text).map(trimmed) where !line.isEmpty {
            if line.hasPrefix("#") {
                group = marked(line, "그룹:") ?? group
                continue
            }
            if line.hasPrefix("["), line.hasSuffix("]") {
                out.append(Recipe(id: out.count, name: String(line.dropFirst().dropLast()), group: group))
                continue
            }
            guard !out.isEmpty, let colon = line.firstIndex(of: ":") else { continue }
            let value = trimmed(String(line[line.index(after: colon)...]))
            let i = out.count - 1
            switch line[..<colon] {
            case "찾는 말": out[i].words = value
            case "설명": out[i].anyHelp = value
            case "맥 설명": out[i].macHelp = value
            case "주의": out[i].caution = value
            case "명령": out[i].any = value
            case "리눅스": out[i].linux = value
            case "맥": out[i].mac = value
            default: break
            }
        }
        all = out
    }

    /// The recipes that work in `shell` by group, in the file's order.
    public func groups(_ shell: Shell) -> [Group<Recipe>] {
        grouped(all.filter { $0.command(shell) != nil }) { $0.group }
    }

    /// Words that say nothing about what to do.
    private static let filler: Set<String> = [
        "싶어", "싶어요", "싶은데", "싶다", "하고", "하는", "하기", "법", "방법", "어떻게", "좀", "해줘", "보여줘", "알려줘", "명령", "명령어",
        "내", "이", "그", "수", "있는", "있어", "뭐야", "the",
    ]

    /// Recipes for `query` that work in `shell`, best first.
    public func search(_ query: String, _ shell: Shell) -> [Recipe] {
        // letters still being typed (ㅍ, before 포) match nothing yet
        let clean = String(query.precomposedStringWithCanonicalMapping.map { c -> Character in
            ("ㄱ"..."ㅣ").contains(c) || "\"'?!,".contains(c) ? " " : c
        })
        var words = clean.split(whereSeparator: \.isWhitespace).map { $0.lowercased() }
        if words.contains(where: { !Self.filler.contains($0) }) {
            words.removeAll { Self.filler.contains($0) }
        }
        let list = all.compactMap { r in
            r.command(shell).map { (recipe: r, name: squeeze(r.name), words: squeeze(r.words), command: squeeze($0)) }
        }
        func fits(_ w: String) -> [Double] {
            list.map { $0.name.contains(w) ? 10 : $0.words.contains(w) ? 8 : $0.command.contains(w) ? 5 : 0 }
        }
        func known(_ w: String) -> Bool { fits(w).contains { $0 > 0 } }
        // two words written as one (숨김파일)
        words = words.flatMap { w -> [String] in
            guard w.count >= 4, !known(w) else { return [w] }
            for n in 2...(w.count - 2) {
                let (a, b) = (String(w.prefix(n)), String(w.dropFirst(n)))
                if known(a), known(b) { return [a, b] }
            }
            return [w]
        }
        var scores = [Double](repeating: 0, count: list.count)
        for w in words {
            // Korean endings change (파일을, 지우는): shorten the word until it
            // is found somewhere, but keep more than half of it
            let end = ["을", "를", "에서", "으로"].first { w.hasSuffix($0) && w.count > $0.count + 1 }
            let bare = String(w.dropLast(end?.count ?? 0))
            let korean = bare.contains { ("가"..."힣").contains($0) }
            let shortest = korean ? min(bare.count / 2 + 1, bare.count) : bare.count
            for n in (shortest...bare.count).reversed() {
                let fit = fits(String(bare.prefix(n)))
                let found = fit.filter { $0 > 0 }.count
                if found > 0 {
                    // a word that few recipes have says more
                    let weight = log(1 + Double(list.count) / Double(found)) * Double(n) / Double(bare.count)
                    for i in scores.indices { scores[i] += fit[i] * weight }
                    break
                }
            }
        }
        let best = scores.max() ?? 0
        return zip(scores, list)
            .filter { $0.0 > 0 && $0.0 >= best * 0.45 }
            .sorted { ($0.0, -$0.1.recipe.id) > ($1.0, -$1.1.recipe.id) }
            .map { $0.1.recipe }
    }
}

/// Lower case without blanks, so "큰파일" and "큰 파일" are the same.
private func squeeze(_ s: String) -> String {
    s.filter { !$0.isWhitespace }.lowercased()
}
