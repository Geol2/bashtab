//! The home page: cards, folders and the font row.

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;

use crate::app::*;
use crate::convert_ui::*;
use crate::folders::*;
use crate::github_view;
use crate::layout::*;
use crate::list_page;
use crate::paint::*;
use crate::rdp_view;
use crate::repos_view;
use crate::settings::*;
use crate::server_form::{self, Kind};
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
        HomeItem::FontPick => font_menu(),
        HomeItem::FontSmaller => change_font_size(-1),
        HomeItem::FontBigger => change_font_size(1),
        HomeItem::Convert(t) => pick_images(t),
        HomeItem::ReposOpen => repos_view::open(),
        HomeItem::ListClose => list_page::show(None),
        HomeItem::SshOpen => ssh_view::open(),
        HomeItem::SshAdd => server_form::show(Kind::Ssh),
        HomeItem::SshEdit => ssh_view::edit_config(),
        HomeItem::Ssh(i) => ssh_view::connect(slot, i),
        HomeItem::RdpOpen => rdp_view::open(),
        HomeItem::RdpAdd => server_form::show(Kind::Rdp),
        HomeItem::RdpEdit => rdp_view::edit_list(),
        HomeItem::Rdp(i) => rdp_view::connect(i),
        HomeItem::ReposScan => repos_view::scan(),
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

/// The home tab, scrolled when it is taller than the window.
pub(crate) unsafe fn paint_home(dc: HDC, body: &RECT) {
    let a = app();
    let Some(t) = a.tabs.get_mut(a.active) else { return };
    let view = body.bottom - body.top;
    let mut total = paint_page(dc, body, t.home_scroll);
    // The height is known only now. Past the end (the window grew, a folder
    // was removed, the wheel went too far): paint again from the last position.
    let scroll = clamp_scroll(t.home_scroll, total, view);
    if scroll != t.home_scroll {
        t.home_scroll = scroll;
        total = paint_page(dc, body, scroll);
    }
    paint_thumb(dc, body, body.right - scale(10), scroll, total);
}

