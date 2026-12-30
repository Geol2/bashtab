//! The panel of frequently used commands (commands.txt), and below them the
//! commands built into the program (recipes.txt), both by group.

use std::mem::zeroed;
use std::path::PathBuf;
use std::process::Command;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::diff_view;
use crate::find::{self, Recipe};
use crate::find_view::{self, Card};
use crate::layout::*;
use crate::menu::*;
use crate::paint::*;
use crate::server_groups::{arrange, marked};
use crate::settings::*;
use crate::tabs::*;

const DEFAULT_COMMANDS: &str = "\
# bashtab 자주 쓰는 명령: 한 줄에 하나씩 적어요.
# [이름] 명령  형식으로 이름을 붙일 수 있어요. 저장하면 바로 반영돼요.
# 그룹으로 묶으려면 그 위에  # 그룹: 이름  줄을 적으세요. 다음 그룹 줄까지 한 그룹이에요.
[상태] git status
[최근 커밋] git log --oneline --graph -15
[브랜치] git branch -a
[당겨오기] git pull
";

/// A line of commands.txt.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cmd {
    pub(crate) name: String,
    pub(crate) cmd: String,
    pub(crate) group: String, // empty when it is in none
}

/// Something in the panel that can be clicked.
#[derive(Clone)]
pub(crate) enum CmdRow {
    Mine(usize), // index into App::cmds
    Recipe(&'static Recipe),
    Group(String), // its key, see is_open()
}

fn commands_file() -> PathBuf {
    app().data_dir.join("commands.txt")
}

/// The commands, those in no group first and each group in one place.
fn parse(text: &str) -> Vec<Cmd> {
    let mut group = "";
    let mut out = Vec::new();
    for l in text.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.is_empty()) {
        if l.starts_with('#') {
            group = marked(l, "그룹:").unwrap_or(group);
            continue;
        }
        let (name, cmd) = match l.strip_prefix('[').and_then(|r| r.split_once(']')) {
            Some((name, cmd)) => (name.trim(), cmd.trim()),
            None => (l, l),
        };
        if !cmd.is_empty() {
            out.push(Cmd { name: name.into(), cmd: cmd.into(), group: group.into() });
        }
    }
    let mut out = arrange(out, |c| &c.group);
    out.sort_by_key(|c| !c.group.is_empty());
    out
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
    a.cmds = parse(&text);
    a.cmds_rows.clear(); // until painted again there is nothing to click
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
    let Some(c) = a.cmds.get(i) else { return };
    type_in_tab(a.active, &c.cmd, run);
    focus_active();
}

/// Key of one of the user's groups or of a built-in one: both can have a "git".
fn group_key(mine: bool, name: &str) -> String {
    format!("{}:{name}", if mine { "my" } else { "all" })
}

/// The user's own groups start open, the built-in ones folded.
fn is_open(key: &str) -> bool {
    key.starts_with("my:") != app().cmds_toggled.iter().any(|k| k == key)
}

pub(crate) fn click_row(i: usize) {
    let a = app();
    match a.cmds_rows.get(i).map(|r| r.1.clone()) {
        Some(CmdRow::Mine(i)) => run_command(i, true),
        Some(CmdRow::Recipe(r)) => find_view::insert(r),
        Some(CmdRow::Group(key)) => {
            match a.cmds_toggled.iter().position(|k| *k == key) {
                Some(k) => drop(a.cmds_toggled.remove(k)),
                None => a.cmds_toggled.push(key),
            }
            save_settings();
            refresh();
        }
        None => {}
    }
}

/// Right click on a row: only the user's own commands have a menu.
pub(crate) fn row_menu(i: usize) {
    if let Some((_, CmdRow::Mine(i))) = app().cmds_rows.get(i) {
        command_menu(*i);
    }
}

