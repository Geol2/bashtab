//! Popup menus: shells, tabs and splitting.

use std::mem::zeroed;
use std::ptr::null;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::closing::close_panes;
use crate::folders::*;
use crate::layout::*;
use crate::paint::*;
use crate::rdp_view;
use crate::ssh_view;
use crate::settings::*;
use crate::tabs::*;
use crate::win::*;
use crate::wsl::*;

pub(crate) const MENU_GIT: usize = 1;
const MENU_HOME: usize = 2;
pub(crate) const MENU_REMOVE: usize = 3;
const MENU_RESTART: usize = 4;
const MENU_KILL: usize = 5;
const MENU_CLOSE: usize = 6;
pub(crate) const MENU_FONT_DEFAULT: usize = 7;
pub(crate) const MENU_ADD_FAV: usize = 8;
pub(crate) const MENU_RUN: usize = 9;
pub(crate) const MENU_TYPE: usize = 10;
pub(crate) const MENU_EDIT_CMDS: usize = 11;
const MENU_SPLIT1: usize = 12;
const MENU_SPLIT2: usize = 13;
const MENU_SPLIT4: usize = 14;
const MENU_PANE_ADD: usize = 15;
const MENU_PANE_CLOSE: usize = 16;
const MENU_PANE_EVEN: usize = 17;
const MENU_OPTIONS: usize = 18;
pub(crate) const MENU_CONVERT: usize = 19; // MENU_CONVERT + index into Tool::ALL
const MENU_PIN: usize = 30;
pub(crate) const MENU_FONT: usize = 1000; // MENU_FONT + font index
pub(crate) const MENU_WSL: usize = 100; // MENU_WSL + distro index
const MENU_GO: usize = 2000; // MENU_GO + index into jump_folders()
pub(crate) const MENU_GO_TAB: usize = 3000; // MENU_GO_TAB + tab index
const MENU_SSH: usize = 5000; // MENU_SSH + index into App::hosts
const MENU_RDP: usize = 6000; // MENU_RDP + index into App::desktops

/// Builds a popup menu, shows it at `pt` (screen) and returns the chosen id.
pub(crate) unsafe fn popup(items: &[(usize, String)], pt: POINT) -> usize {
    popup_checked(items, pt, 0)
}

/// Like `popup`, with a check mark on the item whose id is `checked`.
pub(crate) unsafe fn popup_checked(items: &[(usize, String)], pt: POINT, checked: usize) -> usize {
    let m = CreatePopupMenu();
    for (id, label) in items {
        if *id == 0 {
            AppendMenuW(m, MF_SEPARATOR, 0, null());
        } else {
            let flags = if *id == checked { MF_STRING | MF_CHECKED } else { MF_STRING };
            AppendMenuW(m, flags, *id, wide(label).as_ptr());
        }
    }
    let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN, pt.x, pt.y, 0, app().main, null());
    DestroyMenu(m);
    cmd as usize
}

pub(crate) fn wsl_menu_items(items: &mut Vec<(usize, String)>, suffix: &str, first_hint: &str) {
    let a = app();
    if !a.distros.is_empty() {
        items.push((0, String::new()));
    }
    for (i, d) in a.distros.iter().enumerate() {
        let hint = if i == 0 { first_hint } else { "" };
        items.push((MENU_WSL + i, format!("WSL: {d}{suffix}{hint}")));
    }
}

/// Profile picker shown under the ▾ button.
pub(crate) fn show_menu() {
    let a = app();
    a.distros = wsl_distros();
    let mut items = vec![(MENU_HOME, "새 탭 (홈)".to_string()), (0, String::new()), (MENU_GIT, "Git Bash\tCtrl+Shift+T".into())];
    wsl_menu_items(&mut items, "", "\tCtrl+Shift+L");
    ssh_view::reload();
    if !a.hosts.is_empty() {
        items.push((0, String::new()));
    }
    for (i, h) in a.hosts.iter().enumerate().take(20) {
        items.push((MENU_SSH + i, format!("SSH: {}\t{}", h.alias, h.address())));
    }
    rdp_view::reload();
    if !a.desktops.is_empty() {
        items.push((0, String::new()));
    }
    for (i, d) in a.desktops.iter().enumerate().take(20) {
        items.push((MENU_RDP + i, format!("원격 데스크톱: {}\t{}", d.name, d.address)));
    }
    items.push((0, String::new()));
    items.push((MENU_OPTIONS, "옵션…".into()));
    let r = menu_rect();
    let mut pt = POINT { x: r.left, y: r.bottom };
    let cmd = unsafe {
        ClientToScreen(a.main, &mut pt);
        popup(&items, pt)
    };
    match cmd {
        MENU_HOME => new_home_tab(),
        MENU_OPTIONS => show_options(),
        MENU_GIT => spawn_tab(Profile::GitBash),
        c if c >= MENU_RDP => rdp_view::connect(c - MENU_RDP),
        c if c >= MENU_SSH => ssh_view::connect(None, c - MENU_SSH),
        c if c >= MENU_WSL => {
            if let Some(d) = a.distros.get(c - MENU_WSL).cloned() {
                spawn_tab(Profile::Wsl(d));
            }
        }
        _ => {}
    }
}