/// Profile cards, favorite folders and a shortcut cheat sheet, moved up by
/// `scroll`. Clickable areas are recorded in `home_items` for hit testing.
/// Returns the height of the whole page.
unsafe fn paint_page(dc: HDC, body: &RECT, scroll: i32) -> i32 {
    let a = app();
    a.home_items.clear();
    fill(dc, body, C_ACTIVE);

    let colw = (body.right - body.left - scale(64)).min(scale(760));
    let x0 = (body.left + body.right - colw) / 2;
    let x1 = x0 + colw;
    let mut y = body.top + scale(40) - scroll;

    text(dc, a.fonts.title, "bashtab", &RECT { left: x0, top: y, right: x1, bottom: y + scale(40) }, C_TEXT, DT_LEFT | ONE_LINE);
    let r = RECT { left: x1 - scale(72), top: y + scale(8), right: x1, bottom: y + scale(34) };
    let hovered = a.hover == Hit::Home(a.home_items.len());
    if hovered {
        round_rect(dc, &r, scale(8), C_HOVER, None);
    }
    text(dc, a.fonts.ui, VERSION, &r, if hovered { C_TEXT } else { C_DIM }, DT_CENTER | ONE_LINE);
    a.home_items.push((r, HomeItem::Version));
    if let Some((label, ready)) = update::button() {
        let b = RECT { left: r.left - scale(204), right: r.left - scale(8), ..r };
        let hovered = ready && a.hover == Hit::Home(a.home_items.len());
        round_rect(dc, &b, scale(8), if hovered { C_CARD_HOVER } else { C_CARD }, Some(if ready { C_ACCENT } else { C_CARD_EDGE }));
        text(dc, a.fonts.ui, &label, &b, if ready { C_TEXT } else { C_DIM }, DT_CENTER | ONE_LINE);
        if ready {
            a.home_items.push((b, HomeItem::Update));
        }
    }
    y += scale(40);
    let sub = "새 탭에서 열 셸이나 폴더를 고르세요.";
    text(dc, a.fonts.ui, sub, &RECT { left: x0, top: y, right: x1, bottom: y + scale(22) }, C_DIM, DT_LEFT | ONE_LINE);
    y += scale(42);

    // profiles
    section(dc, "셸", x0, y, colw);
    y += scale(26);
    let mut profiles = vec![Profile::GitBash];
    profiles.extend(a.distros.iter().cloned().map(Profile::Wsl));
    let (cw, ch, gap) = (scale(236), scale(64), scale(12));
    let per_row = ((colw + gap) / (cw + gap)).max(1);
    // card `i` of a section whose cards start at `y`, and the height of `n` cards
    let card = |i: usize, y: i32| {
        let (left, top) = (x0 + i as i32 % per_row * (cw + gap), y + i as i32 / per_row * (ch + gap));
        RECT { left, top, right: left + cw, bottom: top + ch }
    };
    let rows_h = |n: usize| (n as i32 + per_row - 1) / per_row * (ch + gap);
    for (i, p) in profiles.iter().enumerate() {
        let r = card(i, y);
        let (left, top) = (r.left, r.top);
        let hovered = a.hover == Hit::Home(a.home_items.len());
        round_rect(dc, &r, scale(12), if hovered { C_CARD_HOVER } else { C_CARD }, Some(C_CARD_EDGE));
        let cy1 = top + scale(22);
        dot(dc, left + scale(16), cy1, scale(8), profile_color(Some(p)));
        let name = RECT { left: left + scale(32), top: cy1 - scale(11), right: r.right - scale(12), bottom: cy1 + scale(11) };
        text(dc, a.fonts.bold, p.label(), &name, C_TEXT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        let (desc, keys) = match p {
            Profile::GitBash => ("Git for Windows · MINGW64", "Ctrl+Shift+T"),
            Profile::Wsl(_) if i == 1 => ("WSL · 기본 배포판", "Ctrl+Shift+L"),
            _ => ("WSL", ""),
        };
        let line2 = RECT { left: left + scale(32), top: top + scale(34), right: r.right - scale(12), bottom: top + scale(54) };
        text(dc, a.fonts.small, desc, &line2, C_DIM, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        text(dc, a.fonts.mono, keys, &name, C_FAINT, DT_RIGHT | ONE_LINE);
        a.home_items.push((r, HomeItem::Profile(p.clone())));
    }
    y += rows_h(profiles.len()) + scale(14);

    // the tools, a section for each kind
    let converting = |tool: Tool, desc: &str| match a.converting {
        Some(t) if t == tool && t == Tool::Jpg => "바꾸는 중…".to_string(),
        Some(t) if t == tool => "만드는 중…".to_string(),
        _ => desc.to_string(),
    };
    let tools = [
        ("접속", vec![
            ("\u{E968}", "SSH 접속", ssh_view::card_text(), HomeItem::SshOpen),
            ("\u{E8AF}", "원격 데스크톱", rdp_view::card_text(), HomeItem::RdpOpen),
        ]),
        ("Git", vec![
            ("\u{E8B7}", "Git 저장소", repos_view::card_text(), HomeItem::ReposOpen),
            ("\u{E896}", "GitHub 저장소", "내 계정의 저장소를 골라 받기".into(), HomeItem::GitHubOpen),
        ]),
        ("이미지", vec![
            ("\u{EA90}", Tool::Pdf.title(), converting(Tool::Pdf, "JPG·PNG·WebP·HEIC 등을 PDF로"), HomeItem::Convert(Tool::Pdf)),
            ("\u{E8C8}", Tool::Tiff.title(), converting(Tool::Tiff, "여러 장을 TIFF 한 파일로"), HomeItem::Convert(Tool::Tiff)),
            ("\u{EB9F}", Tool::Jpg.title(), converting(Tool::Jpg, "이미지를 JPG로 (TIFF는 쪽마다)"), HomeItem::Convert(Tool::Jpg)),
        ]),
    ];
    for (label, cards) in tools {
        section(dc, label, x0, y, colw);
        y += scale(26);
        let n = cards.len();
        for (i, (glyph, title, desc, item)) in cards.into_iter().enumerate() {
            let r = card(i, y);
            let hovered = app().hover == Hit::Home(app().home_items.len());
            round_rect(dc, &r, scale(12), if hovered { C_CARD_HOVER } else { C_CARD }, Some(C_CARD_EDGE));
            let icon = RECT { left: r.left + scale(6), top: r.top + scale(12), right: r.left + scale(26), bottom: r.top + scale(32) };
            text(dc, a.fonts.icons, glyph, &icon, C_ACCENT, DT_CENTER | ONE_LINE);
            let name = RECT { left: r.left + scale(32), top: r.top + scale(11), right: r.right - scale(12), bottom: r.top + scale(33) };
            text(dc, a.fonts.bold, title, &name, C_TEXT, DT_LEFT | ONE_LINE);
            let line2 = RECT { top: r.top + scale(34), bottom: r.top + scale(54), ..name };
            text(dc, a.fonts.small, &desc, &line2, C_DIM, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
            app().home_items.push((r, item));
        }
        y += rows_h(n) + scale(14);
    }
    y += scale(6);

    // favorite folders
    section(dc, "즐겨찾는 폴더", x0, y, colw);
    let add = RECT { left: x1 - scale(110), top: y - scale(4), right: x1, bottom: y + scale(24) };
    if a.hover == Hit::Home(a.home_items.len()) {
        round_rect(dc, &add, scale(8), C_HOVER, None);
    }
    text(dc, a.fonts.ui, "+ 폴더 추가", &add, C_TEXT, DT_CENTER | ONE_LINE);
    a.home_items.push((add, HomeItem::AddFav));
    y += scale(28);

    let row_h = scale(44);
    if a.favorites.is_empty() {
        let r = RECT { left: x0, top: y, right: x1, bottom: y + scale(56) };
        round_rect(dc, &r, scale(12), C_ACTIVE, Some(C_CARD_EDGE));
        let hint = "폴더를 여기로 끌어다 놓거나 '+ 폴더 추가'를 누르세요";
        text(dc, a.fonts.ui, hint, &r, C_FAINT, DT_CENTER | ONE_LINE);
        y += scale(56);
    } else {
        for (f, path) in a.favorites.iter().enumerate() {
            let r = RECT { left: x0, top: y, right: x1, bottom: y + row_h - scale(4) };
            let hovered = a.hover == Hit::Home(a.home_items.len());
            round_rect(dc, &r, scale(10), if hovered { C_CARD_HOVER } else { C_CARD }, Some(C_CARD_EDGE));
            let name = RECT { left: r.left + scale(16), right: r.left + scale(16) + scale(200), ..r };
            text(dc, a.fonts.bold, folder_name(path), &name, C_TEXT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
            let full = RECT { left: name.right + scale(12), right: r.right - scale(16), ..r };
            text(dc, a.fonts.small, path, &full, C_DIM, DT_LEFT | DT_PATH_ELLIPSIS | ONE_LINE);
            a.home_items.push((r, HomeItem::Fav(f)));
            y += row_h;
        }
        let hint = "클릭: Git Bash로 열기 · 우클릭: WSL로 열기 / 제거";
        text(dc, a.fonts.small, hint, &RECT { left: x0, top: y, right: x1, bottom: y + scale(20) }, C_FAINT, DT_LEFT | ONE_LINE);
        y += scale(20);
    }
    y += scale(28);

    // recent folders (cd'ed into in Git Bash tabs), two per row
    if !a.recent.is_empty() {
        section(dc, "최근 폴더", x0, y, colw);
        y += scale(26);
        let (gap, h) = (scale(12), scale(40));
        let w = (colw - gap) / 2;
        for (i, path) in a.recent.iter().enumerate() {
            let left = x0 + (i as i32 % 2) * (w + gap);
            let top = y + (i as i32 / 2) * (h + scale(4));
            let r = RECT { left, top, right: left + w, bottom: top + h };
            let hovered = a.hover == Hit::Home(a.home_items.len());
            round_rect(dc, &r, scale(10), if hovered { C_CARD_HOVER } else { C_CARD }, Some(C_CARD_EDGE));
            let name = RECT { left: r.left + scale(14), right: r.left + scale(14) + scale(120), ..r };
            text(dc, a.fonts.bold, folder_name(path), &name, C_TEXT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
            let full = RECT { left: name.right + scale(8), right: r.right - scale(14), ..r };
            text(dc, a.fonts.small, path, &full, C_DIM, DT_LEFT | DT_PATH_ELLIPSIS | ONE_LINE);
            a.home_items.push((r, HomeItem::Recent(i)));
        }
        y += ((a.recent.len() as i32 + 1) / 2) * (h + scale(4)) + scale(24);
    }

    // terminal font: name, preview in that font, size -/+ and a picker
    section(dc, "글꼴 (새 탭부터 적용)", x0, y, colw);
    y += scale(26);
    let r = RECT { left: x0, top: y, right: x1, bottom: y + scale(56) };
    round_rect(dc, &r, scale(12), C_CARD, Some(C_CARD_EDGE));
    let cy = (r.top + r.bottom) / 2;
    let btn = |left: i32, w: i32| RECT { left, top: cy - scale(15), right: left + w, bottom: cy + scale(15) };
    let pick = btn(r.right - scale(12) - scale(96), scale(96));
    let bigger = btn(pick.left - scale(10) - scale(32), scale(32));
    let smaller = btn(bigger.left - scale(4) - scale(32), scale(32));
    for (rect, item, label, font) in [
        (smaller, HomeItem::FontSmaller, "\u{E738}", a.fonts.icons),
        (bigger, HomeItem::FontBigger, "\u{E710}", a.fonts.icons),
        (pick, HomeItem::FontPick, "글꼴 변경", a.fonts.ui),
    ] {
        let hovered = a.hover == Hit::Home(a.home_items.len());
        round_rect(dc, &rect, scale(8), if hovered { C_CARD_HOVER } else { C_ACTIVE }, Some(C_CARD_EDGE));
        text(dc, font, label, &rect, C_TEXT, DT_CENTER | ONE_LINE);
        a.home_items.push((rect, item));
    }
    let name = if a.term_font.is_empty() { "mintty 기본 설정".to_string() } else { format!("{} · {}pt", a.term_font, a.term_size) };
    let name_r = RECT { left: r.left + scale(16), right: r.left + scale(16) + scale(190), ..r };
    text(dc, a.fonts.bold, &name, &name_r, C_TEXT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
    if !a.term_font.is_empty() {
        // preview at the size mintty will use (points -> pixels at this DPI)
        let px = a.term_size * a.dpi as i32 / 72;
        let preview = CreateFontW(
            -px, 0, 0, 0, 400, 0, 0, 0,
            DEFAULT_CHARSET as _, OUT_DEFAULT_PRECIS as _, CLIP_DEFAULT_PRECIS as _,
            CLEARTYPE_QUALITY as _, (FIXED_PITCH | FF_MODERN) as _,
            wide(&a.term_font).as_ptr(),
        );
        let pr = RECT { left: name_r.right + scale(8), right: smaller.left - scale(12), ..r };
        text(dc, preview, "user@PC MINGW64 ~/project (main) $ ls 한글", &pr, rgb(35, 209, 139), DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        DeleteObject(preview as _);
    }
    y += scale(56) + scale(28);

    // shortcuts
    section(dc, "단축키", x0, y, colw);
    y += scale(26);
    let keys = [
        ("Ctrl+Shift+T", "새 Git Bash 탭"),
        ("Ctrl+Shift+L", "새 WSL 탭"),
        ("Ctrl+Shift+W", "탭 닫기"),
        ("Ctrl+Tab", "다음 탭"),
        ("Ctrl+Shift+Tab", "이전 탭"),
        ("Alt+1~9", "N번째 탭"),
        ("Ctrl+Shift+C / V", "복사 / 붙여넣기"),
        ("+ / ▾", "새 탭 / 셸 고르기"),
    ];
    let half = colw / 2;
    for (k, (key, desc)) in keys.iter().enumerate() {
        let left = x0 + (k as i32 % 2) * half;
        let top = y + (k as i32 / 2) * scale(26);
        let kr = RECT { left, top, right: left + scale(140), bottom: top + scale(24) };
        text(dc, a.fonts.mono, key, &kr, C_TEXT, DT_LEFT | ONE_LINE);
        let dr = RECT { left: kr.right, right: left + half - scale(12), ..kr };
        text(dc, a.fonts.ui, desc, &dr, C_DIM, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
    }
    y += (keys.len() as i32 + 1) / 2 * scale(26) + scale(24);
    y + scroll - body.top
}
