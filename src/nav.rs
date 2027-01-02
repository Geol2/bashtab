//! The menu on the left of the home tab, and the page area beside it.

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;

use crate::app::*;
use crate::layout::*;
use crate::list_page::Page;
use crate::momentum;
use crate::paint::*;
use crate::smooth::*;
use crate::update;

const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));

/// In a narrow window the menu is a column of icons.
fn is_narrow() -> bool {
    client_rect().right < scale(720)
}

/// Where the page goes: `body` without the menu.
fn page_area(body: &RECT) -> RECT {
    RECT { left: body.left + scale(if is_narrow() { 56 } else { 216 }), ..*body }
}

/// Left edge and width of what is on a page, the same on all of them.
pub(crate) fn content(page: &RECT) -> (i32, i32) {
    let room = page.right - page.left;
    let width = (room - 2 * scale(if is_narrow() { 24 } else { 40 })).min(scale(960));
    (page.left + (room - width) / 2, width)
}

/// Distance from one entry to the next: closer together when all `n` of them
/// don't fit in `room`.
fn pitch(room: i32, n: i32, full: i32) -> i32 {
    full.min(room / n.max(1))
}

struct Entry {
    glyph: &'static str,
    label: &'static str,
    note: String,
    page: Option<Page>, // None: the home page itself, or no page at all
    item: HomeItem,
}

fn entries() -> Vec<Entry> {
    let a = app();
    let count = |n: usize| if n == 0 { String::new() } else { n.to_string() };
    let entry = |glyph, label, note, page, item| Entry { glyph, label, note, page, item };
    let working = |on: bool| if on { "작업 중…".to_string() } else { String::new() };
    let mut list = vec![
        entry("\u{E80F}", "홈", String::new(), None, HomeItem::HomeOpen),
        entry("\u{E968}", "SSH 접속", count(a.hosts.len()), Some(Page::Ssh), HomeItem::SshOpen),
        entry("\u{E8AF}", "원격 데스크톱", count(a.desktops.len()), Some(Page::Rdp), HomeItem::RdpOpen),
        entry("\u{E8B7}", "Git 저장소", count(a.repos.list.len()), Some(Page::Repos), HomeItem::ReposOpen),
        entry("\u{E896}", "GitHub 저장소", String::new(), Some(Page::GitHub), HomeItem::GitHubOpen),
        entry("\u{EB9F}", "이미지 변환", working(a.converting.is_some()), Some(Page::Images), HomeItem::ImagesOpen),
        entry("\u{E8D6}", "유튜브 음원", working(a.audio.busy()), Some(Page::Audio), HomeItem::AudioOpen),
    ];
    if a.hiware.is_some() {
        list.push(entry("\u{E8A7}", "HIWARE 열기", String::new(), None, HomeItem::Hiware));
    }
    list
}

