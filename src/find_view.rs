//! The search box at the top of the command panel, and what it finds.
//! Clicking a result only types it: Enter stays with the user.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{EM_SETCUEBANNER, EM_SETLIMITTEXT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::commands::*;
use crate::find::{self, Recipe};
use crate::layout::*;
use crate::paint::*;
use crate::tabs::*;
use crate::win::*;

#[derive(Default)]
pub(crate) struct Find {
    edit: Option<HWND>,
    pub(crate) query: String,
    scroll: i32,
    height: i32, // of all results
    pub(crate) rows: Vec<(RECT, &'static Recipe)>, // rebuilt on every paint of the results
}

/// Is the panel showing results instead of the frequent commands?
pub(crate) fn searching() -> bool {
    !app().find.query.trim().is_empty()
}

pub(crate) fn shell() -> Option<&'static Profile> {
    let a = app();
    a.tabs.get(a.active).and_then(Tab::profile)
}

fn box_rect() -> RECT {
    let p = cmds_panel();
    RECT { left: p.left + scale(10), top: p.top + scale(10), right: p.right - scale(10), bottom: p.top + scale(40) }
}

/// The × that empties the box.
pub(crate) fn clear_rect() -> RECT {
    let b = box_rect();
    RECT { left: b.right - scale(28), ..b }
}

pub(crate) fn create() {
    let a = app();
    unsafe {
        let style = WS_CHILD | WS_CLIPSIBLINGS | ES_AUTOHSCROLL as u32;
        let h = CreateWindowExW(0, wide("EDIT").as_ptr(), null(), style, 0, 0, 0, 0, a.main, null_mut(), GetModuleHandleW(null()), null());
        if h.is_null() {
            return;
        }
        SendMessageW(h, EM_SETCUEBANNER, 1, wide("하고 싶은 일 찾기 (예: 큰 파일)").as_ptr() as LPARAM);
        SendMessageW(h, EM_SETLIMITTEXT, 100, 0);
        a.find.edit = Some(h);
    }
    set_font();
}

pub(crate) fn set_font() {
    let a = app();
    if let Some(h) = a.find.edit {
        unsafe { SendMessageW(h, WM_SETFONT, a.fonts.ui as WPARAM, 1) };
    }
}

