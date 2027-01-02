//! Pages that take over the home tab to show a long list: a header that
//! stays put, and cards that scroll under it.
//! The menu beside the page (nav.rs) stays.

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;

use crate::app::*;
use crate::layout::*;
use crate::nav::*;
use crate::paint::*;
use crate::smooth::*;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Page {
    Repos,
    GitHub,
    Ssh,
    Rdp,
    Images,
    Audio,
}

/// Turn the active home tab into `page`, or back into the home page.
pub(crate) fn show(page: Option<Page>) {
    let a = app();
    if let Some(t) = a.tabs.get_mut(a.active).filter(|t| t.is_home()) {
        t.list = page.map(|p| (p, 0));
    }
    a.hover = Hit::None;
    refresh();
}

/// Is `page` what the user is looking at?
pub(crate) fn showing(page: Page) -> bool {
    let a = app();
    a.tabs.get(a.active).is_some_and(|t| t.list.is_some_and(|(p, _)| p == page))
}

/// Mouse wheel over a list page; false if none is showing.
pub(crate) fn wheel(delta: i32) -> bool {
    let a = app();
    let Some((_, y)) = a.tabs.get_mut(a.active).and_then(|t| t.list.as_mut()) else { return false };
    *y = (*y - wheel_px(&mut a.wheel_rest, delta, scale(104))).max(0); // painting stops it at the end
    a.hover = Hit::None;
    refresh();
    true
}

/// Where the list goes: `area` is as wide as the page, the cards are
/// `width` wide from `left`.
pub(crate) struct Frame {
    pub(crate) left: i32,
    pub(crate) width: i32,
    pub(crate) area: RECT,
}