/// Paint the menu and the empty page beside it. Its entries are the first in
/// `home_items`. Returns the page's area.
pub(crate) unsafe fn paint_nav(dc: HDC, body: &RECT) -> RECT {
    let a = app();
    let page = page_area(body);
    let radius = scale(16);
    fill(dc, body, C_FRAME);
    // only the corner beside the menu is round; the others are outside
    panel(dc, &RECT { right: page.right + radius, bottom: page.bottom + radius, ..page }, radius, C_SURFACE);

    let narrow = is_narrow();
    let update = update::button();
    let pad = scale(if narrow { 9 } else { 12 });
    let top = body.top + scale(8);
    let list = entries();
    let n = list.len() as i32 + 2 + update.is_some() as i32;
    let step = pitch(body.bottom - scale(12) - top, n, scale(40));
    let row = |top: i32| RECT { left: body.left + pad, top, right: page.left - pad, bottom: top + step - scale(2) };
    let label = |r: &RECT| RECT { left: r.left + scale(39), right: r.right - scale(12), ..*r };
    let icon = |r: &RECT, glyph: &str, color: u32| {
        let r = if narrow { *r } else { RECT { left: r.left + scale(12), right: r.left + scale(28), ..*r } };
        text(dc, app().fonts.icons_big, glyph, &r, color, DT_CENTER | ONE_LINE);
    };

    let current = a.tabs.get(a.active).and_then(|t| t.list).map(|(p, _)| p);
    for (i, e) in list.into_iter().enumerate() {
        let r = row(top + i as i32 * step);
        let on = e.page == current && !matches!(e.item, HomeItem::Hiware);
        let hovered = a.hover == Hit::Home(a.home_items.len());
        if on || hovered {
            panel(dc, &r, scale(9), if on { C_SELECTED } else { C_SURFACE });
        }
        let color = if on || hovered { C_TEXT } else { C_SOFT };
        icon(&r, e.glyph, if on { C_ACCENT } else { color });
        if !narrow {
            let l = label(&r);
            text(dc, if on { a.fonts.strong } else { a.fonts.body }, e.label, &l, color, DT_LEFT | ONE_LINE);
            text(dc, a.fonts.ui, &e.note, &l, C_SOFT, DT_RIGHT | ONE_LINE);
        }
        a.home_items.push((r, e.item));
    }

    // at the bottom: options, with the version; above it the account, and a
    // new version
    let last = body.bottom - scale(12) - step;
    let r = row(last);
    let version = RECT { left: r.right - scale(64), ..r };
    if !narrow {
        a.home_items.push((version, HomeItem::Version)); // on top of the options
    }
    let hovered = a.hover == Hit::Home(a.home_items.len());
    if hovered {
        panel(dc, &r, scale(9), C_SURFACE);
    }
    let color = if hovered { C_TEXT } else { C_SOFT };
    icon(&r, "\u{E713}", color);
    if !narrow {
        text(dc, a.fonts.body, "옵션", &label(&r), color, DT_LEFT | ONE_LINE);
        let hovered = a.hover == Hit::Home(a.home_items.len() - 1);
        text(dc, a.fonts.ui, VERSION, &label(&r), if hovered { C_TEXT } else { C_SOFT }, DT_RIGHT | ONE_LINE);
    }
    a.home_items.push((r, HomeItem::Options));

    let r = row(last - step);
    let hovered = a.hover == Hit::Home(a.home_items.len());
    if hovered {
        panel(dc, &r, scale(9), C_SURFACE);
    }
    let color = if hovered || momentum::signed_in() { C_TEXT } else { C_SOFT };
    icon(&r, "\u{E77B}", color);
    if !narrow {
        text(dc, a.fonts.body, &momentum::label(), &label(&r), color, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
    }
    a.home_items.push((r, HomeItem::Momentum));

    if let Some((text_, ready)) = update {
        let r = row(last - 2 * step);
        let hovered = ready && a.hover == Hit::Home(a.home_items.len());
        panel(dc, &r, scale(9), if hovered { C_TILE_HOVER } else { C_SELECTED });
        let color = if ready { C_ACCENT_HOVER } else { C_SOFT };
        if narrow {
            icon(&r, "\u{E896}", color);
        } else {
            let l = RECT { left: r.left + scale(8), right: r.right - scale(8), ..r };
            text(dc, a.fonts.ui, &text_, &l, color, DT_CENTER | DT_END_ELLIPSIS | ONE_LINE);
        }
        if ready {
            a.home_items.push((r, HomeItem::Update));
        }
    }
    page
}

/// What the icon under the mouse is, when the menu shows only icons. Painted
/// last, over the page.
pub(crate) unsafe fn paint_nav_tip(dc: HDC) {
    let a = app();
    let Hit::Home(i) = a.hover else { return };
    let Some((r, item)) = a.home_items.get(i).filter(|_| is_narrow()) else { return };
    let label = match item {
        HomeItem::Options => format!("옵션 · {VERSION}"),
        HomeItem::Momentum if momentum::signed_in() => format!("모멘텀 · {}", momentum::label()),
        HomeItem::Momentum => momentum::label(),
        HomeItem::Update => update::button().map(|(l, _)| l).unwrap_or_default(),
        _ => match entries().into_iter().nth(i) {
            Some(e) if e.note.is_empty() => e.label.into(),
            Some(e) => format!("{} · {}", e.label, e.note),
            None => return, // something on the page
        },
    };
    let left = r.right + scale(12);
    let cy = (r.top + r.bottom) / 2;
    let tip = RECT { left, top: cy - scale(15), right: left + text_w(dc, a.fonts.ui, &label) + scale(24), bottom: cy + scale(15) };
    panel(dc, &tip, scale(8), C_CLOSE_HOVER);
    text(dc, a.fonts.ui, &label, &tip, C_TEXT, DT_CENTER | ONE_LINE);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_move_closer_in_a_low_window() {
        assert_eq!(pitch(600, 7, 40), 40);
        assert_eq!(pitch(270, 8, 40), 33);
        assert_eq!(pitch(0, 0, 40), 0);
    }
}
