//! The home tab's "Git 저장소" page: the list `repos` found, grouped by
//! owner and scrolled with the wheel.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::layout::*;
use crate::paint::*;
use crate::repos::{self, Repo};

/// Posted by the scan thread once SCANNED holds its result.
pub const WM_REPOS_DONE: u32 = WM_APP + 2;
static SCANNED: Mutex<Option<Vec<Repo>>> = Mutex::new(None);
/// Opening the page looks for repositories again when the last search is older.
const STALE_SECS: u64 = 300;

#[derive(Default)]
pub struct Repos {
    pub list: Vec<Repo>, // arranged: groups are contiguous
    scanning: bool,
    scanned: Option<Instant>,
}

fn cache_file() -> PathBuf {
    app().data_dir.join("repos.txt")
}

pub fn load() {
    app().repos.list = repos::load(&cache_file());
}

/// Second line of the card on the home page.
pub fn card_text() -> String {
    match app().repos.list.len() {
        0 => "이 PC의 git 폴더를 찾아 모아 보기".into(),
        n => format!("이 PC의 git 폴더 {n}개 모아 보기"),
    }
}

/// Show the page in the active home tab, on top of a fresh search if needed.
pub fn open() {
    let a = app();
    if let Some(t) = a.tabs.get_mut(a.active).filter(|t| t.is_home()) {
        t.repos = Some(0);
    }
    if a.repos.scanned.is_none_or(|t| t.elapsed().as_secs() > STALE_SECS) {
        scan();
    }
    a.hover = Hit::None;
    refresh();
}

pub fn close() {
    let a = app();
    if let Some(t) = a.tabs.get_mut(a.active) {
        t.repos = None;
    }
    a.hover = Hit::None;
    refresh();
}

/// Search the drives on a worker thread; WM_REPOS_DONE brings the result.
pub fn scan() {
    let a = app();
    if a.repos.scanning {
        return;
    }
    a.repos.scanning = true;
    refresh();
    let (main, home) = (a.main as usize, PathBuf::from(&a.home));
    std::thread::spawn(move || {
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) };
        let list = repos::scan(&home);
        *SCANNED.lock().unwrap() = Some(list);
        unsafe { PostMessageW(main as HWND, WM_REPOS_DONE, 0, 0) };
    });
}

pub fn scan_done() {
    let a = app();
    a.repos.scanning = false;
    let Some(list) = SCANNED.lock().unwrap().take() else { return };
    a.repos.scanned = Some(Instant::now());
    if list != a.repos.list {
        repos::save(&cache_file(), &list);
        a.repos.list = list;
        // the rows moved: a click that began on the old list must not land
        a.hover = Hit::None;
        a.pressed = Hit::None;
    }
    refresh();
}

/// Mouse wheel over the page; false if it isn't showing.
pub fn wheel(delta: i32) -> bool {
    let a = app();
    let Some(y) = a.tabs.get_mut(a.active).and_then(|t| t.repos.as_mut()) else { return false };
    *y = (*y - wheel_px(&mut a.wheel_rest, delta, scale(104))).max(0); // painting stops it at the end
    a.hover = Hit::None;
    refresh();
    true
}

