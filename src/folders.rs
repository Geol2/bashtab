//! Favorite and recent folders, and the folder picker.

use std::mem::zeroed;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Com::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::diff_view;
use crate::menu::*;
use crate::paint::*;
use crate::repos;
use crate::tabs::*;
use crate::win::*;

fn favorites_file() -> PathBuf {
    app().data_dir.join("favorites.txt")
}

pub(crate) fn load_favorites() -> Vec<String> {
    std::fs::read_to_string(favorites_file())
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

fn save_favorites() {
    let _ = std::fs::write(favorites_file(), app().favorites.join("\n"));
}

pub(crate) fn add_favorite(path: &str) {
    let a = app();
    let path = path.trim_end_matches(['\\', '/']).to_string();
    let path = if path.ends_with(':') { format!("{path}\\") } else { path };
    if Path::new(&path).is_dir() && !a.favorites.iter().any(|f| f.eq_ignore_ascii_case(&path)) {
        a.favorites.push(path);
        save_favorites();
        refresh();
    }
}

const MAX_RECENT: usize = 4;

fn recent_file() -> PathBuf {
    app().data_dir.join("recent.txt")
}

/// Log that fast-rc.sh appends to (one MSYS path per `cd`).
pub(crate) fn recent_log() -> PathBuf {
    app().data_dir.join("recent.log")
}

pub(crate) fn load_recent() -> Vec<String> {
    std::fs::read_to_string(recent_file())
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

fn save_recent() {
    let _ = std::fs::write(recent_file(), app().recent.join("\n"));
}

/// MSYS path (/d/work, /usr/bin, //host/share) to a Windows path.
pub(crate) fn msys_to_windows(p: &str) -> String {
    let b = p.as_bytes();
    if b.len() >= 2 && b[0] == b'/' && b[1].is_ascii_alphabetic() && (b.len() == 2 || b[2] == b'/') {
        let rest = p[2..].trim_start_matches('/').replace('/', "\\");
        return format!("{}:\\{rest}", (b[1] as char).to_ascii_uppercase());
    }
    if p.starts_with("//") {
        return p.replace('/', "\\");
    }
    // other absolute paths live under the Git install (…\usr\bin\mintty.exe)
    let root = Path::new(&app().mintty).ancestors().nth(3).map(|r| r.to_string_lossy().into_owned()).unwrap_or_default();
    format!("{root}{}", p.replace('/', "\\"))
}

/// Fold the folders bash logged since last time into the recent list.
pub(crate) fn update_recent() {
    let a = app();
    let log = recent_log();
    let Ok(text) = std::fs::read_to_string(&log) else { return };
    let _ = std::fs::remove_file(&log);
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let path = msys_to_windows(line);
        if path.eq_ignore_ascii_case(&a.home) || !Path::new(&path).is_dir() {
            continue;
        }
        a.recent.retain(|r| !r.eq_ignore_ascii_case(&path));
        a.recent.insert(0, path);
    }
    a.recent.truncate(MAX_RECENT);
    save_recent();
}

/// Look up what branch each recent folder is on, for its tile. Only on this
/// PC's own drives: asking a network drive that is gone takes seconds.
pub(crate) fn read_branches() {
    let a = app();
    let local = a.recent.iter().filter(|p| repos::on_fixed_drive(p));
    a.branches = local.filter_map(|p| Some((p.clone(), repos::branch_at(Path::new(p))?))).collect();
}

pub(crate) fn pick_folder() {
    if let Some(dir) = browse_folder("즐겨찾기에 추가할 폴더를 고르세요", None) {
        add_favorite(&dir);
    }
}

/// The folder picker, starting at `initial` if given; None on cancel.
pub(crate) fn browse_folder(title: &str, initial: Option<&Path>) -> Option<String> {
    /// Selects the folder in `data` (a NUL-terminated UTF-16 path) once the
    /// dialog is up.
    unsafe extern "system" fn start_at(hwnd: HWND, msg: u32, _: LPARAM, data: LPARAM) -> i32 {
        if msg == BFFM_INITIALIZED && data != 0 {
            SendMessageW(hwnd, BFFM_SETSELECTIONW, 1, data);
        }
        0
    }
    unsafe {
        let mut name = [0u16; 260];
        let title = wide(title);
        let start = initial.map(|p| wide(&p.to_string_lossy()));
        let bi = BROWSEINFOW {
            hwndOwner: app().main,
            pszDisplayName: name.as_mut_ptr(),
            lpszTitle: title.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            lpfn: Some(start_at),
            lParam: start.as_ref().map_or(0, |s| s.as_ptr() as LPARAM),
            ..zeroed()
        };
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr()) != 0;
        CoTaskMemFree(pidl as _);
        let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
        (ok && end > 0).then(|| String::from_utf16_lossy(&buf[..end]))
    }
}

