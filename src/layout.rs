//! Where everything is: bar, tabs, panes, scrolling, and what a point hits.

use std::mem::zeroed;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::commands::*;
use crate::find_view;
use crate::paint::*;
use crate::tabs::*;

pub(crate) fn client_rect() -> RECT {
    unsafe {
        let mut rc: RECT = zeroed();
        GetClientRect(app().main, &mut rc);
        rc
    }
}

pub(crate) fn is_maximized() -> bool {
    unsafe { IsZoomed(app().main) != 0 }
}

/// Thickness of the (now client-side) top resize border.
pub(crate) fn frame_thickness() -> i32 {
    unsafe {
        let dpi = app().dpi;
        GetSystemMetricsForDpi(SM_CYFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

/// Height of the title bar row: the first row of tabs and the buttons.
fn title_h() -> i32 {
    scale(48)
}

/// From one row of tabs to the next.
fn row_h() -> i32 {
    scale(38)
}

/// The tab bar, with all its rows.
pub(crate) fn bar_h() -> i32 {
    title_h() + (strip().rows - 1) * row_h()
}

/// Gap above the tabs, and below the last row; it stays draggable like a
/// title bar.
fn tab_top() -> i32 {
    scale(7)
}

fn tab_h() -> i32 {
    title_h() - 2 * tab_top()
}

fn caption_w() -> i32 {
    scale(46)
}

fn plus_w() -> i32 {
    scale(34)
}

fn menu_w() -> i32 {
    scale(22)
}

pub(crate) fn tabs_left() -> i32 {
    scale(8)
}

/// Sizes the tab strip is worked out from, in pixels.
struct TabSizes {
    left: i32,
    avail: i32,    // room for tabs in a row
    min: i32,      // tabs shrink to this before they scroll or wrap
    narrow: i32,   // and to this when there would be more than `max_rows`
    max: i32,
    arrow: i32,
    max_rows: i32,
}

/// How the tabs are arranged.
#[derive(Debug, PartialEq)]
pub(crate) struct Strip {
    left: i32,
    pub(crate) w: i32, // of every tab
    pub(crate) cols: i32,
    pub(crate) rows: i32,
    pub(crate) fixed: usize, // leading (pinned) tabs that don't scroll
    /// Left and right edge of the part that scrolls, if the tabs don't fit.
    pub(crate) view: Option<(i32, i32)>,
}

impl Strip {
    fn new(tabs: usize, pinned: usize, multi: bool, z: &TabSizes) -> Strip {
        let n = tabs.max(1) as i32;
        let w = (z.avail / n).clamp(z.min, z.max);
        let one_row = Strip { left: z.left, w, cols: n, rows: 1, fixed: 0, view: None };
        if n * w <= z.avail || n == 1 {
            return one_row;
        }
        if multi {
            let cols = (z.avail / z.min).max((n + z.max_rows - 1) / z.max_rows.max(1));
            let cols = cols.min(z.avail / z.narrow).max(1);
            let w = (z.avail / cols).clamp(z.narrow, z.max);
            return Strip { w, cols, rows: (n + cols - 1) / cols, ..one_row };
        }
        // pinned tabs stay put as long as one more tab fits beside them
        let fixed = if pinned as i32 * w + 2 * z.arrow + w <= z.avail { pinned } else { 0 };
        let from = z.left + fixed as i32 * w + z.arrow;
        Strip { fixed, view: Some((from, (z.left + z.avail - z.arrow).max(from))), ..one_row }
    }

    /// The scrolling part, for a tab that is in it.
    pub(crate) fn view_of(&self, i: usize) -> Option<(i32, i32)> {
        self.view.filter(|_| i >= self.fixed)
    }

    fn max_scroll(&self, tabs: usize) -> i32 {
        self.view.map_or(0, |(l, r)| ((tabs - self.fixed) as i32 * self.w - (r - l)).max(0))
    }

    /// The scroll position nearest to `scroll` that shows all of tab `i`.
    fn reveal(&self, i: usize, scroll: i32) -> i32 {
        let Some((l, r)) = self.view_of(i) else { return scroll };
        let x = (i - self.fixed) as i32 * self.w;
        scroll.max(x + self.w - (r - l)).min(x)
    }

    /// Left edge and row of tab `i`.
    fn place(&self, i: usize, scroll: i32) -> (i32, i32) {
        match self.view_of(i) {
            Some((l, _)) => (l + (i - self.fixed) as i32 * self.w - scroll, 0),
            None => (self.left + i as i32 % self.cols * self.w, i as i32 / self.cols),
        }
    }

    /// The slot at `x` in `row` for tab `i` being dragged (may be past the end).
    fn slot(&self, i: usize, x: i32, row: i32, scroll: i32) -> usize {
        match self.view_of(i) {
            Some((l, _)) => self.fixed + (x - l + scroll).div_euclid(self.w).max(0) as usize,
            None => {
                let col = (x - self.left).div_euclid(self.w).clamp(0, self.cols - 1);
                (row.clamp(0, self.rows - 1) * self.cols + col) as usize
            }
        }
    }

    /// Leftmost and rightmost position to draw tab `i` at while dragged.
    pub(crate) fn drag_range(&self, i: usize) -> (i32, i32) {
        match self.view_of(i) {
            Some((l, r)) => (l, (r - self.w).max(l)),
            None => {
                let n = if self.view.is_some() { self.fixed as i32 } else { self.cols };
                (self.left, self.left + (n - 1).max(0) * self.w)
            }
        }
    }
}

pub(crate) fn pinned_tabs() -> usize {
    app().tabs.iter().filter(|t| t.pinned).count()
}

/// Room for tabs between the left edge and the buttons on the right.
fn tabs_avail() -> i32 {
    client_rect().right - tabs_left() - plus_w() - menu_w() - 3 * caption_w() - 2 * cmds_btn_w() - scale(60)
}

pub(crate) fn strip() -> Strip {
    let a = app();
    let z = TabSizes {
        left: tabs_left(),
        avail: tabs_avail(),
        min: scale(120),
        narrow: scale(72),
        max: scale(194),
        arrow: arrow_w(),
        max_rows: (client_rect().bottom / 3 / row_h()).max(1),
    };
    Strip::new(a.tabs.len(), pinned_tabs(), a.tabs_multi, &z)
}

fn arrow_w() -> i32 {
    scale(22)
}

fn tabs_scroll(s: &Strip) -> i32 {
    app().tabs_scroll.clamp(0, s.max_scroll(app().tabs.len()))
}

/// Scroll the row of tabs; false if they all fit.
pub(crate) fn scroll_tabs(px: i32) -> bool {
    let s = strip();
    if s.view.is_none() {
        return false;
    }
    app().tabs_scroll = tabs_scroll(&s) + px;
    app().tabs_scroll = tabs_scroll(&s);
    true
}

/// Click on an arrow beside the tabs: scroll by what is showing, less one tab.
pub(crate) fn page_tabs(dir: i32) {
    let s = strip();
    let (l, r) = s.view.unwrap_or_default();
    scroll_tabs(dir * (r - l - s.w).max(s.w));
}

/// Scroll so that tab `i` is in view.
pub(crate) fn reveal_tab(i: usize) {
    let s = strip();
    app().tabs_scroll = s.reveal(i, tabs_scroll(&s));
}

/// The arrows beside a row of tabs that scrolls, and whether there is more
/// to see that way.
pub(crate) fn tab_arrows() -> Option<[(RECT, Hit, bool); 2]> {
    let s = strip();
    let (l, r) = s.view?;
    let (at, end) = (tabs_scroll(&s), s.max_scroll(app().tabs.len()));
    let rc = |left| RECT { left, top: tab_top(), right: left + arrow_w(), bottom: title_h() };
    Some([(rc(l - arrow_w()), Hit::TabsLeft, at > 0), (rc(r), Hit::TabsRight, at < end)])
}

pub(crate) fn tab_rect(i: usize) -> RECT {
    let s = strip();
    let (x, row) = s.place(i, tabs_scroll(&s));
    let top = tab_top() + row * row_h();
    RECT { left: x, top, right: x + s.w, bottom: top + tab_h() }
}

/// The part of a tab that is painted: tabs touch, so that there is no gap to
/// miss them in, but don't look like it.
pub(crate) fn pill_rect(r: &RECT) -> RECT {
    RECT { right: r.right - scale(4), ..*r }
}

/// Where tab `i` belongs when dragged so that its center is at (x, y).
/// Pinned tabs stay among themselves.
pub(crate) fn drag_slot(i: usize, x: i32, y: i32) -> usize {
    let a = app();
    let s = strip();
    let row = (y - tab_top() / 2).div_euclid(row_h());
    let pinned = pinned_tabs();
    let (from, to) = if a.tabs[i].pinned { (0, pinned) } else { (pinned, a.tabs.len()) };
    s.slot(i, x, row, tabs_scroll(&s)).clamp(from, to.max(from + 1) - 1)
}

pub(crate) fn close_rect(r: &RECT) -> RECT {
    let s = scale(22);
    let cy = (r.top + r.bottom) / 2;
    let right = pill_rect(r).right - scale(6);
    RECT { left: right - s, top: cy - s / 2, right, bottom: cy + s / 2 }
}

/// New tab button, after the last tab.
pub(crate) fn plus_rect() -> RECT {
    let s = strip();
    let last = match s.view {
        Some(_) => tabs_left() + tabs_avail(),
        None => tabs_left() + (app().tabs.len() as i32 - (s.rows - 1) * s.cols) * s.w,
    };
    let x = last + scale(4);
    let r = button_row();
    let down = (s.rows - 1) * row_h();
    RECT { left: x, top: r.top + down, right: x + plus_w(), bottom: r.bottom + down }
}

/// Top and bottom of the buttons in the title bar row.
fn button_row() -> RECT {
    let cy = title_h() / 2;
    RECT { left: 0, top: cy - scale(16), right: 0, bottom: cy + scale(16) }
}

pub(crate) fn menu_rect() -> RECT {
    let p = plus_rect();
    RECT { left: p.right, right: p.right + menu_w(), ..p }
}

fn cmds_btn_w() -> i32 {
    scale(34)
}

/// Command panel toggle, left of the caption buttons.
pub(crate) fn cmds_btn_rect() -> RECT {
    let right = caption_rect(0).left - scale(8);
    RECT { left: right - cmds_btn_w(), right, ..button_row() }
}

/// Pane layout button, left of the command panel toggle.
pub(crate) fn split_btn_rect() -> RECT {
    let c = cmds_btn_rect();
    RECT { left: c.left - scale(4) - cmds_btn_w(), right: c.left - scale(4), ..c }
}

fn status_h() -> i32 {
    if app().status_bar { scale(22) } else { 0 }
}

/// Bottom of the area under the tab bar (the status bar is below it).
pub(crate) fn body_bottom() -> i32 {
    client_rect().bottom - status_h()
}

pub(crate) fn status_rect() -> RECT {
    let rc = client_rect();
    RECT { left: 0, top: rc.bottom - status_h(), right: rc.right, bottom: rc.bottom }
}

pub(crate) fn clamp_scroll(scroll: i32, total: i32, view: i32) -> i32 {
    scroll.clamp(0, (total - view).max(0))
}

/// Top and height of the scroll bar's thumb inside a `view` high track, or
/// None when everything fits.
pub(crate) fn scroll_thumb(scroll: i32, total: i32, view: i32, min: i32) -> Option<(i32, i32)> {
    if total <= view || view <= 0 {
        return None;
    }
    let h = ((view as i64 * view as i64 / total as i64) as i32).max(min).min(view);
    Some(((view - h) * clamp_scroll(scroll, total, view) / (total - view), h))
}

/// Pixels to scroll for a wheel message. Touchpads send many small steps, so
/// what doesn't make a whole pixel is kept for the next one.
pub(crate) fn wheel_px(rest: &mut i32, delta: i32, notch: i32) -> i32 {
    *rest += delta * notch;
    let px = *rest / 120;
    *rest -= px * 120;
    px
}

/// Minimize, maximize/restore, close: right-aligned, as high as the first row.
pub(crate) fn caption_rect(n: i32) -> RECT {
    let right = client_rect().right - (2 - n) * caption_w();
    RECT { left: right - caption_w(), top: 0, right, bottom: title_h() }
}

pub(crate) fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

pub(crate) fn hit(x: i32, y: i32) -> Hit {
    let a = app();
    if y >= bar_h() {
        if cmds_visible() && inside(&cmds_panel(), x, y) {
            if !a.find.query.is_empty() && inside(&find_view::clear_rect(), x, y) {
                return Hit::FindClear;
            }
            if find_view::searching() {
                let shown = inside(&cmds_list(), x, y);
                return a.find.rows.iter().position(|(r, _)| shown && inside(r, x, y)).map_or(Hit::None, Hit::Found);
            }
            if inside(&cmd_edit_rect(), x, y) {
                return Hit::CmdEdit;
            }
            if diff_button().is_some_and(|r| inside(&r, x, y)) {
                return Hit::CmdDiff;
            }
            let shown = inside(&cmds_list(), x, y); // rows scrolled under the title
            if let Some(i) = (0..a.cmds.len()).find(|&i| shown && inside(&cmd_row(i), x, y)) {
                return Hit::Cmd(i);
            }
            return Hit::None;
        }
        if let Some(s) = sash_at(x, y) {
            return Hit::Sash(s);
        }
        if a.tabs.get(a.active).is_some_and(Tab::is_home) {
            let shown = y < body_bottom(); // items cut off by the status bar
            if let Some(i) = a.home_items.iter().position(|(r, _)| shown && inside(r, x, y)) {
                return Hit::Home(i);
            }
        }
        return Hit::None;
    }
    for (n, h) in [(0, Hit::Min), (1, Hit::Max), (2, Hit::CloseWin)] {
        if inside(&caption_rect(n), x, y) {
            return h;
        }
    }
    for (r, h, _) in tab_arrows().into_iter().flatten() {
        if inside(&r, x, y) {
            return h;
        }
    }
    let s = strip();
    for (i, t) in a.tabs.iter().enumerate() {
        let r = tab_rect(i);
        let shown = s.view_of(i).is_none_or(|(l, right)| x >= l && x < right);
        if shown && inside(&r, x, y) {
            // a pinned tab has a pin there instead
            return if !t.pinned && inside(&close_rect(&r), x, y) { Hit::Close(i) } else { Hit::Tab(i) };
        }
    }
    if inside(&plus_rect(), x, y) {
        return Hit::Plus;
    }
    if inside(&menu_rect(), x, y) {
        return Hit::Menu;
    }
    if inside(&cmds_btn_rect(), x, y) {
        return Hit::Cmds;
    }
    if inside(&split_btn_rect(), x, y) {
        return Hit::Split;
    }
    Hit::None
}

/// Panes per column for `n` panes: 1 and 2 side by side, then columns of
/// two with any single pane on the left (3 = one left + two stacked right,
/// 4 = 2x2, 5 = one + 2x2, 6 = 3x2).
fn grid(n: usize) -> Vec<usize> {
    match n {
        0..=2 => vec![1; n],
        _ => {
            let cols = n.div_ceil(2);
            (0..cols).map(|c| if c < cols * 2 - n { 1 } else { 2 }).collect()
        }
    }
}

/// The tab's column borders, or even ones if they don't fit `cols`.
fn tab_xs(t: &Tab, cols: usize) -> Vec<f32> {
    if t.xs.len() + 1 == cols {
        t.xs.clone()
    } else {
        (1..cols).map(|i| i as f32 / cols as f32).collect()
    }
}

fn tab_ys(t: &Tab, cols: usize) -> Vec<f32> {
    if t.ys.len() == cols { t.ys.clone() } else { vec![0.5; cols] }
}

/// Panes per column, column border x's (area edges included) and, per
/// column, the y where its stacked panes meet.
fn grid_lines(t: &Tab, area: &RECT) -> (Vec<usize>, Vec<i32>, Vec<i32>) {
    let counts = grid(t.panes.len());
    let cols = counts.len().max(1);
    let w = (area.right - area.left) as f32;
    let h = (area.bottom - area.top) as f32;
    let mut xb = vec![area.left];
    xb.extend(tab_xs(t, cols).iter().map(|f| area.left + (f * w).round() as i32));
    xb.push(area.right);
    let yb = tab_ys(t, cols).iter().map(|f| area.top + (f * h).round() as i32).collect();
    (counts, xb, yb)
}

/// Where each pane of `t` goes in `area`, column by column, `gap` apart.
pub(crate) fn pane_rects(t: &Tab, area: &RECT, gap: i32) -> Vec<RECT> {
    let g = gap / 2;
    let (counts, xb, yb) = grid_lines(t, area);
    let last = counts.len().saturating_sub(1);
    let mut out = Vec::new();
    for (c, &k) in counts.iter().enumerate() {
        let l = if c == 0 { xb[c] } else { xb[c] + g };
        let r = if c == last { xb[c + 1] } else { xb[c + 1] - g };
        let rc = |t, b| RECT { left: l, top: t, right: r, bottom: b };
        if k == 1 {
            out.push(rc(area.top, area.bottom));
        } else {
            out.push(rc(area.top, yb[c] - g));
            out.push(rc(yb[c] + g, area.bottom));
        }
    }
    out
}

/// The pane border under (x, y) in the active tab, if any.
fn sash_at(x: i32, y: i32) -> Option<Sash> {
    let a = app();
    let t = a.tabs.get(a.active).filter(|t| t.panes.len() > 1)?;
    let area = term_area();
    if !inside(&area, x, y) {
        return None;
    }
    let (counts, xb, yb) = grid_lines(t, &area);
    let g = pane_gap() / 2 + scale(1);
    for (c, &k) in counts.iter().enumerate() {
        if k == 2 && x >= xb[c] && x < xb[c + 1] && (y - yb[c]).abs() <= g {
            return Some(Sash::Row(c));
        }
    }
    (1..counts.len()).find(|&c| (x - xb[c]).abs() <= g).map(|c| Sash::Col(c - 1))
}

/// Move border `s` of the active tab to the cursor, keeping panes usable.
pub(crate) fn resize_to(s: Sash, x: i32, y: i32) {
    let a = app();
    let area = term_area();
    let Some(t) = a.tabs.get_mut(a.active) else { return };
    let cols = grid(t.panes.len()).len();
    if cols == 0 {
        return;
    }
    t.xs = tab_xs(t, cols);
    t.ys = tab_ys(t, cols);
    let w = (area.right - area.left).max(1) as f32;
    let h = (area.bottom - area.top).max(1) as f32;
    let (min_w, min_h) = (scale(120) as f32 / w, scale(60) as f32 / h);
    match s {
        Sash::Col(k) if k < t.xs.len() => {
            let lo = if k == 0 { 0.0 } else { t.xs[k - 1] } + min_w;
            let hi = t.xs.get(k + 1).copied().unwrap_or(1.0) - min_w;
            if lo < hi {
                t.xs[k] = ((x - area.left) as f32 / w).clamp(lo, hi);
            }
        }
        Sash::Row(c) if c < t.ys.len() && min_h < 0.5 => {
            t.ys[c] = ((y - area.top) as f32 / h).clamp(min_h, 1.0 - min_h);
        }
        _ => return,
    }
    layout();
    refresh();
}

pub(crate) fn sash_cursor(s: Sash) {
    let c = if matches!(s, Sash::Col(_)) { IDC_SIZEWE } else { IDC_SIZENS };
    unsafe { SetCursor(LoadCursorW(null_mut(), c)) };
}

/// Area under the tab bar that terminal panes share.
pub(crate) fn term_area() -> RECT {
    let rc = client_rect();
    let right = if cmds_visible() { cmds_panel().left } else { rc.right };
    RECT { left: 0, top: bar_h(), right, bottom: body_bottom() }
}

pub(crate) fn pane_gap() -> i32 {
    scale(6)
}

/// Is a mintty window not where layout() put it? mintty resizes itself for its
/// own commands (default size, font zoom) and doesn't know it is a pane.
pub(crate) fn out_of_place() -> bool {
    let a = app();
    let rc = client_rect();
    if unsafe { IsIconic(a.main) } != 0 || rc.right < scale(100) || rc.bottom - bar_h() < scale(40) {
        return false; // layout() leaves the panes alone then
    }
    let Some(t) = a.tabs.get(a.active) else { return false };
    t.panes.iter().zip(pane_rects(t, &term_area(), pane_gap())).filter(|(p, _)| !p.hwnd.is_null()).any(|(p, r)| unsafe {
        let mut w: RECT = zeroed();
        if GetWindowRect(p.hwnd, &mut w) == 0 {
            return false; // it just closed
        }
        let mut at = POINT { x: w.left, y: w.top };
        ScreenToClient(a.main, &mut at);
        (at.x, at.y, w.right - w.left, w.bottom - w.top) != (r.left, r.top, r.right - r.left, (r.bottom - r.top).max(0))
    })
}

pub(crate) fn layout() {
    let a = app();
    let rc = client_rect();
    let top = bar_h();
    // Minimized, the client area is 0x0. Shrinking mintty to that makes the
    // terminal one column wide: output wraps one character per line and the
    // screen comes back blank. Keep the last size instead.
    if unsafe { IsIconic(a.main) } != 0 || rc.right < scale(100) || rc.bottom - top < scale(40) {
        return;
    }
    // follow the active tab, but leave the row where the user scrolled it when
    // something else (a terminal starting up, say) brought us here
    let seen = (a.active, a.tabs.len(), rc.right);
    if a.tabs_seen != seen {
        a.tabs_seen = seen;
        reveal_tab(a.active);
    }
    find_view::place();
    let area = term_area();
    unsafe {
        for (i, t) in a.tabs.iter().enumerate() {
            if i != a.active {
                for p in t.panes.iter().filter(|p| !p.hwnd.is_null()) {
                    ShowWindow(p.hwnd, SW_HIDE);
                }
            }
        }
        if let Some(t) = a.tabs.get(a.active) {
            for (p, r) in t.panes.iter().zip(pane_rects(t, &area, pane_gap())) {
                if !p.hwnd.is_null() {
                    let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED;
                    SetWindowPos(p.hwnd, null_mut(), r.left, r.top, r.right - r.left, (r.bottom - r.top).max(0), flags);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_stays_inside_the_list() {
        assert_eq!(clamp_scroll(-5, 500, 200), 0);
        assert_eq!(clamp_scroll(999, 500, 200), 300);
        assert_eq!(clamp_scroll(50, 100, 200), 0, "everything fits");
        assert_eq!(scroll_thumb(0, 200, 200, 24), None);
        assert_eq!(scroll_thumb(0, 10, 0, 24), None, "no room at all");
        assert_eq!(scroll_thumb(0, 400, 200, 24), Some((0, 100)));
        assert_eq!(scroll_thumb(999, 400, 200, 24), Some((100, 100)), "ends at the bottom");
        assert_eq!(scroll_thumb(0, 100_000, 200, 24), Some((0, 24)));
    }

    const Z: TabSizes = TabSizes { left: 8, avail: 750, min: 120, narrow: 72, max: 220, arrow: 22, max_rows: 6 };

    #[test]
    fn tabs_that_fit_stay_in_one_row() {
        for multi in [false, true] {
            let s = Strip::new(2, 1, multi, &Z);
            assert_eq!((s.w, s.rows, s.view), (220, 1, None));
            assert_eq!(s.place(1, 0), (228, 0));
            let s = Strip::new(6, 0, multi, &Z);
            assert_eq!((s.w, s.rows, s.view), (125, 1, None));
            assert_eq!(s.max_scroll(6), 0);
        }
        assert_eq!(Strip::new(0, 0, false, &Z).rows, 1, "no tabs while closing");
        assert_eq!(Strip::new(1, 0, false, &TabSizes { avail: -300, ..Z }).view, None, "minimized");
    }

    #[test]
    fn many_tabs_scroll_beside_the_pinned_ones() {
        let s = Strip::new(10, 2, false, &Z);
        assert_eq!((s.w, s.rows, s.fixed, s.view), (120, 1, 2, Some((270, 736))));
        assert_eq!(s.max_scroll(10), 8 * 120 - 466);
        assert_eq!(s.place(1, 300), (128, 0), "pinned tabs don't move");
        assert_eq!(s.place(2, 300), (-30, 0));
        // going to a tab scrolls just enough to show it
        assert_eq!(s.reveal(9, 0), s.max_scroll(10));
        assert_eq!(s.reveal(2, 400), 0);
        assert_eq!(s.reveal(3, 100), 100, "already in view");
        assert_eq!(s.reveal(0, 100), 100);
        // so many pinned tabs that nothing else would fit: they scroll too
        let s = Strip::new(10, 6, false, &Z);
        assert_eq!((s.fixed, s.view), (0, Some((30, 736))));
    }

    #[test]
    fn many_tabs_wrap_into_rows() {
        let s = Strip::new(13, 2, true, &Z);
        assert_eq!((s.w, s.cols, s.rows, s.view), (125, 6, 3, None));
        assert_eq!(s.place(6, 0), (8, 1));
        assert_eq!(s.place(12, 0), (8, 2));
        // narrower tabs rather than too many rows, but not too narrow
        let s = Strip::new(40, 0, true, &TabSizes { max_rows: 4, ..Z });
        assert_eq!((s.w, s.cols, s.rows), (75, 10, 4));
        let s = Strip::new(20, 0, true, &TabSizes { avail: 190, max_rows: 3, ..Z });
        assert_eq!((s.w, s.cols, s.rows), (95, 2, 10));
        let s = Strip::new(3, 0, true, &TabSizes { avail: 20, ..Z });
        assert_eq!((s.w, s.cols, s.rows), (72, 1, 3));
    }

    #[test]
    fn dragged_tabs_find_their_slot() {
        let s = Strip::new(10, 2, false, &Z);
        assert_eq!(s.slot(5, 271, 0, 0), 2);
        assert_eq!(s.slot(5, 271, 0, 120), 3);
        assert_eq!(s.slot(5, 0, 0, 0), 2, "left of the scrolling part");
        assert_eq!(s.slot(0, 200, 0, 300), 1, "a pinned tab ignores the scroll");
        assert_eq!((s.drag_range(0), s.drag_range(5)), ((8, 128), (270, 616)));
        let s = Strip::new(13, 0, true, &Z);
        assert_eq!(s.slot(0, 140, 1, 0), 7);
        assert_eq!(s.slot(0, 9999, 9, 0), 17, "the caller limits it to the tabs there are");
        assert_eq!(s.slot(0, -50, -3, 0), 0);
        assert_eq!(s.drag_range(0), (8, 8 + 5 * 125));
    }

    #[test]
    fn small_wheel_steps_add_up() {
        let mut rest = 0;
        assert_eq!((0..120).map(|_| wheel_px(&mut rest, 1, 96)).sum::<i32>(), 96);
        assert_eq!(rest, 0);
        assert_eq!(wheel_px(&mut rest, -120, 96), -96);
    }
}
