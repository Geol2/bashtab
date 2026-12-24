//! The "GitHub 저장소" page: the user's repositories on GitHub. Those already
//! on this PC open with a click, the others are ticked and cloned in a tab.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::ptr::null;
use std::sync::Mutex;
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::folders::browse_folder;
use crate::github::{self, Fail, Remote};
use crate::list_page::*;
use crate::paint::*;
use crate::repos_view;
use crate::tabs::*;
use crate::win::*;

/// Posted by a worker thread that put something in MAIL.
pub(crate) const WM_GITHUB_DONE: u32 = WM_APP + 3;
enum Mail {
    List(Result<Vec<Remote>, Fail>),
    Renamed(Vec<(String, String)>),
}
static MAIL: Mutex<Vec<Mail>> = Mutex::new(Vec::new());
/// Opening the page asks GitHub again when the last answer is older.
const STALE_SECS: u64 = 300;
/// Most old names looked up in one go.
const MAX_LOOKUPS: usize = 30;
const LOOKUPS_AT_ONCE: usize = 6;
/// An environment variable holds at most 32767 characters.
const MAX_LIST_CHARS: usize = 30_000;

/// Repositories are kept by `Remote::key()`.
#[derive(Default)]
pub(crate) struct GitHub {
    list: Vec<Remote>, // arranged: groups are contiguous
    asking: bool,
    looking_up: bool,
    asked: Option<Instant>,
    fail: Option<Fail>,
    here: HashMap<String, usize>, // on this PC: index into App::repos.list
    renamed: HashMap<String, String>, // old name to new; empty when deleted
    picked: HashSet<String>,
    started: HashSet<String>, // cloning began, not seen on the disk yet
}

fn post(main: usize, mail: Mail) {
    MAIL.lock().unwrap().push(mail);
    unsafe { PostMessageW(main as HWND, WM_GITHUB_DONE, 0, 0) };
}

fn stale() -> bool {
    app().github.asked.is_none_or(|t| t.elapsed().as_secs() > STALE_SECS)
}

pub(crate) fn open() {
    show(Some(Page::GitHub));
    settle();
    repos_view::scan_if_stale();
    if stale() || app().github.fail.is_some() {
        fetch();
    }
}

/// The page came back into view, perhaps from the tab that signed in or cloned.
pub(crate) fn shown() {
    if !showing(Page::GitHub) {
        return;
    }
    if app().github.fail.is_some() {
        fetch();
    }
    if !app().github.started.is_empty() {
        repos_view::scan();
    }
}

/// "다시 조회": ask GitHub and search the PC.
pub(crate) fn reload() {
    let g = &mut app().github;
    g.started.clear();
    g.renamed.retain(|_, now| !now.is_empty()); // perhaps only the network failed
    fetch();
    repos_view::scan();
}

/// Ask GitHub on a worker thread; WM_GITHUB_DONE brings the answer.
fn fetch() {
    let a = app();
    if a.github.asking {
        return;
    }
    a.github.asking = true;
    refresh();
    let main = a.main as usize;
    std::thread::spawn(move || {
        let env = current_env();
        let list = github::find_gh(&env).ok_or(Fail::NoGh).and_then(|gh| github::list(&gh, &env));
        post(main, Mail::List(list));
    });
}

pub(crate) fn done() {
    let mail = std::mem::take(&mut *MAIL.lock().unwrap());
    let g = &mut app().github;
    for m in mail {
        match m {
            Mail::List(Ok(list)) => {
                g.asking = false;
                g.asked = Some(Instant::now());
                g.fail = None;
                g.list = list;
            }
            Mail::List(Err(fail)) => {
                g.asking = false;
                if fail == Fail::Login {
                    // signed out, or about to be someone else
                    g.list.clear();
                }
                g.fail = Some(fail);
            }
            Mail::Renamed(names) => {
                g.looking_up = false;
                g.renamed.extend(names);
            }
        }
    }
    settle();
}

