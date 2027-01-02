// The user's own commands (commands.txt), in the format of src/commands.rs.

import Foundation

public struct Command: Equatable {
    public let name: String
    public let command: String
    public let group: String // empty when it is in none
}

public let defaultCommands = """
    # bashtab 자주 쓰는 명령: 한 줄에 하나씩 적어요.
    # [이름] 명령  형식으로 이름을 붙일 수 있어요. 저장하면 바로 반영돼요.
    # 그룹으로 묶으려면 그 위에  # 그룹: 이름  줄을 적으세요. 다음 그룹 줄까지 한 그룹이에요.
    [상태] git status
    [최근 커밋] git log --oneline --graph -15
    [브랜치] git branch -a
    [당겨오기] git pull

    """

/// The commands by group, those in no group first.
public func parseCommands(_ text: String) -> [Group<Command>] {
    var group = ""
    var out: [Command] = []
    for line in lines(text).map(trimmed) where !line.isEmpty {
        if line.hasPrefix("#") {
            group = marked(line, "그룹:") ?? group
            continue
        }
        var (name, command) = (line, line)
        if line.hasPrefix("["), let close = line.firstIndex(of: "]") {
            name = trimmed(String(line[line.index(after: line.startIndex)..<close]))
            command = trimmed(String(line[line.index(after: close)...]))
        }
        if !command.isEmpty { out.append(Command(name: name, command: command, group: group)) }
    }
    let all = grouped(out) { $0.group }
    return all.filter { $0.name.isEmpty } + all.filter { !$0.name.isEmpty }
}