/// Paint the header. `buttons` go in the top right corner, the last one
/// outermost, or below the title in a narrow window; one without an item is
/// only a label.
pub(crate) unsafe fn paint_frame(dc: HDC, page: &RECT, title: &str, hint: &str, buttons: &[(&str, Option<HomeItem>)]) -> Frame {
    let a = app();
    let (left, width) = content(page);
    let right = left + width;
    let mut y = page.top + scale(30);
    text(dc, a.fonts.title, title, &RECT { left, top: y, right, bottom: y + scale(40) }, C_TEXT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
    if !buttons.is_empty() {
        let (n, gap) = (buttons.len() as i32, scale(8));
        let w = scale(104).min((width - (n - 1) * gap) / n);
        let all = n * (w + gap) - gap;
        let beside = text_w(dc, a.fonts.title, title) + scale(16) + all <= width;
        if !beside {
            y += scale(44);
        }
        let mut x = if beside { right - all } else { left };
        for (label, item) in buttons {
            let r = RECT { left: x, top: y + scale(4), right: x + w, bottom: y + scale(36) };
            if let Some(item) = item {
                let hovered = a.hover == Hit::Home(a.home_items.len());
                panel(dc, &r, scale(9), if hovered { C_TILE_HOVER } else { C_TILE });
                a.home_items.push((r, item.clone()));
            }
            text(dc, a.fonts.ui, label, &r, if item.is_some() { C_TEXT } else { C_SOFT }, DT_CENTER | DT_END_ELLIPSIS | ONE_LINE);
            x += w + gap;
        }
    }
    y += scale(42);
    text(dc, a.fonts.ui, hint, &RECT { left, top: y, right, bottom: y + scale(20) }, C_SOFT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
    y += scale(34);
    Frame { left, width, area: RECT { top: y, ..*page } }
}

/// Height of one row of cards, with the gap below it.
pub(crate) fn row_h() -> i32 {
    scale(52)
}

/// Height of `n` cards, two in a row.
pub(crate) fn rows_h(n: usize) -> i32 {
    (n as i32 + 1) / 2 * row_h()
}

impl Frame {
    /// A message in place of an empty list.
    pub(crate) unsafe fn paint_empty(&self, dc: HDC, msg: &str) {
        let r = RECT { bottom: self.area.top + scale(80), ..self.area };
        text(dc, app().fonts.ui, msg, &r, C_SOFT, DT_CENTER | ONE_LINE);
    }

    /// Clip to the list area, call `draw` with the y the list (`total` high)
    /// starts at, and paint the scroll position.
    pub(crate) unsafe fn paint_list(&self, dc: HDC, total: i32, draw: impl FnOnce(i32)) {
        let a = app();
        let r = &self.area;
        let Some((_, scroll)) = a.tabs.get_mut(a.active).and_then(|t| t.list.as_mut()) else { return };
        // kept inside the list now that its height is known
        *scroll = clamp_scroll(*scroll, total, (r.bottom - r.top).max(0));
        let scroll = *scroll;
        let saved = SaveDC(dc);
        IntersectClipRect(dc, r.left, r.top, r.right, r.bottom);
        draw(r.top - scroll);
        RestoreDC(dc, saved);
        paint_thumb(dc, r, self.left + self.width + scale(12), scroll, total);
    }

    /// paint_list for servers arranged by folder, with a heading over each
    /// folder once there is one. `card` gets the y its folder's cards start
    /// at, the place among them, the index in `list` and the server.
    pub(crate) unsafe fn paint_folders<T>(&self, dc: HDC, list: &[T], folder: impl Fn(&T) -> &str, card: impl Fn(i32, usize, usize, &T)) {
        let (head_h, gap) = (scale(28), scale(14));
        let headings = list.iter().any(|s| !folder(s).is_empty());
        let head_h = if headings { head_h } else { 0 };
        let total = list.chunk_by(|a, b| folder(a) == folder(b)).map(|g| head_h + rows_h(g.len()) + gap).sum();
        self.paint_list(dc, total, |mut y| {
            let mut index = 0;
            for g in list.chunk_by(|a, b| folder(a) == folder(b)) {
                if headings {
                    let name = if folder(&g[0]).is_empty() { "폴더 없음" } else { folder(&g[0]) };
                    section(dc, &format!("{name} · {}", g.len()), self.left, y, self.width);
                }
                y += head_h;
                for (k, s) in g.iter().enumerate() {
                    card(y, k, index, s);
                    index += 1;
                }
                y += rows_h(g.len()) + gap;
            }
        });
    }

    /// Card `i` of a group starting at `y`: a name, a note on the right and a
    /// second line. Skipped when scrolled out of sight.
    pub(crate) unsafe fn paint_card(&self, dc: HDC, y: i32, i: usize, name: &str, note: &str, line: &str, item: HomeItem) {
        self.paint_tick_card(dc, y, i, None, name, note, line, item);
    }

    /// paint_card with a check box in front of the name.
    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn paint_tick_card(
        &self, dc: HDC, y: i32, i: usize, tick: Option<bool>, name: &str, note: &str, line: &str, item: HomeItem,
    ) {
        let a = app();
        let gap = scale(12);
        let w = (self.width - gap) / 2;
        let left = self.left + (i as i32 % 2) * (w + gap);
        let top = y + (i as i32 / 2) * row_h();
        let r = RECT { left, top, right: left + w, bottom: top + row_h() - scale(6) };
        // only the part inside the list area can be seen and clicked
        let seen = RECT { top: r.top.max(self.area.top), bottom: r.bottom.min(self.area.bottom), ..r };
        if seen.top >= seen.bottom {
            return;
        }
        let hovered = a.hover == Hit::Home(a.home_items.len());
        panel(dc, &r, scale(9), if hovered { C_TILE_HOVER } else { C_TILE });
        if let Some(on) = tick {
            let (left, top) = (r.left + scale(14), r.top + scale(8));
            let b = RECT { left, top, right: left + scale(14), bottom: top + scale(14) };
            round_rect(dc, &b, scale(3), if on { C_ACCENT } else { C_TILE }, Some(if on { C_ACCENT } else { C_DIM }));
            if on {
                text(dc, a.fonts.icons, "\u{E73E}", &b, C_TEXT, DT_CENTER | ONE_LINE);
            }
        }
        let line1 = RECT { left: r.left + scale(14), top: r.top + scale(4), right: r.right - scale(14), bottom: r.top + scale(25) };
        let split = if note.is_empty() { line1.right } else { line1.right - scale(110) };
        let name_left = line1.left + if tick.is_some() { scale(22) } else { 0 };
        text(dc, a.fonts.bold, name, &RECT { left: name_left, right: split - scale(8), ..line1 }, C_TEXT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        text(dc, a.fonts.mono, note, &RECT { left: split, ..line1 }, C_SOFT, DT_RIGHT | DT_END_ELLIPSIS | ONE_LINE);
        let line2 = RECT { top: r.top + scale(24), bottom: r.bottom - scale(4), ..line1 };
        text(dc, a.fonts.small, line, &line2, C_SOFT, DT_LEFT | DT_PATH_ELLIPSIS | ONE_LINE);
        a.home_items.push((seen, item));
    }
}