/// Match GitHub's list with the folders on this PC, after either changed.
pub(crate) fn settle() {
    let a = app();
    let g = &mut a.github;
    g.here = github::on_this_pc(&a.repos.list, &g.renamed);
    let missing: HashSet<String> = g.list.iter().map(Remote::key).filter(|k| !g.here.contains_key(k)).collect();
    g.picked.retain(|k| missing.contains(k));
    g.started.retain(|k| missing.contains(k));
    // the cards may have changed: a click that began on the old ones must not land
    a.hover = Hit::None;
    a.pressed = Hit::None;
    refresh();

    let mut unknown = github::unknown_names(&a.repos.list, &g.list, &g.renamed);
    unknown.truncate(MAX_LOOKUPS);
    if g.looking_up || unknown.is_empty() {
        return;
    }
    g.looking_up = true;
    let main = a.main as usize;
    std::thread::spawn(move || {
        let env = current_env();
        let gh = github::find_gh(&env);
        let now = |old: &str| gh.as_ref().and_then(|gh| github::current_name(gh, &env, old)).unwrap_or_default();
        let mut names = Vec::new();
        for some in unknown.chunks(LOOKUPS_AT_ONCE) {
            let new: Vec<String> = std::thread::scope(|s| {
                let asked: Vec<_> = some.iter().map(|old| s.spawn(|| now(old))).collect();
                asked.into_iter().map(|t| t.join().unwrap_or_default()).collect()
            });
            names.extend(some.iter().cloned().zip(new));
        }
        post(main, Mail::Renamed(names));
    });
}

pub(crate) fn toggle(i: usize) {
    let g = &mut app().github;
    let Some(key) = g.list.get(i).map(Remote::key) else { return };
    if !g.picked.remove(&key) {
        g.picked.insert(key);
    }
    refresh();
}

/// Tick everything that is not on this PC, or nothing if all of it is ticked.
pub(crate) fn toggle_all() {
    let g = &mut app().github;
    let missing: HashSet<String> = g.list.iter().map(Remote::key).filter(|k| !g.here.contains_key(k)).collect();
    g.picked = if g.picked == missing { HashSet::new() } else { missing };
    refresh();
}

/// Clone what is ticked, one after the other, in a new tab.
pub(crate) fn clone_picked() {
    let start = github::usual_folder(&app().repos.list).unwrap_or_else(|| PathBuf::from(&app().home));
    let Some(dir) = browse_folder("저장소를 받을 폴더를 고르세요", Some(&start)) else { return };
    let g = &app().github; // may have changed while the folder picker was open
    let names: Vec<&str> = g.list.iter().filter(|r| g.picked.contains(&r.key())).map(|r| r.full.as_str()).collect();
    if names.is_empty() {
        return;
    }
    let job = format!("clone {}", names.join(" "));
    if job.len() > MAX_LIST_CHARS {
        message_box("한 번에 받기에는 너무 많아요. 나눠서 받아 주세요.");
        return;
    }
    if run_in_tab(&job, Some(&dir)) {
        let g = &mut app().github;
        g.started.extend(g.picked.drain());
    }
}

pub(crate) fn login() {
    run_in_tab("login", None);
}

/// Open a Git Bash tab in which github-tab.sh does `job` first.
fn run_in_tab(job: &str, dir: Option<&str>) -> bool {
    let Some(gh) = github::find_gh(&current_env()) else {
        app().github.fail = Some(Fail::NoGh);
        refresh();
        return false;
    };
    let gh = gh.to_string_lossy().replace('\\', "/");
    let script = app().github_script.clone();
    let env = [("BASHTAB_GITHUB", job), ("BASHTAB_GH", &gh), ("BASHTAB_GITHUB_SH", &script)];
    start_term_with(None, Profile::GitBash, dir, &env)
}

pub(crate) fn gh_site() {
    let url = wide("https://cli.github.com");
    unsafe { ShellExecuteW(app().main, wide("open").as_ptr(), url.as_ptr(), null(), null(), SW_SHOWNORMAL) };
}