fn command_menu(i: usize) {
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

pub(crate) fn wheel(px: i32) {
    let a = app();
    let l = cmds_list();
    let to = clamp_scroll(a.cmds_scroll - px, a.cmds_height, l.bottom - l.top);
    for (r, _) in &mut a.cmds_rows {
        r.top += a.cmds_scroll - to;
        r.bottom += a.cmds_scroll - to;
    }
    a.cmds_scroll = to;
}

/// The row at a position in the list.
pub(crate) fn row_at(x: i32, y: i32) -> Option<usize> {
    let shown = inside(&cmds_list(), x, y); // rows scrolled under the title
    app().cmds_rows.iter().position(|(r, _)| shown && inside(r, x, y))
}

/// What the list shows from top to bottom.
enum Item {
    Hint, // there are no commands in commands.txt
    Mine(usize),
    Group { key: String, name: String, count: usize, open: bool },
    Title, // over the built-in groups
    Recipe(Card),
}

impl Item {
    /// Height with the gap below it.
    fn height(&self) -> i32 {
        match self {
            Item::Hint => scale(56),
            Item::Mine(_) => scale(52),
            Item::Group { .. } => scale(32),
            Item::Title => scale(34),
            Item::Recipe(c) => c.h + scale(6),
        }
    }
}

unsafe fn items(dc: HDC, card_w: i32) -> Vec<Item> {
    let a = app();
    let mut out = Vec::new();
    if a.cmds.is_empty() {
        out.push(Item::Hint);
    }
    let mut i = 0;
    for g in a.cmds.chunk_by(|a, b| a.group == b.group) {
        let name = &g[0].group;
        let key = group_key(true, name);
        let open = name.is_empty() || is_open(&key);
        if !name.is_empty() {
            out.push(Item::Group { key, name: name.clone(), count: g.len(), open });
        }
        if open {
            out.extend((i..i + g.len()).map(Item::Mine));
        }
        i += g.len();
    }
    let Some(shell) = find_view::shell() else { return out };
    for (k, (name, recipes)) in find::groups(shell).into_iter().enumerate() {
        if k == 0 {
            out.push(Item::Title);
        }
        let key = group_key(false, name);
        let open = is_open(&key);
        out.push(Item::Group { key, name: name.into(), count: recipes.len(), open });
        if open {
            out.extend(recipes.into_iter().map(|r| Item::Recipe(Card::new(dc, r, shell, card_w))));
        }
    }
    out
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

    let list = cmds_list();
    let saved = SaveDC(dc);
    IntersectClipRect(dc, list.left, list.top, list.right, list.bottom);
    let (left, right) = (p.left + scale(10), p.right - scale(10));
    let items = items(dc, right - left);
    // The height is known only now: the window may have grown, a group been
    // folded or commands.txt become shorter since the wheel was turned.
    a.cmds_height = items.iter().map(Item::height).sum::<i32>() + scale(4);
    a.cmds_scroll = clamp_scroll(a.cmds_scroll, a.cmds_height, list.bottom - list.top);
    a.cmds_rows.clear();
    let mut top = list.top + scale(4) - a.cmds_scroll;
    for item in items {
        let next = top + item.height();
        let r = RECT { left, top, right, bottom: next - scale(6) };
        top = next;
        let row = match &item {
            Item::Mine(i) => Some(CmdRow::Mine(*i)),
            Item::Recipe(c) => Some(CmdRow::Recipe(c.recipe)),
            Item::Group { key, .. } => Some(CmdRow::Group(key.clone())),
            Item::Hint | Item::Title => None,
        };
        let hovered = row.is_some() && a.hover == Hit::Cmd(a.cmds_rows.len());
        a.cmds_rows.extend(row.map(|row| (r, row)));
        if r.bottom > list.top && r.top < list.bottom {
            paint_item(dc, &item, &r, hovered);
        }
    }
    RestoreDC(dc, saved);
    paint_thumb(dc, &list, p.right - scale(7), a.cmds_scroll, a.cmds_height);
}

unsafe fn paint_item(dc: HDC, item: &Item, r: &RECT, hovered: bool) {
    let a = app();
    match item {
        Item::Hint => {
            let hint = "'편집'을 눌러\n한 줄에 하나씩 적어 주세요";
            text(dc, a.fonts.small, hint, r, C_DIM, DT_CENTER | DT_WORDBREAK | DT_NOPREFIX);
        }
        Item::Mine(i) => {
            let c = &a.cmds[*i];
            round_rect(dc, r, scale(8), if hovered { C_CARD_HOVER } else { C_CARD }, Some(C_CARD_EDGE));
            let l1 = RECT { left: r.left + scale(12), top: r.top + scale(4), right: r.right - scale(10), bottom: r.top + scale(24) };
            text(dc, a.fonts.ui, &c.name, &l1, C_TEXT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
            let l2 = RECT { top: r.top + scale(23), bottom: r.bottom - scale(4), ..l1 };
            text(dc, a.fonts.mono, &c.cmd, &l2, C_DIM, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        }
        Item::Group { name, count, open, .. } => {
            if hovered {
                round_rect(dc, r, scale(6), C_HOVER, None);
            }
            let arrow = if *open { "\u{E70D}" } else { "\u{E76C}" };
            text(dc, a.fonts.icons, arrow, &RECT { right: r.left + scale(24), ..*r }, C_DIM, DT_CENTER | ONE_LINE);
            let num = RECT { left: r.right - scale(36), right: r.right - scale(8), ..*r };
            text(dc, a.fonts.small, &count.to_string(), &num, C_DIM, DT_RIGHT | ONE_LINE);
            let label = RECT { left: r.left + scale(26), right: num.left, ..*r };
            text(dc, a.fonts.ui, name, &label, C_TEXT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        }
        Item::Title => {
            fill(dc, &RECT { top: r.top + scale(4), bottom: r.top + scale(4) + 1, ..*r }, C_SEP);
            let label = RECT { left: r.left + scale(4), top: r.top + scale(8), ..*r };
            text(dc, a.fonts.small, "명령 모음 · 클릭하면 입력만 돼요", &label, C_DIM, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        }
        Item::Recipe(c) => c.paint(dc, r, hovered),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_commands_by_group() {
        let text = "\u{feff}# 설명\n[상태] git status\n# 그룹: 서버\n[로그] tail -f a.log\n#그룹:빌드\nmvn package\n# 메모\n[빈 줄]\n\
                    # 그룹: 서버\n[켜기] ./run.sh\n# 그룹:\nls\n";
        let got: Vec<_> = parse(text).into_iter().map(|c| (c.group, c.name, c.cmd)).collect();
        let want = [
            ("", "상태", "git status"),
            ("", "ls", "ls"),
            ("서버", "로그", "tail -f a.log"),
            ("서버", "켜기", "./run.sh"),
            ("빌드", "mvn package", "mvn package"),
        ];
        assert_eq!(got, want.map(|(g, n, c)| (g.to_string(), n.to_string(), c.to_string())));
    }

    #[test]
    fn default_commands_are_in_no_group() {
        let cmds = parse(DEFAULT_COMMANDS);
        assert_eq!(cmds.len(), 4);
        assert!(cmds.iter().all(|c| c.group.is_empty()));
    }
}
