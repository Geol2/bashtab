//! The home page: shells, recent folders and favorite folders.

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;

use crate::app::*;
use crate::audio_view;
use crate::convert_ui::*;
use crate::diff_view;
use crate::folders::*;
use crate::github_view;
use crate::hiware;
use crate::images_view;
use crate::layout::*;
use crate::list_page;
use crate::momentum;
use crate::nav::*;
use crate::paint::*;
use crate::rdp_view;
use crate::repos_view;
use crate::settings::*;
use crate::server_form::{self, Kind};
use crate::smooth::*;
use crate::ssh_view;
use crate::tabs::*;
use crate::update;
use crate::win::*;

const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));

pub(crate) fn home_click(i: usize) {
    let a = app();
    let Some((_, item)) = a.home_items.get(i).cloned() else { return };
    let slot = Some(a.active);
    match item {
        HomeItem::Profile(p) => start_term(slot, p, None),
        HomeItem::Fav(f) => {
            if let Some(path) = a.favorites.get(f).cloned() {
                start_term(slot, Profile::GitBash, Some(&path));
            }
        }
        HomeItem::AddFav => pick_folder(),
        HomeItem::Recent(r) => {
            if let Some(path) = a.recent.get(r).cloned() {
                start_term(slot, Profile::GitBash, Some(&path));
            }
        }
        HomeItem::Version => open_url(&format!("https://github.com/Geol2/bashtab/releases/tag/{VERSION}")),
        HomeItem::Update => update::click(),
        HomeItem::Options => show_options(),
        HomeItem::Momentum => momentum::click(),
        HomeItem::ImagesOpen => images_view::open(),
        HomeItem::Convert(t) => pick_images(t),
        HomeItem::AudioOpen => audio_view::open(),
        HomeItem::Audio(f) => audio_view::pick(f),
        HomeItem::AudioStop => audio_view::stop(),
        HomeItem::ReposOpen => repos_view::open(),
        HomeItem::HomeOpen => list_page::show(None),
        HomeItem::SshOpen => ssh_view::open(),
        HomeItem::SshAdd => server_form::show(Kind::Ssh, &[]),
        HomeItem::SshEdit => ssh_view::edit_config(),
        HomeItem::Ssh(i) => ssh_view::connect(slot, i),
        HomeItem::RdpOpen => rdp_view::open(),
        HomeItem::RdpAdd => server_form::show(Kind::Rdp, &[]),
        HomeItem::RdpEdit => rdp_view::edit_list(),
        HomeItem::Rdp(i) => rdp_view::connect(i),
        HomeItem::Hiware => hiware::open(),
        HomeItem::ReposScan => repos_view::scan(),
        HomeItem::DiffAll => diff_view::select(None),
        HomeItem::DiffFile(i) => diff_view::select(Some(i)),
        HomeItem::DiffVcs(vcs) => diff_view::choose(vcs),
        HomeItem::DiffPrev => diff_view::jump(-1),
        HomeItem::DiffNext => diff_view::jump(1),
        HomeItem::DiffReload => diff_view::reload(),
        HomeItem::DiffNow => diff_view::show_log(false),
        HomeItem::DiffLog => diff_view::show_log(true),
        HomeItem::DiffCommit(i) => diff_view::select_commit(i),
        HomeItem::DiffMore => diff_view::more(),
        HomeItem::GitHubOpen => github_view::open(),
        HomeItem::GitHubReload => github_view::reload(),
        HomeItem::GitHub(i) => github_view::toggle(i),
        HomeItem::GitHubAll => github_view::toggle_all(),
        HomeItem::GitHubClone => github_view::clone_picked(),
        HomeItem::GitHubLogin => github_view::login(),
        HomeItem::GhSite => github_view::gh_site(),
        HomeItem::Repo(r) => {
            if let Some(path) = a.repos.list.get(r).map(|r| r.path.clone()) {
                start_term(slot, Profile::GitBash, Some(&path));
            }
        }
    }
}

/// Mouse wheel over the home page; false if it isn't showing.
pub(crate) fn wheel(delta: i32) -> bool {
    let a = app();
    let Some(t) = a.tabs.get_mut(a.active).filter(|t| t.is_home()) else { return false };
    t.home_scroll = (t.home_scroll - wheel_px(&mut a.wheel_rest, delta, scale(104))).max(0);
    a.hover = Hit::None;
    refresh();
    true
}

/// The home page, scrolled when it is taller than the window.
pub(crate) unsafe fn paint_home(dc: HDC, page: &RECT) {
    let a = app();
    let Some(t) = a.tabs.get_mut(a.active) else { return };
    let menu = a.home_items.len(); // painted before this page
    let view = page.bottom - page.top;
    let mut total = paint_page(dc, page, t.home_scroll);
    // The height is known only now. Past the end (the window grew, a folder
    // was removed, the wheel went too far): paint again from the last position.
    let scroll = clamp_scroll(t.home_scroll, total, view);
    if scroll != t.home_scroll {
        t.home_scroll = scroll;
        a.home_items.truncate(menu);
        fill(dc, &RECT { left: page.left + scale(16), ..*page }, C_SURFACE);
        total = paint_page(dc, page, scroll);
    }
    paint_thumb(dc, page, page.right - scale(10), scroll, total);
}

