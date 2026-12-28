//! Colors, fonts and drawing helpers, the tab bar and the window as a whole.

use std::mem::zeroed;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::commands::*;
use crate::drag::*;
use crate::github_view;
use crate::home::*;
use crate::layout::*;
use crate::list_page::Page;
use crate::rdp_view;
use crate::repos_view;
use crate::ssh_view;
use crate::status::*;
use crate::win::*;

pub(crate) const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

pub(crate) const C_BAR: u32 = rgb(32, 32, 32);
pub(crate) const C_ACTIVE: u32 = rgb(14, 14, 16); // active tab + home background
pub(crate) const C_HOVER: u32 = rgb(46, 46, 50);
const C_CLOSE_HOVER: u32 = rgb(80, 80, 84);
const C_CAPTION_CLOSE: u32 = rgb(196, 43, 28);
pub(crate) const C_SEP: u32 = rgb(62, 62, 66);
pub(crate) const C_ACCENT: u32 = rgb(241, 78, 50);
pub(crate) const C_TEXT: u32 = rgb(240, 240, 240);
pub(crate) const C_DIM: u32 = rgb(150, 150, 156);
pub(crate) const C_FAINT: u32 = rgb(100, 100, 106);
const C_TERM_BG: u32 = rgb(0, 0, 0);
const C_WSL: u32 = rgb(170, 110, 230);
const C_SSH: u32 = rgb(60, 180, 190);
pub(crate) const C_CARD: u32 = rgb(28, 28, 32);
pub(crate) const C_CARD_HOVER: u32 = rgb(40, 40, 46);
pub(crate) const C_CARD_EDGE: u32 = rgb(48, 48, 54);

/// Windows 11 ships "Segoe Fluent Icons"; Windows 10 has "Segoe MDL2 Assets"
/// with the same code points for the caption glyphs.
pub(crate) fn icon_face() -> &'static str {
    let fonts = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts";
    if reg_string(HKEY_LOCAL_MACHINE, fonts, "Segoe Fluent Icons (TrueType)").is_some() {
        "Segoe Fluent Icons"
    } else {
        "Segoe MDL2 Assets"
    }
}

pub(crate) fn refresh() {
    let a = app();
    unsafe {
        InvalidateRect(a.main, null(), 0);
        let title = match a.tabs.get(a.active) {
            Some(t) if !t.is_home() => t.title(),
            _ => "bashtab",
        };
        SetWindowTextW(a.main, wide(title).as_ptr());
    }
}

unsafe fn make_font(size: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(
        -scale(size), 0, 0, 0, weight, 0, 0, 0,
        DEFAULT_CHARSET as _, OUT_DEFAULT_PRECIS as _, CLIP_DEFAULT_PRECIS as _,
        CLEARTYPE_QUALITY as _, (DEFAULT_PITCH | FF_DONTCARE) as _,
        wide(face).as_ptr(),
    )
}

pub(crate) fn update_fonts() {
    let a = app();
    unsafe {
        let f = &a.fonts;
        for h in [f.ui, f.bold, f.title, f.small, f.mono, f.icons] {
            if !h.is_null() {
                DeleteObject(h as _);
            }
        }
        a.fonts = Fonts {
            ui: make_font(12, 400, "Segoe UI"),
            bold: make_font(14, 600, "Segoe UI"),
            title: make_font(26, 600, "Segoe UI"),
            small: make_font(11, 400, "Segoe UI"),
            mono: make_font(11, 400, "Cascadia Mono"),
            icons: make_font(10, 400, a.icon_face),
        };
    }
}

pub(crate) unsafe fn fill(hdc: HDC, r: &RECT, color: u32) {
    let b = CreateSolidBrush(color);
    FillRect(hdc, r, b);
    DeleteObject(b as _);
}

