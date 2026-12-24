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
use crate::github_view;
use crate::list_page::*;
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
    pub(crate) scanning: bool,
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

/// Show the page, on top of a fresh search if needed.
pub fn open() {
    show(Some(Page::Repos));
    scan_if_stale();
}

pub fn scan_if_stale() {
    if app().repos.scanned.is_none_or(|t| t.elapsed().as_secs() > STALE_SECS) {
        scan();
    }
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
        github_view::settle();
    }
    refresh();
}

pub unsafe fn paint(dc: HDC, body: &RECT) {
    let a = app();
    let n = a.repos.list.len();
    let title = if n == 0 { "Git 저장소".to_string() } else { format!("Git 저장소 {n}") };
    let hint = "클릭: Git Bash로 열기 · 우클릭: WSL로 열기 / 즐겨찾기에 추가";
    let again = if a.repos.scanning { ("찾는 중…", None) } else { ("다시 찾기", Some(HomeItem::ReposScan)) };
    let github = ("GitHub 저장소", Some(HomeItem::GitHubOpen));
    let f = paint_frame(dc, body, &title, hint, &[github, again]);
    if n == 0 {
        f.paint_empty(dc, if a.repos.scanning { "이 PC에서 git 저장소를 찾고 있어요…" } else { "찾은 git 저장소가 없어요" });
        return;
    }
    let (head_h, gap) = (scale(28), scale(14));
    let total = repos::groups(&a.repos.list).map(|g| head_h + rows_h(g.len()) + gap).sum();
    f.paint_list(dc, total, |mut y| {
        let mut index = 0;
        for g in repos::groups(&a.repos.list) {
            let owner = if g[0].owner.is_empty() { "원격 저장소 없음" } else { &g[0].owner };
            section(dc, &format!("{owner} · {}", g.len()), f.left, y, f.width);
            y += head_h;
            for (i, repo) in g.iter().enumerate() {
                f.paint_card(dc, y, i, repos::name(&repo.path), &repo.branch, &repo.path, HomeItem::Repo(index));
                index += 1;
            }
            y += rows_h(g.len()) + gap;
        }
    });
}