/// Where buttons this wide go between `x0` and `x1`: offset from `x0` and row.
fn flow(widths: &[i32], room: i32, gap: i32) -> Vec<(i32, i32)> {
    let (mut x, mut row) = (0, 0);
    widths
        .iter()
        .map(|w| {
            if x > 0 && x + w > room {
                (x, row) = (0, row + 1);
            }
            let at = (x, row);
            x += w + gap;
            at
        })
        .collect()
}

/// Shells, recent folders and favorite folders, moved up by `scroll`.
/// Clickable areas are added to `home_items` for hit testing. Returns the
/// height of the whole page.
unsafe fn paint_page(dc: HDC, page: &RECT, scroll: i32) -> i32 {
    let a = app();
    let (x0, width) = content(page);
    let x1 = x0 + width;
    let mut y = page.top + scale(30) - scroll;

    // a button for each shell, beside the title or below it
    let title = if a.recent.is_empty() { "시작하기" } else { "이어서 작업하기" };
    text(dc, a.fonts.title, title, &RECT { left: x0, top: y, right: x1, bottom: y + scale(40) }, C_TEXT, DT_LEFT | ONE_LINE);
    let mut shells = vec![(Profile::GitBash, "Ctrl+Shift+T")];
    shells.extend(a.distros.iter().enumerate().map(|(i, d)| (Profile::Wsl(d.clone()), if i == 0 { "Ctrl+Shift+L" } else { "" })));
    let gap = scale(8);
    let keys_w = |keys: &str| if keys.is_empty() { 0 } else { text_w(dc, a.fonts.mono, keys) + scale(10) };
    let widths: Vec<i32> = shells
        .iter()
        .map(|(p, keys)| (scale(32 + 14) + text_w(dc, a.fonts.strong, p.label()) + keys_w(keys)).min(width))
        .collect();
    let all = widths.iter().sum::<i32>() + gap * (widths.len() as i32 - 1);
    let mut left = x0;
    if text_w(dc, a.fonts.title, title) + scale(24) + all <= width {
        left = x1 - all;
    } else {
        y += scale(48);
    }
    let places = flow(&widths, x1 - left, gap);
    let rows = places.last().map_or(0, |p| p.1);
    for (((p, keys), w), (x, row)) in shells.into_iter().zip(&widths).zip(places) {
        let top = y + row * scale(48);
        let r = RECT { left: left + x, top, right: left + x + w, bottom: top + scale(40) };
        let hovered = a.hover == Hit::Home(a.home_items.len());
        panel(dc, &r, scale(9), if hovered { C_TILE_HOVER } else { C_TILE });
        dot(dc, r.left + scale(14), (r.top + r.bottom) / 2, scale(8), profile_color(Some(&p)));
        let inner = RECT { left: r.left + scale(32), right: r.right - scale(12), ..r };
        text(dc, a.fonts.mono, keys, &inner, C_SOFT, DT_RIGHT | ONE_LINE);
        let name = RECT { right: inner.right - keys_w(keys), ..inner };
        text(dc, a.fonts.strong, p.label(), &name, C_TEXT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        a.home_items.push((r, HomeItem::Profile(p)));
    }
    y += rows * scale(48) + scale(40 + 22);

    y = paint_recent(dc, x0, y, width) + scale(26);
    y = paint_favorites(dc, x0, y, width) + scale(24);
    y + scroll - page.top
}

/// A box that says what will be here.
unsafe fn paint_hint(dc: HDC, r: &RECT, hint: &str) {
    panel(dc, r, scale(14), C_TILE);
    let inner = RECT { left: r.left + scale(16), right: r.right - scale(16), ..*r };
    text(dc, app().fonts.ui, hint, &inner, C_SOFT, DT_CENTER | DT_END_ELLIPSIS | ONE_LINE);
}

/// Folders cd'ed into in Git Bash tabs, as tiles; the latest one stands out.
/// Returns where they end.
unsafe fn paint_recent(dc: HDC, x0: i32, y: i32, width: i32) -> i32 {
    let a = app();
    if a.recent.is_empty() {
        let r = RECT { left: x0, top: y, right: x0 + width, bottom: y + scale(72) };
        paint_hint(dc, &r, "Git Bash에서 cd로 옮겨 간 폴더가 여기에 모여요");
        return r.bottom;
    }
    let (gap, h) = (scale(12), scale(118));
    let cols = if width >= 2 * scale(240) + gap { 2 } else { 1 };
    let w = (width - (cols - 1) * gap) / cols;
    for (i, path) in a.recent.iter().enumerate() {
        let (left, top) = (x0 + i as i32 % cols * (w + gap), y + i as i32 / cols * (h + gap));
        let r = RECT { left, top, right: left + w, bottom: top + h };
        let hovered = a.hover == Hit::Home(a.home_items.len());
        let (bg, fg, soft) = match (i, hovered) {
            (0, false) => (C_ACCENT, C_ON_ACCENT, C_ON_ACCENT),
            (0, true) => (C_ACCENT_HOVER, C_ON_ACCENT, C_ON_ACCENT),
            (_, false) => (C_TILE, C_TEXT, C_SOFT),
            (_, true) => (C_TILE_HOVER, C_TEXT, C_SOFT),
        };
        panel(dc, &r, scale(14), bg);
        let line1 = RECT { left: r.left + scale(18), top: r.top + scale(16), right: r.right - scale(18), bottom: r.top + scale(40) };
        let mut name = line1;
        if let Some(branch) = a.branches.get(path) {
            let room = (line1.right - line1.left) * 3 / 5 - scale(18);
            let br = RECT { left: line1.right - text_w(dc, a.fonts.code, branch).min(room), ..line1 };
            text(dc, a.fonts.code, branch, &br, soft, DT_RIGHT | DT_END_ELLIPSIS | ONE_LINE);
            branch_mark(dc, br.left - scale(18), (br.top + br.bottom) / 2, scale(12), soft);
            name.right = br.left - scale(30);
        }
        text(dc, a.fonts.tile, folder_name(path), &name, fg, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        let line2 = RECT { top: r.bottom - scale(34), bottom: r.bottom - scale(14), ..line1 };
        text(dc, a.fonts.ui, path, &line2, soft, DT_LEFT | DT_PATH_ELLIPSIS | ONE_LINE);
        a.home_items.push((r, HomeItem::Recent(i)));
    }
    let rows = (a.recent.len() as i32 + cols - 1) / cols;
    y + rows * (h + gap) - gap
}

/// Returns where the list ends.
unsafe fn paint_favorites(dc: HDC, x0: i32, mut y: i32, width: i32) -> i32 {
    let a = app();
    let x1 = x0 + width;
    let head = RECT { left: x0, top: y, right: x1, bottom: y + scale(28) };
    text(dc, a.fonts.bold, "즐겨찾는 폴더", &head, C_TEXT, DT_LEFT | ONE_LINE);
    let add = RECT { left: x1 - scale(100), ..head };
    let hovered = a.hover == Hit::Home(a.home_items.len());
    if hovered {
        panel(dc, &add, scale(8), C_TILE_HOVER);
    }
    text(dc, a.fonts.ui, "+ 폴더 추가", &add, C_TEXT, DT_CENTER | ONE_LINE);
    a.home_items.push((add, HomeItem::AddFav));
    y += scale(38);

    if a.favorites.is_empty() {
        let r = RECT { left: x0, top: y, right: x1, bottom: y + scale(72) };
        paint_hint(dc, &r, "폴더를 여기로 끌어다 놓거나 '+ 폴더 추가'를 누르세요");
        return r.bottom;
    }
    let row_h = scale(44);
    for (f, path) in a.favorites.iter().enumerate() {
        let r = RECT { left: x0, top: y, right: x1, bottom: y + row_h };
        if f > 0 {
            fill(dc, &RECT { bottom: y + 1, ..r }, C_SELECTED);
        }
        if a.hover == Hit::Home(a.home_items.len()) {
            panel(dc, &r, scale(9), C_TILE);
        }
        let star = RECT { left: r.left + scale(8), right: r.left + scale(28), ..r };
        text(dc, a.fonts.icons_big, "\u{E734}", &star, C_STAR, DT_CENTER | ONE_LINE);
        let name = RECT { left: star.right + scale(10), right: star.right + scale(10) + (width / 3).min(scale(180)), ..r };
        text(dc, a.fonts.strong, folder_name(path), &name, C_TEXT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        let full = RECT { left: name.right + scale(12), right: r.right - scale(12), ..r };
        text(dc, a.fonts.ui, path, &full, C_SOFT, DT_LEFT | DT_PATH_ELLIPSIS | ONE_LINE);
        a.home_items.push((r, HomeItem::Fav(f)));
        y += row_h;
    }
    y += scale(8);
    let hint = "폴더를 클릭하면 Git Bash로 열고, 우클릭하면 WSL로 열거나 목록에서 뺄 수 있어요";
    text(dc, a.fonts.small, hint, &RECT { left: x0, top: y, right: x1, bottom: y + scale(20) }, C_SOFT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
    y + scale(20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_buttons_wrap() {
        assert_eq!(flow(&[180, 170], 400, 8), [(0, 0), (188, 0)]);
        assert_eq!(flow(&[180, 170, 90], 400, 8), [(0, 0), (188, 0), (0, 1)]);
        assert_eq!(flow(&[500, 90], 400, 8), [(0, 0), (0, 1)], "one too wide has a row of its own");
    }
}
