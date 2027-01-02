import Darwin
import Foundation

// What the shells are doing, asked from macOS, so nothing has to be added to
// the user's own shell settings.
@MainActor
enum Processes {
    /// The folder a process is in.
    static func folder(of pid: pid_t) -> String? {
        var info = proc_vnodepathinfo()
        let size = Int32(MemoryLayout<proc_vnodepathinfo>.size)
        guard pid > 0, proc_pidinfo(pid, PROC_PIDVNODEPATHINFO, 0, &info, size) == size else { return nil }
        let path = withUnsafeBytes(of: info.pvi_cdir.vip_path) { String(decoding: $0.prefix { $0 != 0 }, as: UTF8.self) }
        return path.isEmpty ? nil : path
    }

    /// The program in front in the terminal of shell `pid`; nil at the prompt.
    static func running(in pid: pid_t) -> String? {
        var info = proc_bsdinfo()
        let size = Int32(MemoryLayout<proc_bsdinfo>.size)
        guard pid > 0, proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, &info, size) == size else { return nil }
        guard info.e_tpgid > 0, info.e_tpgid != info.pbi_pgid else { return nil }
        return name(of: pid_t(bitPattern: info.e_tpgid)) ?? "프로그램"
    }

    static func hasChildren(_ pid: pid_t) -> Bool {
        var pids = [pid_t](repeating: 0, count: 16)
        return pid > 0 && proc_listchildpids(pid, &pids, Int32(pids.count * MemoryLayout<pid_t>.size)) > 0
    }

    private static func name(of pid: pid_t) -> String? {
        var buffer = [CChar](repeating: 0, count: 256)
        return proc_name(pid, &buffer, 256) > 0 ? String(cString: buffer) : nil
    }

    /// The user's login shell.
    static let shell: String = {
        if let path = getpwuid(getuid())?.pointee.pw_shell.map({ String(cString: $0) }), access(path, X_OK) == 0 { return path }
        return "/bin/zsh"
    }()

    /// The environment for a shell. Programs started from the Dock have no
    /// LANG, and without one Korean is garbled.
    static func environment(_ more: [String: String] = [:]) -> [String] {
        var env = ProcessInfo.processInfo.environment.filter { !$0.key.hasPrefix("BASHTAB_") }
        env["TERM"] = "xterm-256color"
        env["COLORTERM"] = "truecolor"
        env["TERM_PROGRAM"] = "bashtab"
        env["TERM_PROGRAM_VERSION"] = Store.version
        env["TERM_SESSION_ID"] = nil
        env["SHELL"] = shell
        if env["LANG"] == nil, env["LC_ALL"] == nil {
            let here = Locale.current
            let name = "\(here.language.languageCode?.identifier ?? "ko")_\(here.region?.identifier ?? "KR").UTF-8"
            env["LANG"] = FileManager.default.fileExists(atPath: "/usr/share/locale/\(name)") ? name : "en_US.UTF-8"
        }
        return env.merging(more) { $1 }.map { "\($0)=\($1)" }
    }
}