/// Put the box in its place in the panel, or hide it along with the panel.
pub(crate) fn place() {
    let Some(h) = app().find.edit else { return };
    unsafe {
        if !cmds_visible() {
            let focused = GetFocus() == h;
            ShowWindow(h, SW_HIDE);
            if focused {
                focus_active();
            }
            return;
        }
        let b = box_rect();
        let (left, high) = (b.left + scale(30), scale(18));
        let top = (b.top + b.bottom - high) / 2;
        SetWindowPos(h, null_mut(), left, top, (clear_rect().left - left).max(0), high, SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

/// WM_COMMAND from the box; false if it came from elsewhere.
pub(crate) fn command(from: HWND, code: u32) -> bool {
    let a = app();
    if a.find.edit != Some(from) {
        return false;
    }
    if code == EN_CHANGE {
        let mut buf = [0u16; 128];
        let n = unsafe { GetWindowTextW(from, buf.as_mut_ptr(), buf.len() as i32) };
        a.find.query = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
        a.find.scroll = 0;
        a.find.rows.clear(); // until painted again there is nothing to click
        a.hover = Hit::None;
        refresh();
    }
    true
}

/// Empty the box and go back to the terminal.
pub(crate) fn clear() {
    if let Some(h) = app().find.edit {
        unsafe { SetWindowTextW(h, wide("").as_ptr()) }; // sends EN_CHANGE
    }
    focus_active();
}

/// Enter (first result) and Esc in the box; true if `msg` was one of those.
pub(crate) fn handles(msg: &MSG) -> bool {
    let a = app();
    if a.find.edit != Some(msg.hwnd) || msg.message != WM_KEYDOWN {
        return false;
    }
    match msg.wParam as u16 {
        VK_RETURN => {
            if let Some(r) = shell().and_then(|p| find::search(&a.find.query, p).first().copied()) {
                insert(r);
            }
        }
        VK_ESCAPE => clear(),
        _ => return false,
    }
    true
}

pub(crate) fn insert(r: &Recipe) {
    let Some(cmd) = shell().and_then(|p| r.command(p)) else { return };
    type_in_tab(app().active, &find::keys(cmd), false);
    focus_active();
}

pub(crate) fn click(i: usize) {
    if let Some(&(_, r)) = app().find.rows.get(i) {
        insert(r);
    }
}

pub(crate) fn wheel(px: i32) {
    let f = &mut app().find;
    let l = cmds_list();
    f.scroll = clamp_scroll(f.scroll - px, f.height, l.bottom - l.top);
    f.rows.clear();
}

/// Background and text of the box.
pub(crate) unsafe fn color(dc: HDC) -> LRESULT {
    SetTextColor(dc, C_TEXT);
    SetBkColor(dc, C_CARD);
    SetDCBrushColor(dc, C_CARD);
    GetStockObject(DC_BRUSH) as LRESULT
}

/// The frame around the edit control, with its icons.
pub(crate) unsafe fn paint_box(dc: HDC) {
    let a = app();
    let b = box_rect();
    round_rect(dc, &b, scale(8), C_CARD, Some(C_SEP));
    text(dc, a.fonts.icons_mid, "\u{E721}", &RECT { right: b.left + scale(30), ..b }, C_DIM, DT_CENTER | ONE_LINE);
    if !a.find.query.is_empty() {
        let c = if a.hover == Hit::FindClear { C_TEXT } else { C_DIM };
        text(dc, a.fonts.icons, "\u{E8BB}", &clear_rect(), c, DT_CENTER | ONE_LINE);
    }
}

const WRAP: u32 = DT_LEFT | DT_WORDBREAK | DT_NOPREFIX;

/// Height of `s` wrapped to the width of `r`.
unsafe fn wrapped_h(dc: HDC, font: HFONT, s: &str, w: i32) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let s = wide(s);
    let mut r = RECT { left: 0, top: 0, right: w, bottom: 0 };
    let old = SelectObject(dc, font as _);
    DrawTextW(dc, s.as_ptr(), -1, &mut r, WRAP | DT_CALCRECT);
    SelectObject(dc, old);
    r.bottom
}

/// A recipe with its texts measured for the width of the panel.
pub(crate) struct Card {
    pub(crate) recipe: &'static Recipe,
    lines: [(HFONT, String, u32, i32); 4], // font, text, color, height
    pub(crate) h: i32,
}

const CARD_PAD: i32 = 12;
const LINE_GAP: i32 = 3;

impl Card {
    /// `w` is the width of the whole card.
    pub(crate) unsafe fn new(dc: HDC, recipe: &'static Recipe, shell: &Profile, w: i32) -> Card {
        let f = &app().fonts;
        let caution = if recipe.caution.is_empty() { String::new() } else { format!("주의: {}", recipe.caution) };
        // name, command, what it does, what to look out for
        let lines = [
            (f.ui, recipe.name.to_string(), C_TEXT),
            (f.mono, recipe.command(shell).unwrap_or_default().to_string(), C_SOFT),
            (f.small, recipe.help.to_string(), C_DIM),
            (f.small, caution, C_ACCENT),
        ]
        .map(|(font, s, color)| {
            let h = wrapped_h(dc, font, &s, w - 2 * scale(CARD_PAD));
            (font, s, color, h)
        });
        let h = 2 * scale(8) + lines.iter().filter(|l| l.3 > 0).map(|l| l.3 + scale(LINE_GAP)).sum::<i32>() - scale(LINE_GAP);
        Card { recipe, lines, h }
    }

    pub(crate) unsafe fn paint(&self, dc: HDC, r: &RECT, hovered: bool) {
        round_rect(dc, r, scale(8), if hovered { C_CARD_HOVER } else { C_CARD }, Some(C_CARD_EDGE));
        let mut y = r.top + scale(8);
        for (font, s, color, h) in self.lines.iter().filter(|l| l.3 > 0) {
            text(dc, *font, s, &RECT { left: r.left + scale(CARD_PAD), top: y, right: r.right - scale(CARD_PAD), bottom: y + h }, *color, WRAP);
            y += h + scale(LINE_GAP);
        }
    }
}

/// The results, in place of the frequent commands.
pub(crate) unsafe fn paint_results(dc: HDC) {
    let a = app();
    let p = cmds_panel();
    let Some(shell) = shell() else { return };
    let found = find::search(&a.find.query, shell);
    let head = RECT { left: p.left + scale(14), top: p.top + scale(48), right: p.right - scale(10), bottom: p.top + scale(74) };
    let list = cmds_list();
    a.find.rows.clear();
    if found.is_empty() {
        a.find.height = 0;
        let msg = if matches!(shell, Profile::Sftp(_)) {
            "SFTP 탭에서는 쓸 수 없어요.\nSSH로 접속한 탭에서 찾아 주세요"
        } else {
            "맞는 명령을 못 찾았어요.\n다른 말로 적어 보세요"
        };
        let r = RECT { left: p.left + scale(10), top: list.top + scale(10), right: p.right - scale(10), bottom: list.top + scale(90) };
        text(dc, a.fonts.small, msg, &r, C_DIM, DT_CENTER | DT_WORDBREAK | DT_NOPREFIX);
        return;
    }
    text(dc, a.fonts.small, "클릭하면 입력만 돼요. 실행은 Enter", &head, C_DIM, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);

    let saved = SaveDC(dc);
    IntersectClipRect(dc, list.left, list.top, list.right, list.bottom);
    let (left, right) = (p.left + scale(10), p.right - scale(10));
    let cards: Vec<_> = found.into_iter().map(|r| Card::new(dc, r, shell, right - left)).collect();
    a.find.height = cards.iter().map(|c| c.h + scale(6)).sum::<i32>() + scale(4);
    a.find.scroll = clamp_scroll(a.find.scroll, a.find.height, list.bottom - list.top);
    let mut top = list.top + scale(4) - a.find.scroll;
    for (i, c) in cards.into_iter().enumerate() {
        let r = RECT { left, top, right, bottom: top + c.h };
        a.find.rows.push((r, c.recipe));
        top += c.h + scale(6);
        if r.bottom > list.top && r.top < list.bottom {
            c.paint(dc, &r, a.hover == Hit::Found(i));
        }
    }
    RestoreDC(dc, saved);
    paint_thumb(dc, &list, p.right - scale(7), a.find.scroll, a.find.height);
}
