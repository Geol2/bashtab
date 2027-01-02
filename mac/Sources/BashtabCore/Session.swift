// session.json: the open tabs and their folders, opened again at the next start.

import Foundation

public enum Profile: Codable, Equatable {
    case shell
    case ssh(String)
    case sftp(String)
}

public struct SavedPane: Codable, Equatable {
    public var profile: Profile
    public var folder: String?
    public init(profile: Profile, folder: String?) {
        (self.profile, self.folder) = (profile, folder)
    }
}

/// A home tab has no panes.
public struct SavedTab: Codable, Equatable {
    public var pinned: Bool
    public var focus: Int
    public var x: [Double]
    public var y: [Double]
    public var panes: [SavedPane]
    public init(pinned: Bool, focus: Int, x: [Double], y: [Double], panes: [SavedPane]) {
        (self.pinned, self.focus, self.x, self.y, self.panes) = (pinned, focus, x, y, panes)
    }
}

public struct Session: Codable, Equatable {
    public var active: Int
    public var tabs: [SavedTab]
    public init(active: Int, tabs: [SavedTab]) {
        (self.active, self.tabs) = (active, tabs)
    }

    public static func load(_ file: URL) -> Session? {
        guard let data = try? Data(contentsOf: file), var s = try? JSONDecoder().decode(Session.self, from: data) else { return nil }
        for i in s.tabs.indices { s.tabs[i].panes = Array(s.tabs[i].panes.prefix(maxPanes)) }
        return s.tabs.isEmpty ? nil : s
    }

    public func save(_ file: URL) {
        try? JSONEncoder().encode(self).write(to: file, options: .atomic)
    }
}