/// Filled shape with no outline (or with `edge` outline when given).
unsafe fn shape(hdc: HDC, color: u32, edge: Option<u32>, draw: impl FnOnce(HDC)) {
    let brush = CreateSolidBrush(color);
    let pen = match edge {
        Some(c) => CreatePen(PS_SOLID, 1, c),
        None => null_mut(),
    };
    let old_brush = SelectObject(hdc, brush as _);
    let old_pen = SelectObject(hdc, if pen.is_null() { GetStockObject(NULL_PEN) } else { pen as _ });
    draw(hdc);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
    DeleteObject(brush as _);
    if !pen.is_null() {
        DeleteObject(pen as _);
    }
}

pub(crate) unsafe fn round_rect(hdc: HDC, r: &RECT, radius: i32, color: u32, edge: Option<u32>) {
    shape(hdc, color, edge, |dc| {
        RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
    });
}

pub(crate) unsafe fn dot(hdc: HDC, x: i32, cy: i32, size: i32, color: u32) {
    shape(hdc, color, None, |dc| {
        Ellipse(dc, x, cy - size / 2, x + size + 1, cy + size / 2 + 1);
    });
}

/// Join Hangul stored as separate letters (ㄱ+ㅗ+ㅇ), as names synced from a Mac
/// are; GDI would draw them side by side. For display only: the real path
/// keeps its letters.
fn join_hangul(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let (n, prev) = (c as u32, out.chars().last().map_or(0, |p| p as u32));
        let joined = match n {
            0x1161..=0x1175 if (0x1100..=0x1112).contains(&prev) => 0xAC00 + ((prev - 0x1100) * 21 + n - 0x1161) * 28,
            // a final consonant, after a syllable that has none yet
            0x11A8..=0x11C2 if (0xAC00..=0xD7A3).contains(&prev) && (prev - 0xAC00) % 28 == 0 => prev + n - 0x11A7,
            _ => 0,
        };
        match char::from_u32(joined).filter(|_| joined != 0) {
            Some(j) => {
                out.pop();
                out.push(j);
            }
            None => out.push(c),
        }
    }
    out
}

pub(crate) unsafe fn text(hdc: HDC, font: HFONT, s: &str, r: &RECT, color: u32, fmt: u32) {
    // an empty Vec's pointer is dangling; DrawTextW must not see it
    if s.is_empty() {
        return;
    }
    let w: Vec<u16> = join_hangul(s).encode_utf16().collect();
    let mut r = *r;
    let old = SelectObject(hdc, font as _);
    SetTextColor(hdc, color);
    DrawTextW(hdc, w.as_ptr() as _, w.len() as i32, &mut r, fmt);
    SelectObject(hdc, old);
}

pub(crate) const ONE_LINE: u32 = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;

pub(crate) fn profile_color(p: Option<&Profile>) -> u32 {
    match p {
        Some(Profile::GitBash) => C_ACCENT,
        Some(Profile::Wsl(_)) => C_WSL,
        Some(Profile::Ssh(_)) => C_SSH,
        None => C_FAINT,
    }
}