/// Paint the page. Like `paint_home`, records what can be clicked.
pub unsafe fn paint(dc: HDC, body: &RECT) {
    let a = app();
    a.home_items.clear();
    fill(dc, body, C_ACTIVE);
    let colw = (body.right - body.left - scale(64)).min(scale(760));
    let x0 = (body.left + body.right - colw) / 2;
    let x1 = x0 + colw;

    // header, stays put while the list scrolls
    let mut y = body.top + scale(24);
    let button = |r: RECT, label: &str, item: HomeItem| {
        let a = app();
        if a.hover == Hit::Home(a.home_items.len()) {
            round_rect(dc, &r, scale(8), C_HOVER, None);
        }
        text(dc, a.fonts.ui, label, &r, C_TEXT, DT_CENTER | ONE_LINE);
        a.home_items.push((r, item));
    };
    button(RECT { left: x0, top: y, right: x0 + scale(64), bottom: y + scale(28) }, "‹ 홈", HomeItem::ReposClose);
    let again = RECT { left: x1 - scale(96), top: y, right: x1, bottom: y + scale(28) };
    if a.repos.scanning {
        text(dc, a.fonts.ui, "찾는 중…", &again, C_DIM, DT_RIGHT | ONE_LINE);
    } else {
        button(again, "다시 찾기", HomeItem::ReposScan);
    }
    y += scale(34);
    let title = RECT { left: x0, top: y, right: x1, bottom: y + scale(40) };
    let count = a.repos.list.len();
    let label = if count == 0 { "Git 저장소".to_string() } else { format!("Git 저장소 {count}") };
    text(dc, a.fonts.title, &label, &title, C_TEXT, DT_LEFT | ONE_LINE);
    y += scale(42);
    let hint = "클릭: Git Bash로 열기 · 우클릭: WSL로 열기 / 즐겨찾기에 추가";
    text(dc, a.fonts.small, hint, &RECT { left: x0, top: y, right: x1, bottom: y + scale(20) }, C_FAINT, DT_LEFT | ONE_LINE);
    y += scale(28);

    let area = RECT { top: y, ..*body };
    if a.repos.list.is_empty() {
        let msg = if a.repos.scanning { "이 PC에서 git 저장소를 찾고 있어요…" } else { "찾은 git 저장소가 없어요" };
        text(dc, a.fonts.ui, msg, &RECT { bottom: y + scale(80), ..area }, C_DIM, DT_CENTER | ONE_LINE);
        return;
    }

    // rows of two; `scroll` is kept inside the list now that its height is known
    let (gap, row_h, head_h) = (scale(12), scale(52), scale(28));
    let groups: Vec<&[Repo]> = repos::groups(&a.repos.list).collect();
    let total: i32 = groups.iter().map(|g| head_h + (g.len() as i32 + 1) / 2 * row_h + scale(14)).sum();
    let view = (area.bottom - area.top).max(0);
    let Some(scroll) = a.tabs.get_mut(a.active).and_then(|t| t.repos.as_mut()) else { return };
    *scroll = clamp_scroll(*scroll, total, view);
    let scroll = *scroll;

    let saved = SaveDC(dc);
    IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
    y -= scroll;
    let w = (colw - gap) / 2;
    let mut index = 0;
    for g in groups {
        let owner = if g[0].owner.is_empty() { "원격 저장소 없음" } else { &g[0].owner };
        section(dc, &format!("{owner} · {}", g.len()), x0, y, colw);
        y += head_h;
        for (i, repo) in g.iter().enumerate() {
            let left = x0 + (i as i32 % 2) * (w + gap);
            let top = y + (i as i32 / 2) * row_h;
            let r = RECT { left, top, right: left + w, bottom: top + row_h - scale(6) };
            // only the part inside the list area can be seen and clicked
            let seen = RECT { top: r.top.max(area.top), bottom: r.bottom.min(area.bottom), ..r };
            if seen.top < seen.bottom {
                paint_repo(dc, &r, repo);
                a.home_items.push((seen, HomeItem::Repo(index)));
            }
            index += 1;
        }
        y += (g.len() as i32 + 1) / 2 * row_h + scale(14);
    }
    RestoreDC(dc, saved);

    paint_thumb(dc, &area, x1 + scale(12), scroll, total);
}

unsafe fn paint_repo(dc: HDC, r: &RECT, repo: &Repo) {
    let a = app();
    let hovered = a.hover == Hit::Home(a.home_items.len());
    round_rect(dc, r, scale(10), if hovered { C_CARD_HOVER } else { C_CARD }, Some(C_CARD_EDGE));
    let line1 = RECT { left: r.left + scale(14), top: r.top + scale(4), right: r.right - scale(14), bottom: r.top + scale(25) };
    let split = line1.right - scale(110);
    text(dc, a.fonts.bold, repos::name(&repo.path), &RECT { right: split - scale(8), ..line1 }, C_TEXT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
    text(dc, a.fonts.mono, &repo.branch, &RECT { left: split, ..line1 }, C_DIM, DT_RIGHT | DT_END_ELLIPSIS | ONE_LINE);
    let line2 = RECT { top: r.top + scale(24), bottom: r.bottom - scale(4), ..line1 };
    text(dc, a.fonts.small, &repo.path, &line2, C_FAINT, DT_LEFT | DT_PATH_ELLIPSIS | ONE_LINE);
}
