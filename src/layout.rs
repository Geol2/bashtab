//! Where everything is: bar, tabs, panes, scrolling, and what a point hits.

use std::mem::zeroed;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::commands::*;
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

pub(crate) fn bar_h() -> i32 {
    scale(40)
}

/// Gap above the tabs; it stays draggable like a title bar.
fn tab_top() -> i32 {
    if is_maximized() { scale(4) } else { scale(8) }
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

pub(crate) fn tab_w() -> i32 {
    let n = app().tabs.len().max(1) as i32;
    let avail = client_rect().right - tabs_left() - plus_w() - menu_w() - 3 * caption_w() - 2 * cmds_btn_w() - scale(60);
    (avail / n).clamp(scale(72), scale(220))
}

pub(crate) fn tab_rect(i: usize) -> RECT {
    let w = tab_w();
    let x = tabs_left() + i as i32 * w;
    RECT { left: x, top: tab_top(), right: x + w, bottom: bar_h() }
}

pub(crate) fn close_rect(r: &RECT) -> RECT {
    let s = scale(20);
    let cy = (r.top + r.bottom) / 2;
    let right = r.right - scale(8);
    RECT { left: right - s, top: cy - s / 2, right, bottom: cy + s / 2 }
}

pub(crate) fn plus_rect() -> RECT {
    let x = tabs_left() + app().tabs.len() as i32 * tab_w() + scale(4);
    let cy = (tab_top() + bar_h()) / 2;
    let h = scale(28);
    RECT { left: x, top: cy - h / 2, right: x + plus_w(), bottom: cy + h / 2 }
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
    let p = plus_rect();
    RECT { left: right - cmds_btn_w(), right, ..p }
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

/// Minimize, maximize/restore, close: right-aligned, full bar height.
pub(crate) fn caption_rect(n: i32) -> RECT {
    let right = client_rect().right - (2 - n) * caption_w();
    RECT { left: right - caption_w(), top: 0, right, bottom: bar_h() }
}

pub(crate) fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

pub(crate) fn hit(x: i32, y: i32) -> Hit {
    let a = app();
    if y >= bar_h() {
        if cmds_visible() && inside(&cmds_panel(), x, y) {
            if inside(&cmd_edit_rect(), x, y) {
                return Hit::CmdEdit;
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
    for i in 0..a.tabs.len() {
        let r = tab_rect(i);
        if inside(&r, x, y) {
            return if inside(&close_rect(&r), x, y) { Hit::Close(i) } else { Hit::Tab(i) };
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

    #[test]
    fn small_wheel_steps_add_up() {
        let mut rest = 0;
        assert_eq!((0..120).map(|_| wheel_px(&mut rest, 1, 96)).sum::<i32>(), 96);
        assert_eq!(rest, 0);
        assert_eq!(wheel_px(&mut rest, -120, 96), -96);
    }
}