/// Right-click menu on a tab.
pub(crate) fn tab_menu(i: usize) {
    let a = app();
    let Some(t) = a.tabs.get(i) else { return };
    let mut items = Vec::new();
    let remote = matches!(t.profile(), Some(Profile::Ssh(_))); // has other folders
    let folders = if remote || t.hwnd().is_null() { Vec::new() } else { jump_folders() };
    for (k, f) in folders.iter().enumerate() {
        items.push((MENU_GO + k, format!("이동: {}\t{}", folder_name(f), short_path(f, 48))));
    }
    if !folders.is_empty() {
        items.push((0, String::new()));
    }
    if !t.is_home() {
        split_menu_items(&mut items, t);
        items.push((0, String::new()));
        let which = if t.panes.len() > 1 { " (선택한 창)" } else { "" };
        items.push((MENU_RESTART, format!("다시 시작{which}")));
        items.push((MENU_KILL, format!("강제 종료{which} (실행 중인 프로그램 포함)")));
        items.push((0, String::new()));
    }
    items.push((MENU_PIN, if t.pinned { "탭 고정 풀기" } else { "탭 고정" }.into()));
    // the shortcut leaves pinned tabs alone
    items.push((MENU_CLOSE, if t.pinned { "탭 닫기" } else { "탭 닫기\tCtrl+Shift+W" }.into()));
    let cmd = unsafe {
        let mut pt: POINT = zeroed();
        GetCursorPos(&mut pt);
        popup(&items, pt)
    };
    match cmd {
        MENU_RESTART => restart_tab(i),
        MENU_KILL => {
            if let Some(t) = a.tabs.get_mut(i) {
                let j = t.focus.min(t.panes.len().saturating_sub(1));
                if let Some(p) = t.panes.get_mut(j) {
                    p.kill_tree();
                }
            }
        }
        MENU_CLOSE => close_tab(i),
        MENU_PIN => toggle_pin(i),
        c if split_cmd(i, c) => {}
        c if c >= MENU_GO => {
            if let Some(f) = folders.get(c - MENU_GO) {
                cd_in_tab(i, f);
                activate(i);
            }
        }
        _ => {}
    }
}

fn split_menu_items(items: &mut Vec<(usize, String)>, t: &Tab) {
    let n = t.panes.len();
    if n < MAX_PANES {
        items.push((MENU_PANE_ADD, format!("창 하나 추가 ({}개로)\tCtrl+Shift+D", n + 1)));
    }
    if n > 1 {
        items.push((MENU_PANE_CLOSE, format!("선택한 창 닫기 ({}개로)", n - 1)));
    }
    items.push((0, String::new()));
    for (id, count, label) in [
        (MENU_SPLIT1, 1, "화면 하나로"),
        (MENU_SPLIT2, 2, "화면 2개로 나누기 (좌우)"),
        (MENU_SPLIT4, 4, "화면 4개로 나누기 (2×2)"),
    ] {
        if count != n {
            items.push((id, label.to_string()));
        }
    }
    if n > 1 && (!t.xs.is_empty() || !t.ys.is_empty()) {
        items.push((MENU_PANE_EVEN, "창 크기 똑같이".into()));
    }
}

/// Run a pane-layout menu command on tab `i`; false if `cmd` isn't one.
fn split_cmd(i: usize, cmd: usize) -> bool {
    let a = app();
    let Some(t) = a.tabs.get_mut(i) else { return false };
    let n = t.panes.len();
    match cmd {
        MENU_SPLIT1 => split_tab(i, 1),
        MENU_SPLIT2 => split_tab(i, 2),
        MENU_SPLIT4 => split_tab(i, 4),
        MENU_PANE_ADD => split_tab(i, n + 1),
        MENU_PANE_CLOSE => {
            if n > 1 {
                let j = t.focus.min(n - 1);
                close_panes(&[t.panes[j].child.id()]);
            }
        }
        MENU_PANE_EVEN => {
            t.xs.clear();
            t.ys.clear();
            layout();
            refresh();
        }
        _ => return false,
    }
    true
}

/// Layout picker under the split button in the tab bar.
pub(crate) fn split_menu() {
    let a = app();
    let Some(t) = a.tabs.get(a.active).filter(|t| !t.is_home()) else { return };
    let mut items = Vec::new();
    split_menu_items(&mut items, t);
    let r = split_btn_rect();
    let mut pt = POINT { x: r.left, y: r.bottom };
    let cmd = unsafe {
        ClientToScreen(a.main, &mut pt);
        popup(&items, pt)
    };
    if !split_cmd(a.active, cmd) {
        focus_active();
    }
}
