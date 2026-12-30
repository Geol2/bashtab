//! The panel of frequently used commands (commands.txt).

use std::mem::zeroed;
use std::path::PathBuf;
use std::process::Command;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::diff_view;
use crate::find_view;
use crate::layout::*;
use crate::menu::*;
use crate::paint::*;
use crate::settings::*;
use crate::tabs::*;

const DEFAULT_COMMANDS: &str = "\
# bashtab 자주 쓰는 명령: 한 줄에 하나씩 적어요.
# [이름] 명령  형식으로 이름을 붙일 수 있어요. 저장하면 바로 반영돼요.
[상태] git status
[최근 커밋] git log --oneline --graph -15
[브랜치] git branch -a
[당겨오기] git pull
";

fn commands_file() -> PathBuf {
    app().data_dir.join("commands.txt")
}

/// Reload commands.txt when it changed (checked from the poll timer).
pub(crate) fn load_commands() {
    let a = app();
    let path = commands_file();
    if !path.exists() {
        let _ = std::fs::write(&path, DEFAULT_COMMANDS);
    }
    let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    if mtime == a.cmds_mtime {
        return;
    }
    a.cmds_mtime = mtime;
    let bytes = std::fs::read(&path).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    a.cmds = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| match l.strip_prefix('[').and_then(|r| r.split_once(']')) {
            Some((name, cmd)) => (name.trim().to_string(), cmd.trim().to_string()),
            None => (l.to_string(), l.to_string()),
        })
        .filter(|(_, c)| !c.is_empty())
        .collect();
    refresh();
}

pub(crate) fn edit_commands() {
    let _ = Command::new("notepad.exe").arg(commands_file()).spawn();
}

pub(crate) fn toggle_commands() {
    let a = app();
    a.cmds_open = !a.cmds_open;
    save_settings();
    layout();
    refresh();
}

pub(crate) fn run_command(i: usize, run: bool) {
    let a = app();
    let Some((_, cmd)) = a.cmds.get(i).cloned() else { return };
    type_in_tab(a.active, &cmd, run);
    focus_active();
}

pub(crate) fn command_menu(i: usize) {
    let items = vec![
        (MENU_RUN, "실행".to_string()),
        (MENU_TYPE, "입력만 하기 (Enter 없이)".into()),
        (0, String::new()),
        (MENU_EDIT_CMDS, "목록 편집…".into()),
    ];
    let cmd = unsafe {
        let mut pt: POINT = zeroed();
        GetCursorPos(&mut pt);
        popup(&items, pt)
    };
    match cmd {
        MENU_RUN => run_command(i, true),
        MENU_TYPE => run_command(i, false),
        MENU_EDIT_CMDS => edit_commands(),
        _ => focus_active(),
    }
}

pub(crate) fn cmds_visible() -> bool {
    let a = app();
    a.cmds_open && a.tabs.get(a.active).is_some_and(|t| !t.is_home())
}

/// The command panel on the right of terminal tabs.
pub(crate) fn cmds_panel() -> RECT {
    let rc = client_rect();
    let w = scale(240).min(rc.right / 2);
    RECT { left: rc.right - w, top: bar_h(), right: rc.right, bottom: body_bottom() }
}

pub(crate) fn cmd_edit_rect() -> RECT {
    let p = cmds_panel();
    let top = p.top + scale(48);
    RECT { left: p.right - scale(12) - scale(52), top, right: p.right - scale(12), bottom: top + scale(26) }
}

/// The part of the panel below the search box and the title, where the commands scroll.
pub(crate) fn cmds_list() -> RECT {
    let p = cmds_panel();
    let bottom = diff_button().filter(|_| !find_view::searching()).map_or(p.bottom, |r| r.top - scale(8));
    RECT { top: (p.top + scale(80)).min(bottom), bottom, ..p }
}

/// "변경 내용 보기" at the bottom of the panel, for a shell whose folder we
/// can look into.
pub(crate) fn diff_button() -> Option<RECT> {
    let p = cmds_panel();
    let a = app();
    a.tabs.get(a.active).and_then(diff_view::tab_folder)?;
    Some(RECT { left: p.left + scale(10), top: p.bottom - scale(46), right: p.right - scale(10), bottom: p.bottom - scale(10) })
}

