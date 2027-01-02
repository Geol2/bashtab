// TEMP: finds out why letters come late on a ProMotion display.
import AppKit
import SwiftTerm

/// When each picture was asked for, when there was room for it, and when it
/// was on the display.
final class Pictures: @unchecked Sendable {
    static let shared = Pictures()
    private let lock = NSLock()
    private var on = false
    private var list: [(asked: Double, given: Double, shown: Double)] = []

    private init() {
        typealias Next = @convention(c) (AnyObject, Selector) -> AnyObject?
        let selector = NSSelectorFromString("nextDrawable")
        guard let method = class_getInstanceMethod(CAMetalLayer.self, selector) else { return }
        let old = unsafeBitCast(method_getImplementation(method), to: Next.self)
        let new: @convention(block) (AnyObject) -> AnyObject? = { [unowned self] layer in
            let asked = CACurrentMediaTime()
            let drawable = old(layer, selector)
            note(asked, CACurrentMediaTime(), drawable as? any MTLDrawable)
            return drawable
        }
        method_setImplementation(method, imp_implementationWithBlock(new))
    }

    private func note(_ asked: Double, _ given: Double, _ drawable: (any MTLDrawable)?) {
        lock.lock()
        defer { lock.unlock() }
        guard on else { return }
        let i = list.count
        list.append((asked, given, 0))
        drawable?.addPresentedHandler { [unowned self] d in
            let shown = d.presentedTime
            lock.lock()
            if i < list.count, list[i].asked == asked { list[i].shown = shown }
            lock.unlock()
        }
    }

    func start() { lock.lock(); (on, list) = (true, []); lock.unlock() }
    func stop() -> [(asked: Double, given: Double, shown: Double)] { lock.lock(); defer { lock.unlock() }; on = false; return list }
}

@MainActor
enum Trial {
    enum Way: Int, CaseIterable {
        case now, before, rate, free, freeNow, mixed, two

        var name: String {
            switch self {
            case .now: "1 지금: 계속 그리기"
            case .before: "2 예전: 바뀔 때만 그리기"
            case .rate: "3 주사율만 요청하기"
            case .free: "4 화면을 기다리지 않기"
            case .freeNow: "5 기다리지 않고 계속 그리기"
            case .mixed: "6 macOS가 합쳐서 그리기"
            case .two: "7 그림 두 장만 쓰기"
            }
        }
    }

    private(set) static var way = Way.now
    private static var running = false

    static func use(_ way: Way, _ view: TerminalText) {
        self.way = way
        TerminalText.keep = switch way {
        case .now, .freeNow, .mixed: .drawing
        case .rate: .asking
        case .before, .free, .two: .nothing
        }
        guard let layer = view.subviews.lazy.compactMap({ $0.layer as? CAMetalLayer }).first else { return }
        layer.displaySyncEnabled = way != .free && way != .freeNow
        layer.isOpaque = way != .mixed
        layer.maximumDrawableCount = way == .two ? 2 : 3
    }

    /// Types by itself in every way, and tells how long the letters took.
    static func run(_ view: TerminalText, _ window: NSWindow) async -> String {
        guard !running else { return "" }
        running = true
        defer { running = false }
        _ = Pictures.shared
        let screen = window.screen
        var report = "bashtab 타이핑 시험\n창 \(Int(window.frame.width))x\(Int(window.frame.height)), 화면 \(Int(screen?.frame.width ?? 0))x\(Int(screen?.frame.height ?? 0)) "
            + "\(screen?.maximumFramesPerSecond ?? 0)Hz, 전체 화면 \(window.styleMask.contains(.fullScreen)), 저전력 \(ProcessInfo.processInfo.isLowPowerModeEnabled), Metal \(view.isUsingMetalRenderer)\n"
            + "ms: 글자가 보일 때까지(중간/느린 5개) | 쉬었다 친 글자 | 자리를 기다린 시간(합/최대) | 그림 수, 간격(중간)\n"
        let first = way
        for way in Way.allCases {
            use(way, view)
            await wait(1.4)
            Pictures.shared.start()
            var typed: [(at: Double, answered: Double, rested: Bool)] = []
            for i in 0..<30 {
                let rested = i % 8 == 7
                await wait(rested ? 1.3 : Double.random(in: 0.08...0.2))
                let before = view.caretFrame
                view.insertText(String(Character(UnicodeScalar(97 + UInt8(i % 26)))), replacementRange: NSRange(location: NSNotFound, length: 0))
                let start = CACurrentMediaTime()
                // the shell has answered
                while view.caretFrame == before, CACurrentMediaTime() - start < 0.5 { try? await Task.sleep(nanoseconds: 300_000) }
                typed.append((start, CACurrentMediaTime(), rested))
            }
            await wait(0.4)
            let pictures = Pictures.shared.stop()
            // the first picture asked for with the answer
            let late = typed.compactMap { key in
                pictures.first { $0.asked > max(key.at + 0.002, key.answered - 0.002) && $0.shown > 0 }.map { (ms: ($0.shown - key.at) * 1000, rested: key.rested) }
            }
            let quick = late.filter { !$0.rested }.map(\.ms).sorted(), rested = late.filter(\.rested).map(\.ms)
            let waits = pictures.map { ($0.given - $0.asked) * 1000 }
            let shown = pictures.map(\.shown).filter { $0 > 0 }.sorted()
            let gaps = zip(shown.dropFirst(), shown).map { ($0 - $1) * 1000 }.sorted()
            func text(_ v: [Double]) -> String { v.map { String(Int($0.rounded())) }.joined(separator: " ") }
            report += "\(way.name): \(quick.isEmpty ? "-" : text([quick[quick.count / 2]]))/\(text(quick.suffix(5))) | \(text(rested)) | "
                + "\(text([waits.reduce(0, +), waits.max() ?? 0])) | \(pictures.count), \(gaps.isEmpty ? "-" : text([gaps[gaps.count / 2]]))\n"
            view.send(txt: "\u{5}\u{15}")
        }
        use(first, view)
        return report
    }

    private static func wait(_ seconds: Double) async { try? await Task.sleep(nanoseconds: UInt64(seconds * 1e9)) }
}