pub(crate) fn folder_name(path: &str) -> &str {
    let t = path.trim_end_matches(['\\', '/']);
    match t.rfind(['\\', '/']) {
        Some(i) if i + 1 < t.len() => &t[i + 1..],
        _ => path,
    }
}

/// Right-click menu on a favorite folder, a recent one or a repository.
pub(crate) fn folder_menu(item: HomeItem) {
    let a = app();
    let path = match item {
        HomeItem::Fav(f) => a.favorites.get(f).cloned(),
        HomeItem::Recent(r) => a.recent.get(r).cloned(),
        HomeItem::Repo(r) => a.repos.list.get(r).map(|r| r.path.clone()),
        _ => None,
    };
    let Some(path) = path else { return };
    let mut items = vec![(MENU_GIT, "Git Bash에서 열기".to_string())];
    wsl_menu_items(&mut items, "에서 열기", "");
    items.push((0, String::new()));
    items.push((MENU_DIFF, "변경 내용 보기 (git)".into()));
    let terms: Vec<_> = a.tabs.iter().enumerate().filter(|(_, t)| !t.hwnd().is_null() && !t.profile().is_some_and(Profile::is_remote)).collect();
    if !terms.is_empty() {
        items.push((0, String::new()));
    }
    for (i, t) in terms {
        items.push((MENU_GO_TAB + i, format!("열린 탭에서 이동: {}", t.title())));
    }
    items.push((0, String::new()));
    if a.favorites.iter().any(|f| f.eq_ignore_ascii_case(&path)) {
        if !matches!(item, HomeItem::Recent(_)) {
            items.push((MENU_REMOVE, "즐겨찾기에서 제거".into()));
        }
    } else {
        items.push((MENU_ADD_FAV, "즐겨찾기에 추가".into()));
    }
    if let HomeItem::Recent(_) = item {
        items.push((MENU_REMOVE, "최근 목록에서 제거".into()));
    } else if items.last().is_some_and(|(id, _)| *id == 0) {
        items.pop();
    }
    let cmd = unsafe {
        let mut pt: POINT = zeroed();
        GetCursorPos(&mut pt);
        popup(&items, pt)
    };
    let slot = Some(a.active);
    match cmd {
        MENU_GIT => start_term(slot, Profile::GitBash, Some(&path)),
        MENU_DIFF => diff_view::open(&path, a.active),
        MENU_ADD_FAV => add_favorite(&path),
        MENU_REMOVE => {
            match item {
                HomeItem::Recent(r) => {
                    a.recent.remove(r);
                    save_recent();
                }
                _ => {
                    a.favorites.retain(|f| !f.eq_ignore_ascii_case(&path));
                    save_favorites();
                }
            }
            refresh();
        }
        c if c >= MENU_GO_TAB => {
            cd_in_tab(c - MENU_GO_TAB, &path);
            activate(c - MENU_GO_TAB);
        }
        c if c >= MENU_WSL => {
            if let Some(d) = a.distros.get(c - MENU_WSL).cloned() {
                start_term(slot, Profile::Wsl(d), Some(&path));
            }
        }
        _ => {}
    }
}

/// `path` cut to about `max` characters by dropping the middle.
pub(crate) fn short_path(path: &str, max: usize) -> String {
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= max {
        return path.to_string();
    }
    let head: String = chars[..max / 3].iter().collect();
    let tail: String = chars[chars.len() - (max - max / 3 - 1)..].iter().collect();
    format!("{head}…{tail}")
}

/// Folders offered by the tab menu's "move to": recent first, then favorites.
pub(crate) fn jump_folders() -> Vec<String> {
    let a = app();
    update_recent();
    let mut out = a.recent.clone();
    for f in &a.favorites {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(f)) {
            out.push(f.clone());
        }
    }
    out
}