/// Height of all commands, with the same margin above and below.
fn cmds_height() -> i32 {
    app().cmds.len() as i32 * scale(52) + scale(4)
}

/// How far the commands are scrolled, kept inside the list: the window may
/// have grown or commands.txt become shorter since the wheel was turned.
pub(crate) fn cmds_scroll() -> i32 {
    let l = cmds_list();
    clamp_scroll(app().cmds_scroll, cmds_height(), l.bottom - l.top)
}

pub(crate) fn cmd_row(i: usize) -> RECT {
    let p = cmds_panel();
    let top = p.top + scale(84) + i as i32 * scale(52) - cmds_scroll();
    RECT { left: p.left + scale(10), top, right: p.right - scale(10), bottom: top + scale(46) }
}

pub(crate) unsafe fn paint_cmds(dc: HDC) {
    let a = app();
    let p = cmds_panel();
    fill(dc, &p, C_BAR);
    fill(dc, &RECT { right: p.left + 1, ..p }, C_SEP);
    find_view::paint_box(dc);
    if find_view::searching() {
        find_view::paint_results(dc);
        return;
    }
    let head = RECT { left: p.left + scale(14), top: p.top + scale(48), right: p.right, bottom: p.top + scale(74) };
    text(dc, a.fonts.bold, "자주 쓰는 명령", &head, C_TEXT, DT_LEFT | ONE_LINE);
    let er = cmd_edit_rect();
    if a.hover == Hit::CmdEdit {
        round_rect(dc, &er, scale(6), C_HOVER, None);
    }
    text(dc, a.fonts.ui, "편집", &er, C_DIM, DT_CENTER | ONE_LINE);

    if let Some(r) = diff_button() {
        round_rect(dc, &r, scale(8), if a.hover == Hit::CmdDiff { C_CARD_HOVER } else { C_CARD }, Some(C_CARD_EDGE));
        let label = "변경 내용 보기";
        let w = scale(22) + text_w(dc, a.fonts.ui, label);
        let left = (r.left + r.right - w) / 2;
        text(dc, a.fonts.icons_mid, "\u{E89A}", &RECT { left, right: left + scale(16), ..r }, C_ACCENT, DT_CENTER | ONE_LINE);
        text(dc, a.fonts.ui, label, &RECT { left: left + scale(22), ..r }, C_TEXT, DT_LEFT | ONE_LINE);
    }

    if a.cmds.is_empty() {
        let r = RECT { top: p.top + scale(84), bottom: p.top + scale(158), ..cmd_row(0) };
        let hint = "'편집'을 눌러\n한 줄에 하나씩 적어 주세요";
        text(dc, a.fonts.small, hint, &r, C_FAINT, DT_CENTER | DT_WORDBREAK | DT_NOPREFIX);
        return;
    }
    let list = cmds_list();
    let saved = SaveDC(dc);
    IntersectClipRect(dc, list.left, list.top, list.right, list.bottom);
    for (i, (name, cmd)) in a.cmds.iter().enumerate() {
        let r = cmd_row(i);
        if r.bottom <= list.top {
            continue;
        }
        if r.top >= list.bottom {
            break;
        }
        let hovered = a.hover == Hit::Cmd(i);
        round_rect(dc, &r, scale(8), if hovered { C_CARD_HOVER } else { C_CARD }, Some(C_CARD_EDGE));
        let l1 = RECT { left: r.left + scale(12), top: r.top + scale(4), right: r.right - scale(10), bottom: r.top + scale(24) };
        text(dc, a.fonts.ui, name, &l1, C_TEXT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        let l2 = RECT { top: r.top + scale(23), bottom: r.bottom - scale(4), ..l1 };
        text(dc, a.fonts.mono, cmd, &l2, C_DIM, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
    }
    RestoreDC(dc, saved);
    paint_thumb(dc, &list, p.right - scale(7), cmds_scroll(), cmds_height());
}