unsafe fn paint_bar(dc: HDC, rc: &RECT) {
    let a = app();
    let bh = bar_h();
    fill(dc, &RECT { left: 0, top: 0, right: rc.right, bottom: bh }, C_BAR);
    let radius = scale(16);
    let s = strip();

    // the dragged tab is drawn last, under the cursor
    let dragged = a.drag.as_ref().filter(|d| d.moving && d.idx < a.tabs.len()).map(|d| d.idx);
    let order = (0..a.tabs.len()).filter(|&i| Some(i) != dragged).chain(dragged);
    for i in order {
        let t = &a.tabs[i];
        let r = drawn_tab_rect(i);
        let saved = SaveDC(dc);
        if let Some((left, right)) = s.view_of(i) {
            IntersectClipRect(dc, left, 0, right, bh);
        }
        let active = i == a.active;
        let hovered = a.hover == Hit::Tab(i) || a.hover == Hit::Close(i);
        if active && r.bottom < bh {
            // in an upper row, with other tabs below it
            let p = RECT { left: r.left + scale(2), right: r.right - scale(2), top: r.top + scale(2), bottom: r.bottom - scale(1) };
            round_rect(dc, &p, scale(12), C_ACTIVE, Some(C_SEP));
        } else if active {
            // rounded top corners; the bottom runs into the body below
            round_rect(dc, &RECT { bottom: r.bottom + radius, ..r }, radius, C_ACTIVE, None);
        } else if hovered {
            let h = RECT { left: r.left + scale(2), right: r.right - scale(2), top: r.top + scale(2), bottom: r.bottom - scale(4) };
            round_rect(dc, &h, scale(12), C_HOVER, None);
        } else if a.active != i + 1 {
            fill(dc, &RECT { left: r.right - 1, top: r.top + scale(9), bottom: r.bottom - scale(9), ..r }, C_SEP);
        }
        let cr = close_rect(&r);
        if a.hover == Hit::Close(i) {
            round_rect(dc, &cr, scale(6), C_CLOSE_HOVER, None);
        }
        let title = if t.is_home() || !t.hwnd().is_null() { t.title() } else { "시작 중…" };
        let title = if t.panes.len() > 1 { format!("{title} (+{})", t.panes.len() - 1) } else { title.to_string() };
        let cy = (r.top + r.bottom) / 2;
        let dx = r.left + scale(12);
        dot(dc, dx, cy, scale(6), profile_color(t.profile()));
        let tr = RECT { left: dx + scale(14), right: cr.left - scale(4), ..r };
        let color = if active { C_TEXT } else { C_DIM };
        text(dc, a.fonts.ui, &title, &tr, color, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        let (icon, icon_color) = if t.pinned { ("\u{E840}", C_DIM) } else { ("\u{E8BB}", color) };
        text(dc, a.fonts.icons, icon, &cr, icon_color, DT_CENTER | ONE_LINE);
        RestoreDC(dc, saved);
    }
    for (r, h, more) in tab_arrows().into_iter().flatten() {
        if a.hover == h && more {
            let b = RECT { top: r.top + scale(4), bottom: r.bottom - scale(4), ..r };
            round_rect(dc, &b, scale(8), C_HOVER, None);
        }
        let g = if h == Hit::TabsLeft { "\u{E76B}" } else { "\u{E76C}" };
        text(dc, a.fonts.icons, g, &r, if more { C_TEXT } else { C_SEP }, DT_CENTER | ONE_LINE);
    }

    let pr = plus_rect();
    if a.hover == Hit::Plus {
        round_rect(dc, &pr, scale(8), C_HOVER, None);
    }
    text(dc, a.fonts.icons, "\u{E710}", &pr, C_TEXT, DT_CENTER | ONE_LINE);
    let mr = menu_rect();
    if a.hover == Hit::Menu {
        round_rect(dc, &mr, scale(8), C_HOVER, None);
    }
    text(dc, a.fonts.icons, "\u{E70D}", &mr, C_DIM, DT_CENTER | ONE_LINE);

    let cb = cmds_btn_rect();
    if a.hover == Hit::Cmds || a.cmds_open {
        round_rect(dc, &cb, scale(8), C_HOVER, None);
    }
    text(dc, a.fonts.icons, "\u{E756}", &cb, if a.cmds_open { C_TEXT } else { C_DIM }, DT_CENTER | ONE_LINE);
    let sb = split_btn_rect();
    let split = a.tabs.get(a.active).map_or(0, |t| t.panes.len());
    if a.hover == Hit::Split || split > 1 {
        round_rect(dc, &sb, scale(8), C_HOVER, None);
    }
    text(dc, a.fonts.icons, "\u{E8A9}", &sb, if split > 1 { C_TEXT } else { C_DIM }, DT_CENTER | ONE_LINE);

    // caption buttons
    let glyph = if a.focused { C_TEXT } else { C_FAINT };
    let max_glyph = if is_maximized() { "\u{E923}" } else { "\u{E922}" };
    for (n, h, g) in [(0, Hit::Min, "\u{E921}"), (1, Hit::Max, max_glyph), (2, Hit::CloseWin, "\u{E8BB}")] {
        let r = caption_rect(n);
        let hovered = a.hover == h;
        if hovered {
            fill(dc, &r, if h == Hit::CloseWin { C_CAPTION_CLOSE } else { C_HOVER });
        }
        let c = if hovered && h == Hit::CloseWin { rgb(255, 255, 255) } else { glyph };
        text(dc, a.fonts.icons, g, &r, c, DT_CENTER | ONE_LINE);
    }
}

/// Thin scroll position marker at `x`, beside a list shown in `view`.
pub(crate) unsafe fn paint_thumb(dc: HDC, view: &RECT, x: i32, scroll: i32, total: i32) {
    if let Some((top, h)) = scroll_thumb(scroll, total, view.bottom - view.top, scale(24)) {
        let r = RECT { left: x, top: view.top + top, right: x + scale(4), bottom: view.top + top + h };
        round_rect(dc, &r, scale(4), C_FAINT, None);
    }
}

pub(crate) unsafe fn section(dc: HDC, label: &str, x: i32, y: i32, w: i32) {
    let a = app();
    text(dc, a.fonts.small, label, &RECT { left: x, top: y, right: x + w, bottom: y + scale(20) }, C_DIM, DT_LEFT | ONE_LINE);
}

pub(crate) unsafe fn paint(hwnd: HWND) {
    let a = app();
    let mut ps: PAINTSTRUCT = zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let rc = client_rect();
    let bh = bar_h();

    // whole client, double-buffered; WS_CLIPCHILDREN keeps the mintty window intact
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, rc.right.max(1), rc.bottom.max(1));
    let old_bmp = SelectObject(mem, bmp as _);
    SetBkMode(mem, TRANSPARENT as _);

    paint_bar(mem, &rc);
    let body = RECT { left: 0, top: bh, right: rc.right, bottom: body_bottom() };
    if a.status_bar {
        paint_status(mem, &status_rect());
    }
    match a.tabs.get(a.active) {
        // the home page can be taller than the window: keep it between the bars
        Some(t) if t.is_home() => {
            let saved = SaveDC(mem);
            IntersectClipRect(mem, body.left, body.top, body.right, body.bottom);
            match t.list {
                Some((Page::Repos, _)) => repos_view::paint(mem, &body),
                Some((Page::GitHub, _)) => github_view::paint(mem, &body),
                Some((Page::Ssh, _)) => ssh_view::paint(mem, &body),
                Some((Page::Rdp, _)) => rdp_view::paint(mem, &body),
                None => paint_home(mem, &body),
            }
            RestoreDC(mem, saved);
        }
        Some(t) => {
            fill(mem, &body, C_TERM_BG);
            let rects = pane_rects(t, &term_area(), pane_gap());
            if t.panes.len() > 1 {
                // gaps between panes, the focused one outlined
                fill(mem, &term_area(), C_BAR);
                let g = pane_gap() / 2;
                if let Some(r) = rects.get(t.focus) {
                    let ring = RECT { left: r.left - g, top: r.top - g, right: r.right + g, bottom: r.bottom + g };
                    fill(mem, &ring, C_ACCENT);
                }
            }
            for (p, r) in t.panes.iter().zip(&rects) {
                if p.hwnd.is_null() {
                    fill(mem, r, C_TERM_BG);
                    let msg = format!("{} 시작 중…", p.profile.label());
                    text(mem, a.fonts.ui, &msg, r, C_DIM, DT_CENTER | ONE_LINE);
                }
            }
            if cmds_visible() {
                paint_cmds(mem);
            }
        }
        None => fill(mem, &body, C_TERM_BG),
    }

    BitBlt(hdc, 0, 0, rc.right, rc.bottom, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as _);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_hangul_from_a_mac() {
        let apart = "\u{1100}\u{1169}\u{11BC}\u{1107}\u{116E}\u{110C}\u{1161}\u{1105}\u{116D}";
        assert_eq!(join_hangul(apart), "공부자료");
        for same in ["공부자료 abc", "ㄱㅏ", "\u{1161}", ""] {
            assert_eq!(join_hangul(same), same);
        }
    }
}