pub(crate) unsafe fn paint(dc: HDC, body: &RECT) {
    let a = app();
    let g = &a.github;
    let title = if g.list.is_empty() { "GitHub 저장소".to_string() } else { format!("GitHub 저장소 {}", g.list.len()) };
    let picked_kb = g.list.iter().filter(|r| g.picked.contains(&r.key())).map(|r| r.kb).sum();
    let mut hint = match g.picked.len() {
        0 => "없는 것은 클릭해서 고른 뒤 '받기' · 이 PC에 있는 것은 클릭하면 Git Bash로 열려요".to_string(),
        n => format!("{n}개 선택 · 약 {}", github::size_text(picked_kb)),
    };
    // until then, some that are here may not have been recognized
    let unsettled = g.asking || g.looking_up || a.repos.scanning;
    let again = if unsettled { ("조회 중…", None) } else { ("다시 조회", Some(HomeItem::GitHubReload)) };
    let get = format!("{}개 받기", g.picked.len());
    let mut buttons = vec![again];
    let missing = g.list.iter().filter(|r| !g.here.contains_key(&r.key())).count();
    if missing > 0 {
        buttons.insert(0, (if g.picked.len() == missing { "선택 해제" } else { "모두 선택" }, (!unsettled).then_some(HomeItem::GitHubAll)));
        buttons.push(if g.picked.is_empty() { ("받기", None) } else { (&get, Some(HomeItem::GitHubClone)) });
    }
    let problem = match &g.fail {
        Some(Fail::NoGh) => {
            buttons.insert(0, ("gh 설치 안내", Some(HomeItem::GhSite)));
            Some("GitHub CLI(gh)가 필요해요. 설치하고 로그인한 뒤 '다시 조회'를 눌러 주세요".to_string())
        }
        Some(Fail::Login) => {
            buttons.insert(0, ("GitHub 로그인", Some(HomeItem::GitHubLogin)));
            Some("GitHub에 로그인하지 않았어요. 'GitHub 로그인'을 눌러 주세요".to_string())
        }
        Some(Fail::Other(e)) => Some(format!("목록을 가져오지 못했어요: {e}")),
        None => None,
    };
    if let (Some(p), false) = (&problem, g.list.is_empty()) {
        hint = p.clone(); // over the list from before
    }
    let f = paint_frame(dc, body, &title, &hint, &buttons);
    if g.list.is_empty() {
        let msg = match &problem {
            _ if g.asking => "GitHub에서 목록을 가져오고 있어요…",
            Some(p) => p,
            None => "GitHub에 저장소가 없어요",
        };
        f.paint_empty(dc, msg);
        return;
    }
    let (head_h, gap) = (scale(28), scale(14));
    let total = github::groups(&g.list).map(|v| head_h + rows_h(v.len()) + gap).sum();
    f.paint_list(dc, total, |mut y| {
        let mut index = 0;
        for v in github::groups(&g.list) {
            let have = v.iter().filter(|r| g.here.contains_key(&r.key())).count();
            section(dc, &format!("{} · {} (이 PC에 {have})", v[0].owner(), v.len()), f.left, y, f.width);
            y += head_h;
            for (i, r) in v.iter().enumerate() {
                let key = r.key();
                if let Some((n, repo)) = g.here.get(&key).and_then(|&n| Some((n, a.repos.list.get(n)?))) {
                    f.paint_card(dc, y, i, r.name(), "이 PC에 있음", &repo.path, HomeItem::Repo(n));
                } else {
                    let tick = Some(g.picked.contains(&key));
                    let note = if g.started.contains(&key) { "받기 시작함" } else { "" };
                    f.paint_tick_card(dc, y, i, tick, r.name(), note, &facts(r), HomeItem::GitHub(index));
                }
                index += 1;
            }
            y += rows_h(v.len()) + gap;
        }
    });
}

/// Second line of a card: "비공개 · 포크 · 12MB · 2026-12-24".
fn facts(r: &Remote) -> String {
    let mut v = vec![if r.private { "비공개" } else { "공개" }.to_string()];
    if r.fork {
        v.push("포크".into());
    }
    if r.archived {
        v.push("보관됨".into());
    }
    v.push(github::size_text(r.kb));
    v.push(if r.pushed.is_empty() { "비어 있음".into() } else { r.pushed.clone() });
    v.join(" · ")
}
