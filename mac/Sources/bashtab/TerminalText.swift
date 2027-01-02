import AppKit
import SwiftTerm

/// The terminal view, with letters that are still being put together (한글)
/// shown exactly where they will be once they are done.
///
/// SwiftTerm shows them in a text view over the terminal. It places that view
/// only when a key is pressed, before the shell has echoed the syllable that
/// the key ended, so the new letter covers that syllable. It also puts the
/// letter at the left of its two cells, where the terminal centers it, and on
/// a slightly different line. And it forgets them when the keyboard goes to
/// another tab or program, where they should be typed.
final class TerminalText: LocalProcessTerminalView {
    private var marked: (text: Any, selected: NSRange, replacement: NSRange)?
    private var caret = CGRect.zero
    private var key = false // the window had the keyboard
    private var watch: Timer?
    private var cursor: NSView?
    private var cursorColor: NSColor?
    private var frames: AnyObject? // CADisplayLink, from macOS 14
    private var typed = 0.0

    enum Keep { case nothing, asking, drawing }
    static var keep = Keep.drawing // TEMP: see Trial.swift

    override func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        super.setMarkedText(string, selectedRange: selectedRange, replacementRange: replacementRange)
        awake()
        guard hasMarkedText() else { return done() }
        marked = (string, selectedRange, replacementRange)
        caret = caretFrame
        key = window?.isKeyWindow == true
        // the cursor would show beside the letter, which is at its place
        if isUsingMetalRenderer {
            if cursorColor == nil {
                cursorColor = caretColor
                caretColor = .clear
                feed(text: "") // draws it again
            }
        } else if let view = subviews.first(where: { !($0 is NSTextView) && $0.frame == caret }) {
            view.isHidden = true
            cursor = view
        }
        align()
        guard watch == nil else { return }
        let timer = Timer(timeInterval: 1 / 60, repeats: true) { [weak self] _ in MainActor.assumeIsolated { self?.follow() } }
        RunLoop.main.add(timer, forMode: .common)
        watch = timer
    }

    override func insertText(_ string: Any, replacementRange: NSRange) {
        done()
        super.insertText(string, replacementRange: replacementRange)
    }

    /// What is typed goes to the shell here.
    override func send(source: TerminalView, data: ArraySlice<UInt8>) {
        awake()
        super.send(source: source, data: data)
    }

    /// Draws every frame until a second after the last key. A display that
    /// changes its rate (ProMotion) slows down when nothing is drawn, and in a
    /// window that fills it the next letters then wait for its slow frames.
    private func awake() {
        typed = CACurrentMediaTime()
        guard #available(macOS 14, *), frames == nil, Self.keep != .nothing, window != nil, isUsingMetalRenderer else { return }
        let link = displayLink(target: self, selector: #selector(frame(_:)))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 60, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
        frames = link
    }

    @available(macOS 14, *)
    @objc private func frame(_ link: CADisplayLink) {
        guard CACurrentMediaTime() - typed < 1 else { return rest() }
        if Self.keep == .drawing { requestRedraw() }
    }

    private func rest() {
        if #available(macOS 14, *) { (frames as? CADisplayLink)?.invalidate() }
        frames = nil
    }

    override func viewDidMoveToWindow() {
        rest() // it belongs to the display of the window
        super.viewDidMoveToWindow()
    }

    /// A click on what Metal draws on is a click on the terminal: only that
    /// gives it the keyboard.
    override func hitTest(_ point: NSPoint) -> NSView? {
        let hit = super.hitTest(point)
        return hit?.superview === self && hit?.layer is CAMetalLayer ? self : hit
    }

    /// The input method leaves the letters as they are: they are done.
    override func unmarkText() {
        finish()
        super.unmarkText()
    }

    /// Types the letters that are still being put together.
    func finish() {
        guard let marked else { return }
        let text = (marked.text as? NSAttributedString)?.string ?? marked.text as? String ?? ""
        insertText(text, replacementRange: NSRange(location: NSNotFound, length: 0))
        inputContext?.discardMarkedText()
    }

    private func done() {
        watch?.invalidate()
        cursor?.isHidden = false
        if let color = cursorColor {
            cursorColor = nil
            caretColor = color
            feed(text: "")
        }
        (watch, marked, cursor) = (nil, nil, nil)
    }

    /// The cursor moved, because the echo arrived: go after it. The keyboard
    /// went elsewhere: the letters are done.
    private func follow() {
        guard let marked else { return done() }
        guard let window, window.firstResponder === self, window.isKeyWindow || !key else { return finish() }
        if caretFrame != caret { setMarkedText(marked.text, selectedRange: marked.selected, replacementRange: marked.replacement) }
    }

    private func align() {
        guard let overlay = subviews.lazy.compactMap({ $0 as? NSTextView }).last, let text = overlay.textStorage, text.length > 0,
              let layout = overlay.layoutManager, let container = overlay.textContainer else { return }
        // the room left in the cells is after the letter: put half before it
        let all = NSRange(location: 0, length: text.length)
        let room = text.attribute(.kern, at: 0, effectiveRange: nil) as? CGFloat ?? 0
        let scale = window?.backingScaleFactor ?? 2
        let shift = (room / 2 * scale).rounded() / scale
        if shift > 0, let old = text.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle,
           let style = old.mutableCopy() as? NSMutableParagraphStyle {
            style.firstLineHeadIndent += shift
            container.containerSize.width += shift
            text.addAttribute(.paragraphStyle, value: style, range: all)
        }
        // the line the terminal writes on, from the top of the cell
        let natural = ceil(font.ascender - font.descender + font.leading)
        let below = ceil(font.leading - font.descender) + floor(max(0, caret.height - natural) / 2)
        layout.ensureLayout(for: container)
        let glyph = layout.glyphIndexForCharacter(at: 0)
        let line = layout.lineFragmentRect(forGlyphAt: glyph, effectiveRange: nil).minY + layout.location(forGlyphAt: glyph).y
        let down = caret.height - below - line
        if abs(down) > 0.1 { text.addAttribute(.baselineOffset, value: -down, range: all) }
    }
}
