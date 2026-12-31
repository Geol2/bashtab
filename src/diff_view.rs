//! The "변경 내용" tab: files changed since the last commit, or the commits, on
//! the left, and the lines before and after side by side. It only shows them.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::diff::{self, Commit, Diff, File, Kind, Reader, Row, Side, Vcs};
use crate::folders::folder_name;
use crate::layout::*;
use crate::paint::*;
use crate::smooth::*;
use crate::tabs::*;
use crate::win::message_box;

/// Posted by the worker thread once READ holds its result.
pub(crate) const WM_DIFF_DONE: u32 = WM_APP + 5;
static READ: Mutex<Vec<(u32, Done)>> = Mutex::new(Vec::new());
/// Commits read at first, and with every "더 보기".
const COMMITS: usize = 100;

enum Done {
    Now(Result<Diff, String>),
    Log(usize, Result<Vec<Commit>, String>), // asked for this many
    Commit(String, Result<Diff, String>),
}

const C_ADDED: u32 = rgb(35, 209, 139);
const C_REMOVED: u32 = rgb(255, 122, 112);
const C_ADDED_BG: u32 = rgb(24, 50, 40);
const C_ADDED_MARK: u32 = rgb(32, 98, 70);
const C_REMOVED_BG: u32 = rgb(60, 31, 34);
const C_REMOVED_MARK: u32 = rgb(122, 46, 48);

/// What a tab with changes shows.
pub(crate) struct DiffView {
    id: u32,
    pub(crate) dir: String, // folder it was opened for, somewhere in a repository
    pub(crate) title: String,
    reading: bool,
    again: bool, // asked to read while reading
    result: Option<Result<Diff, String>>,
    picked: Option<String>, // path of the only file shown; None = all
    vcs: Vcs,
    roots: Vec<(Vcs, PathBuf)>, // both git and svn when there is a choice
    pub(crate) choice: Option<Vcs>, // picked by the user
    in_log: bool, // shows the commits
    log: Log,
    scroll: i32,
    list_scroll: i32,
    items: Vec<Item>, // laid out for `fits`; empty when that is to be done again
    fits: (i32, u32), // width of one side, DPI
}

/// The commits, and what the one picked changed.
#[derive(Default)]
struct Log {
    limit: usize,
    reading: bool,
    commits: Option<Result<Vec<Commit>, String>>,
    scroll: i32,
    picked: Option<String>, // id
    reading_diff: bool, // of a commit, one at a time
    diff: Option<(String, Result<Diff, String>)>, // id it belongs to
}

enum What {
    Message, // of the commit
    Head, // name of the file, over its lines
    Note,
    Line(usize), // index into File::rows
}

/// Something on the right, with its place in the scrolled page. Long lines
/// go on below; `breaks` are the bytes where they do, before and after.
struct Item {
    file: usize,
    what: What,
    top: i32,
    h: i32,
    breaks: [Vec<usize>; 2],
}

impl DiffView {
    pub(crate) fn new(dir: String, choice: Option<Vcs>) -> DiffView {
        DiffView {
            id: new_id(),
            title: format!("변경: {}", folder_name(&dir)),
            vcs: Vcs::Git,
            roots: Vec::new(),
            choice,
            in_log: false,
            log: Log { limit: COMMITS, ..Default::default() },
            dir,
            reading: false,
            again: false,
            result: None,
            picked: None,
            scroll: 0,
            list_scroll: 0,
            items: Vec::new(),
            fits: (0, 0),
        }
    }

    /// What the right side shows; None while it is being read.
    fn result(&self) -> Option<&Result<Diff, String>> {
        if !self.in_log {
            return self.result.as_ref();
        }
        self.log.diff.as_ref().filter(|(id, _)| self.log.picked.as_ref() == Some(id)).map(|(_, r)| r)
    }

    fn commits(&self) -> &[Commit] {
        match &self.log.commits {
            Some(Ok(c)) => c,
            _ => &[],
        }
    }

    fn picked_commit(&self) -> Option<usize> {
        let id = self.log.picked.as_ref()?;
        self.commits().iter().position(|c| c.id == *id)
    }

    fn files(&self) -> &[File] {
        match self.result() {
            Some(Ok(d)) => &d.files,
            _ => &[],
        }
    }

    fn picked_index(&self) -> Option<usize> {
        let path = self.picked.as_ref().filter(|_| !self.in_log)?;
        self.files().iter().position(|f| f.path == *path)
    }

    fn total(&self) -> i32 {
        self.items.last().map_or(0, |i| i.top + i.h + scale(24))
    }

    /// Room kept for the name of the file at the top when all are shown.
    fn pinned_h(&self) -> i32 {
        if self.picked_index().is_none() { head_h() } else { 0 }
    }
}

fn new_id() -> u32 {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    COUNT.fetch_add(1, Ordering::Relaxed)
}

fn view() -> Option<&'static mut DiffView> {
    let a = app();
    a.tabs.get_mut(a.active).and_then(|t| t.diff.as_mut())
}

/// "/mnt/c/work" of WSL as "C:\work". None for folders inside of Linux.
fn wsl_to_windows(dir: &str) -> Option<String> {
    let rest = dir.strip_prefix("/mnt/")?;
    let (drive, rest) = rest.split_once('/').unwrap_or((rest, ""));
    let letter = drive.chars().next().filter(|c| drive.len() == 1 && c.is_ascii_alphabetic())?;
    Some(format!("{}:\\{}", letter.to_ascii_uppercase(), rest.replace('/', "\\")))
}

/// The folder the focused pane of `t` is in, if it is one of Windows.
pub(crate) fn tab_folder(t: &Tab) -> Option<String> {
    let p = t.pane()?;
    match p.profile {
        Profile::GitBash => Some(p.cwd.clone().unwrap_or_else(|| app().home.clone())),
        Profile::Wsl(_) => wsl_to_windows(p.cwd.as_ref()?),
        Profile::Ssh(_) | Profile::Sftp(_) => None,
    }
}

pub(crate) fn open_for_tab(i: usize) {
    if let Some(dir) = app().tabs.get(i).and_then(tab_folder) {
        open(&dir, i);
    }
}

/// Show what changed in `dir`, in a new tab after tab `i` or in the one that
/// already does.
pub(crate) fn open(dir: &str, i: usize) {
    let a = app();
    if !Path::new(dir).is_dir() {
        message_box(&format!("폴더를 찾을 수 없습니다.\n{dir}"));
        return;
    }
    if let Some(i) = a.tabs.iter().position(|t| t.diff.as_ref().is_some_and(|d| d.dir.eq_ignore_ascii_case(dir))) {
        activate(i);
        return;
    }
    let at = (i + 1).max(pinned_tabs()).min(a.tabs.len());
    a.tabs.insert(at, Tab { diff: Some(DiffView::new(dir.to_string(), None)), ..Tab::home() });
    activate(at);
}

/// Run `read` on a worker thread; WM_DIFF_DONE brings the result.
fn start(v: &DiffView, read: impl FnOnce(&Reader) -> Done + Send + 'static) {
    let a = app();
    let (main, id, dir, mintty) = (a.main as usize, v.id, v.dir.clone(), a.mintty.clone());
    let svn = v.roots.iter().find(|r| r.0 == v.vcs && r.0 == Vcs::Svn).map(|r| r.1.clone());
    std::thread::spawn(move || {
        let done = read(&Reader { mintty, env: current_env(), dir, svn });
        READ.lock().unwrap().push((id, done));
        unsafe { PostMessageW(main as HWND, WM_DIFF_DONE, 0, 0) };
    });
}

/// The tab came into view, or the window did: something may have changed.
pub(crate) fn shown() {
    let Some(v) = view() else { return };
    v.roots = diff::roots(Path::new(&v.dir));
    let switched = use_vcs(v);
    // svn asks the server for the commits, so not every time
    if switched || !v.in_log || v.vcs == Vcs::Git {
        reload();
    }
}

/// Read the one picked, or else the nearest. True if that is another one than
/// before: what was read from that is gone then.
fn use_vcs(v: &mut DiffView) -> bool {
    let to = v.roots.iter().find(|r| Some(r.0) == v.choice).or(v.roots.first()).map_or(Vcs::Git, |r| r.0);
    if to == v.vcs {
        return false;
    }
    v.vcs = to;
    v.id = new_id(); // what is still being read finds no tab
    (v.reading, v.again, v.result) = (false, false, None);
    v.log = Log { limit: COMMITS, ..Default::default() };
    (v.scroll, v.list_scroll) = (0, 0);
    v.items.clear();
    if v.in_log {
        v.reading = true; // for the name of the branch over the commits
        start(v, |r| Done::Now(r.now()));
    }
    true
}

/// Show the changes of git or of svn, in a folder that has both.
pub(crate) fn choose(vcs: Vcs) {
    let Some(v) = view() else { return };
    v.choice = Some(vcs);
    if use_vcs(v) {
        reload();
    }
}

/// Read what the tab in view shows again.
pub(crate) fn reload() {
    let Some(v) = view() else { return };
    if v.in_log {
        if !v.log.reading {
            v.log.reading = true;
            let limit = v.log.limit;
            start(v, move |r| Done::Log(limit, r.log(limit)));
        }
        if !matches!(v.log.diff, Some((_, Ok(_)))) {
            v.log.diff = None; // it failed: try again
            read_commit(v);
        }
        refresh();
        return;
    }
    if v.reading {
        v.again = true;
        return;
    }
    v.reading = true;
    start(v, |r| Done::Now(r.now()));
    refresh();
}

/// Read what the picked commit changed, unless that is here. One at a time:
/// going through the list quickly skips those in between.
fn read_commit(v: &mut DiffView) {
    let Some(id) = v.log.picked.clone() else { return };
    if v.log.reading_diff || v.log.diff.as_ref().is_some_and(|(of, _)| *of == id) {
        return;
    }
    v.log.reading_diff = true;
    start(v, move |r| {
        let result = r.commit(&id);
        Done::Commit(id, result)
    });
}

/// Switch between the commits and the changes not committed yet.
pub(crate) fn show_log(on: bool) {
    let Some(v) = view().filter(|v| v.in_log != on) else { return };
    v.in_log = on;
    v.scroll = 0;
    v.items.clear();
    if !on || v.log.commits.is_none() || v.vcs == Vcs::Git {
        reload();
    }
    refresh();
}

pub(crate) fn select_commit(i: usize) {
    let Some(v) = view() else { return };
    let Some(id) = v.commits().get(i).map(|c| c.id.clone()) else { return };
    v.log.picked = Some(id);
    v.scroll = 0;
    v.items.clear();
    read_commit(v);
    refresh();
}

/// Read older commits too.
pub(crate) fn more() {
    let Some(v) = view() else { return };
    if !v.log.reading {
        v.log.limit += COMMITS;
        reload();
    }
}

pub(crate) fn done() {
    let a = app();
    let results = std::mem::take(&mut *READ.lock().unwrap());
    for (id, done) in results {
        let Some(v) = a.tabs.iter_mut().filter_map(|t| t.diff.as_mut()).find(|v| v.id == id) else { continue };
        let result = match done {
            Done::Now(result) => result,
            Done::Log(limit, result) => {
                v.log.reading = false;
                v.log.limit = limit;
                if v.log.commits.as_ref() != Some(&result) {
                    v.log.commits = Some(result);
                    a.hover = Hit::None;
                    a.pressed = Hit::None;
                }
                if v.picked_commit().is_none() {
                    v.log.picked = v.commits().first().map(|c| c.id.clone());
                    v.items.clear();
                }
                read_commit(v);
                continue;
            }
            Done::Commit(of, result) => {
                v.log.reading_diff = false;
                v.log.diff = Some((of, result));
                v.items.clear();
                read_commit(v); // another one may have been picked meanwhile
                continue;
            }
        };
        v.reading = false;
        if v.result.as_ref() != Some(&result) {
            v.result = Some(result);
            v.items.clear();
            // the rows moved: a click that began on the old ones must not land
            a.hover = Hit::None;
            a.pressed = Hit::None;
            if v.picked.is_some() && v.picked_index().is_none() {
                (v.picked, v.scroll) = (None, 0); // it is as it was before
            }
        }
    }
    if view().is_some_and(|v| std::mem::take(&mut v.again)) {
        reload();
    }
    refresh();
}

/// Show only file `i`, or all of them.
pub(crate) fn select(i: Option<usize>) {
    let Some(v) = view() else { return };
    v.picked = i.and_then(|i| v.files().get(i)).map(|f| f.path.clone());
    v.scroll = 0;
    v.items.clear();
    refresh();
}

/// Lines that stay in sight above a change jumped to.
fn margin(v: &DiffView) -> i32 {
    v.pinned_h() + 2 * line_h()
}

/// Go to the next (1) or the previous (-1) group of changed lines.
pub(crate) fn jump(dir: i32) {
    let Some(v) = view() else { return };
    let changed = |i: &Item| match i.what {
        What::Line(r) => matches!(v.files()[i.file].rows[r], Row::Changed(..)),
        What::Note => true,
        What::Head | What::Message => false,
    };
    let mut before = false;
    let mut starts = Vec::new();
    for i in &v.items {
        let now = changed(i);
        if now && !before {
            starts.push(i.top - margin(v));
        }
        before = now;
    }
    if let Some(to) = target(&starts, v.scroll, dir) {
        v.scroll = to; // painting keeps it inside the page
        refresh();
    }
}

/// The first place after `from`, or the last one before it.
fn target(starts: &[i32], from: i32, dir: i32) -> Option<i32> {
    let mut places = starts.iter().map(|s| (*s).max(0));
    if dir > 0 { places.find(|s| *s > from) } else { places.rfind(|s| *s < from) }
}

/// Mouse wheel at `x`; false if no changes are showing.
pub(crate) fn wheel(delta: i32, x: i32) -> bool {
    let Some(v) = view() else { return false };
    let px = wheel_px(&mut app().wheel_rest, delta, scale(104));
    let scroll = match x < list_w() {
        true if v.in_log => &mut v.log.scroll,
        true => &mut v.list_scroll,
        false => &mut v.scroll,
    };
    *scroll = (*scroll - px).max(0); // painting stops it at the end
    app().hover = Hit::None;
    refresh();
    true
}

/// Keys while the changes are showing; false for the others.
pub(crate) fn key(vk: u16) -> bool {
    let Some(v) = view() else { return false };
    let body = body_bottom() - bar_h() - top_h();
    let page = (body - v.pinned_h() - line_h()).max(line_h());
    match vk {
        VK_UP | VK_DOWN => {
            // "all" comes before the first file
            let (at, last) = if v.in_log {
                (v.picked_commit().unwrap_or(0), v.commits().len().saturating_sub(1))
            } else {
                (v.picked_index().map_or(0, |i| i + 1), v.files().len())
            };
            let to = if vk == VK_UP { at.saturating_sub(1) } else { (at + 1).min(last) };
            if to != at {
                if v.in_log {
                    select_commit(to);
                } else {
                    select(to.checked_sub(1));
                }
                let list = body_bottom() - bar_h() - list_top(v);
                let (top, h) = (to as i32 * file_h(), file_h());
                let scroll = if v.in_log { &mut v.log.scroll } else { &mut v.list_scroll };
                *scroll = (*scroll).max(top + h - list).min(top);
            }
        }
        VK_PRIOR => v.scroll = (v.scroll - page).max(0),
        VK_NEXT => v.scroll += page,
        VK_HOME => v.scroll = 0,
        VK_END => v.scroll = v.total(),
        VK_F5 => reload(),
        _ => return false,
    }
    refresh();
    true
}

fn list_w() -> i32 {
    let w = client_rect().right;
    (w / 4).clamp(scale(170), scale(300))
}

/// Height of what is above the files in the list.
fn list_top(v: &DiffView) -> i32 {
    scale(if v.roots.len() > 1 { 158 } else { 118 })
}

fn file_h() -> i32 {
    scale(48)
}

/// Height of the title and the headings over the two sides.
fn top_h() -> i32 {
    scale(80)
}

fn line_h() -> i32 {
    scale(19)
}

fn head_h() -> i32 {
    scale(34)
}

/// Where `s` has to go on in the next line to fit in `width`, in bytes.
unsafe fn breaks(dc: HDC, s: &str, width: i32, widest: i32) -> Vec<usize> {
    let mut out = Vec::new();
    // no need to measure what is short: a byte is never wider than a letter
    if s.len() as i32 * widest <= width {
        return out;
    }
    let mut at = 0;
    while at < s.len() {
        let w: Vec<u16> = s[at..].encode_utf16().collect();
        let (mut fit, mut size) = (0, SIZE { cx: 0, cy: 0 });
        GetTextExtentExPointW(dc, w.as_ptr(), w.len() as i32, width, &mut fit, null_mut(), &mut size);
        if fit as usize >= w.len() {
            break;
        }
        let mut units = 0;
        let mut bytes = 0;
        for c in s[at..].chars() {
            units += c.len_utf16();
            if units > fit as usize && bytes > 0 {
                break;
            }
            bytes += c.len_utf8();
        }
        at += bytes;
        if at < s.len() {
            out.push(at);
        }
    }
    out
}

/// Width of the line numbers and the sign after them.
fn gutter() -> i32 {
    scale(62)
}

/// Work out where everything goes, with `side` pixels for each side.
const WRAP: u32 = DT_LEFT | DT_WORDBREAK | DT_NOPREFIX;

unsafe fn arrange(dc: HDC, v: &mut DiffView, side: i32) {
    let fits = (side, app().dpi);
    if v.fits == fits && !v.items.is_empty() {
        return;
    }
    let font = app().fonts.code;
    let width = (side - gutter() - scale(8)).max(scale(40));
    let widest = text_w(dc, font, "W").max(1);
    let old = SelectObject(dc, font as _);
    let only = v.picked_index();
    let mut items = Vec::new();
    let mut top = 0;
    if let Some(c) = v.picked_commit().filter(|_| v.in_log).map(|i| &v.commits()[i]) {
        let s: Vec<u16> = c.message.encode_utf16().collect();
        let mut r = RECT { left: 0, top: 0, right: 2 * side - scale(20), bottom: 0 };
        if !s.is_empty() {
            let old = SelectObject(dc, app().fonts.body as _);
            DrawTextW(dc, s.as_ptr() as _, s.len() as i32, &mut r, WRAP | DT_CALCRECT);
            SelectObject(dc, old);
        }
        let h = r.bottom + scale(44);
        items.push(Item { file: 0, what: What::Message, top, h, breaks: Default::default() });
        top = h;
    }
    for (n, f) in v.files().iter().enumerate().filter(|(n, _)| only.is_none_or(|o| o == *n)) {
        let mut add = |what, h, breaks| {
            items.push(Item { file: n, what, top, h, breaks });
            top += h;
        };
        if only.is_none() {
            add(What::Head, head_h(), Default::default());
        }
        if !f.note.is_empty() {
            add(What::Note, scale(40), Default::default());
        }
        for (i, r) in f.rows.iter().enumerate() {
            let (a, b) = match r {
                Row::Skip => (None, None),
                Row::Same(a, b) => (Some(a), Some(b)),
                Row::Changed(a, b) => (a.as_ref(), b.as_ref()),
            };
            let cut = [a, b].map(|s| s.map_or(Vec::new(), |s| breaks(dc, &s.text, width, widest)));
            let lines = 1 + cut[0].len().max(cut[1].len()) as i32;
            let h = if matches!(r, Row::Skip) { scale(26) } else { lines * line_h() };
            add(What::Line(i), h, cut);
        }
        if only.is_none() {
            top += scale(20);
        }
    }
    SelectObject(dc, old);
    v.items = items;
    v.fits = fits;
}

fn kind_text(k: Kind) -> (&'static str, u32) {
    match k {
        Kind::Changed => ("수정", C_STAR),
        Kind::New => ("새 파일", C_ADDED),
        Kind::Deleted => ("삭제", C_REMOVED),
        Kind::Renamed => ("이름 바꿈", C_SOFT),
        Kind::Conflict => ("충돌", C_ACCENT_HOVER),
    }
}

/// "+12 -3" ending at the right of `r`; returns where it starts.
unsafe fn counts(dc: HDC, r: &RECT, added: usize, removed: usize) -> i32 {
    let font = app().fonts.mono;
    let mut right = r.right;
    for (n, sign, color) in [(removed, '-', C_REMOVED), (added, '+', C_ADDED)] {
        if n > 0 {
            let s = format!("{sign}{n}");
            let left = right - text_w(dc, font, &s);
            text(dc, font, &s, &RECT { left, right, ..*r }, color, DT_LEFT | ONE_LINE);
            right = left - scale(6);
        }
    }
    right
}

/// A clickable `item`; returns whether the mouse is on it.
fn clickable(r: RECT, item: HomeItem) -> bool {
    let a = app();
    let hovered = a.hover == Hit::Home(a.home_items.len());
    a.home_items.push((r, item));
    hovered
}

pub(crate) unsafe fn paint(dc: HDC, body: &RECT) {
    let Some(v) = view() else { return };
    let page = RECT { left: body.left + list_w(), ..*body };
    fill(dc, body, C_FRAME);
    let radius = scale(16);
    panel(dc, &RECT { right: page.right + radius, bottom: page.bottom + radius, ..page }, radius, C_SURFACE);
    paint_list(dc, &RECT { right: page.left, ..*body }, v);
    paint_page(dc, &page, v);
}

unsafe fn paint_list(dc: HDC, r: &RECT, v: &mut DiffView) {
    let a = app();
    let pad = scale(18);
    let line = |top: i32, h: i32| RECT { left: r.left + pad, top: r.top + scale(top), right: r.right - pad, bottom: r.top + scale(top + h) };
    let (root, branch) = match &v.result {
        Some(Ok(d)) => (d.root.clone(), d.branch.clone()),
        _ => (v.dir.clone(), String::new()),
    };
    text(dc, a.fonts.tile, folder_name(&root), &line(16, 26), C_TEXT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
    let second = line(46, 20);
    if !branch.is_empty() {
        branch_mark(dc, second.left, (second.top + second.bottom) / 2, scale(12), C_SOFT);
        text(dc, a.fonts.code, &branch, &RECT { left: second.left + scale(18), ..second }, C_SOFT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
    }
    let half = |top: i32, right: bool| {
        let mid = (r.left + r.right) / 2;
        let row = RECT { left: r.left + scale(8), top: r.top + scale(top), right: r.right - scale(8), bottom: r.top + scale(top + 32) };
        if right { RECT { left: mid, ..row } } else { RECT { right: mid, ..row } }
    };
    let mut tabs = Vec::new();
    let mut top = 76;
    if v.roots.len() > 1 {
        tabs.push((top, [("Git", HomeItem::DiffVcs(Vcs::Git), v.vcs == Vcs::Git), ("SVN", HomeItem::DiffVcs(Vcs::Svn), v.vcs == Vcs::Svn)]));
        top += 40;
    }
    tabs.push((top, [("지금 변경", HomeItem::DiffNow, !v.in_log), ("커밋 기록", HomeItem::DiffLog, v.in_log)]));
    for (top, pair) in tabs {
        let (left, right) = (half(top, false), half(top, true));
        panel(dc, &RECT { right: right.right, ..left }, scale(9), C_SURFACE);
        for ((label, item, on), r) in pair.into_iter().zip([left, right]) {
            let hovered = clickable(r, item);
            if on {
                panel(dc, &r, scale(9), C_TILE_HOVER);
            }
            text(dc, if on { a.fonts.strong } else { a.fonts.body }, label, &r, if on || hovered { C_TEXT } else { C_SOFT }, DT_CENTER | ONE_LINE);
        }
    }
    let list = RECT { top: r.top + list_top(v), ..*r };
    if v.in_log {
        paint_commits(dc, &list, v);
        return;
    }
    let n = v.files().len();
    if n == 0 {
        return;
    }
    let total = (n as i32 + 1) * file_h() + scale(12);
    v.list_scroll = clamp_scroll(v.list_scroll, total, list.bottom - list.top);
    let picked = v.picked_index();
    let saved = SaveDC(dc);
    IntersectClipRect(dc, list.left, list.top, list.right, list.bottom);
    for i in 0..=n {
        let top = list.top + i as i32 * file_h() - v.list_scroll;
        let row = RECT { left: r.left + scale(8), top, right: r.right - scale(8), bottom: top + file_h() - scale(2) };
        let seen = RECT { top: row.top.max(list.top), bottom: row.bottom.min(list.bottom), ..row };
        if seen.top >= seen.bottom {
            continue;
        }
        let file = i.checked_sub(1);
        let hovered = clickable(seen, file.map_or(HomeItem::DiffAll, HomeItem::DiffFile));
        let on = file == picked;
        if on || hovered {
            panel(dc, &row, scale(9), if on { C_SELECTED } else { C_SURFACE });
        }
        let inner = RECT { left: row.left + scale(10), right: row.right - scale(10), ..row };
        let line1 = RECT { top: row.top + scale(4), bottom: row.top + scale(24), ..inner };
        let line2 = RECT { top: row.top + scale(24), bottom: row.top + scale(42), ..inner };
        let f = file.map(|i| &v.files()[i]);
        let sum = |g: fn(&File) -> usize| f.map_or_else(|| v.files().iter().map(g).sum(), g);
        let right = counts(dc, &line1, sum(|f| f.added), sum(|f| f.removed));
        let name = f.map_or("전체 보기", |f| folder_name(&f.path));
        let color = if on || hovered { C_TEXT } else { C_SOFT };
        text(dc, a.fonts.strong, name, &RECT { right: right - scale(4), ..line1 }, color, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        match f {
            None => {
                let more = matches!(&v.result, Some(Ok(d)) if d.more > 0);
                let s = format!("바뀐 파일 {n}개{}", if more { "까지만 보여요" } else { "" });
                text(dc, a.fonts.small, &s, &line2, C_SOFT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
            }
            Some(f) => {
                let (kind, color) = kind_text(f.kind);
                text(dc, a.fonts.small, kind, &line2, color, DT_LEFT | ONE_LINE);
                let name = folder_name(&f.path).len();
                let folder = f.path[..f.path.len() - name].trim_end_matches('/');
                let left = line2.left + text_w(dc, a.fonts.small, kind) + scale(8);
                text(dc, a.fonts.small, folder, &RECT { left, ..line2 }, C_SOFT, DT_LEFT | DT_PATH_ELLIPSIS | ONE_LINE);
            }
        }
    }
    RestoreDC(dc, saved);
    paint_thumb(dc, &list, r.right - scale(6), v.list_scroll, total);
}

unsafe fn paint_commits(dc: HDC, list: &RECT, v: &mut DiffView) {
    let a = app();
    let n = v.commits().len();
    if n == 0 {
        return; // the page says why
    }
    let older = n >= v.log.limit || v.log.reading;
    let total = (n as i32 + older as i32) * file_h() + scale(12);
    v.log.scroll = clamp_scroll(v.log.scroll, total, list.bottom - list.top);
    let picked = v.picked_commit();
    let saved = SaveDC(dc);
    IntersectClipRect(dc, list.left, list.top, list.right, list.bottom);
    for i in 0..n + older as usize {
        let top = list.top + i as i32 * file_h() - v.log.scroll;
        let row = RECT { left: list.left + scale(8), top, right: list.right - scale(8), bottom: top + file_h() - scale(2) };
        let seen = RECT { top: row.top.max(list.top), bottom: row.bottom.min(list.bottom), ..row };
        if seen.top >= seen.bottom {
            continue;
        }
        let Some(c) = v.commits().get(i) else {
            let hovered = !v.log.reading && clickable(seen, HomeItem::DiffMore);
            let label = if v.log.reading { "읽는 중…" } else { "더 보기" };
            text(dc, a.fonts.ui, label, &row, if hovered { C_TEXT } else { C_SOFT }, DT_CENTER | ONE_LINE);
            continue;
        };
        let hovered = clickable(seen, HomeItem::DiffCommit(i));
        let on = Some(i) == picked;
        if on || hovered {
            panel(dc, &row, scale(9), if on { C_SELECTED } else { C_SURFACE });
        }
        let line1 = RECT { left: row.left + scale(10), top: row.top + scale(4), right: row.right - scale(10), bottom: row.top + scale(24) };
        let line2 = RECT { top: row.top + scale(24), bottom: row.top + scale(42), ..line1 };
        text(dc, a.fonts.strong, c.title(), &line1, if on || hovered { C_TEXT } else { C_SOFT }, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        text(dc, a.fonts.small, &format!("{} · {}", c.author, c.date), &line2, C_SOFT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
    }
    RestoreDC(dc, saved);
    paint_thumb(dc, list, list.right - scale(6), v.log.scroll, total);
}

unsafe fn paint_page(dc: HDC, page: &RECT, v: &mut DiffView) {
    let a = app();
    let (left, right) = (page.left + scale(20), page.right - scale(20));
    let row = RECT { left, top: page.top + scale(12), right, bottom: page.top + scale(44) };

    // buttons, as icons when there is little room
    let wide = right - left >= scale(560);
    let some = !v.files().is_empty();
    let mut x = right;
    let reading = if v.in_log { v.log.reading } else { v.reading };
    let refresh_label = if reading { "읽는 중…" } else { "새로 고침" };
    for (label, glyph, item, on) in [
        (refresh_label, "\u{E72C}", HomeItem::DiffReload, !reading),
        ("다음 변경", "\u{E70D}", HomeItem::DiffNext, some),
        ("이전 변경", "\u{E70E}", HomeItem::DiffPrev, some),
    ] {
        let w = scale(if wide { 84 } else { 34 });
        let r = RECT { left: x - w, right: x, ..row };
        x -= w + scale(8);
        let hovered = on && clickable(r, item);
        panel(dc, &r, scale(9), if hovered { C_TILE_HOVER } else { C_TILE });
        let (font, s) = if wide { (a.fonts.ui, label) } else { (a.fonts.icons_mid, glyph) };
        text(dc, font, s, &r, if on { C_TEXT } else { C_SOFT }, DT_CENTER | ONE_LINE);
    }
    let title = match v.picked_index().map(|i| &v.files()[i]) {
        Some(f) => full_name(f),
        None if v.in_log => match v.picked_commit() {
            Some(i) => v.commits()[i].title().to_string(),
            None => "커밋 기록".into(),
        },
        None => "아직 커밋하지 않은 내용".into(),
    };
    text(dc, a.fonts.bold, &title, &RECT { right: x, ..row }, C_TEXT, DT_LEFT | DT_PATH_ELLIPSIS | ONE_LINE);

    let area = RECT { top: page.top + top_h(), ..*page };
    if !some {
        let msg = match (&v.log.commits, v.result()) {
            (None, _) if v.in_log => "커밋 기록을 읽고 있어요…",
            (Some(Err(e)), _) if v.in_log => e,
            (Some(Ok(c)), _) if v.in_log && c.is_empty() => "아직 커밋이 없어요",
            (_, None) => "변경 내용을 읽고 있어요…",
            (_, Some(Err(e))) => e,
            (_, Some(Ok(_))) if v.in_log => "이 커밋에서 바뀐 파일이 없어요",
            _ if v.vcs == Vcs::Svn => "바뀐 내용이 없어요. 마지막으로 받은 것과 똑같아요",
            _ => "바뀐 내용이 없어요. 마지막 커밋과 똑같아요",
        };
        let r = RECT { left, top: area.top + scale(20), right, bottom: area.top + scale(120) };
        text(dc, a.fonts.body, msg, &r, C_SOFT, DT_CENTER | DT_WORDBREAK | DT_NOPREFIX);
        return;
    }

    let half = (page.right - scale(14) - page.left - scale(10) - scale(2)) / 2;
    let sides = [page.left + scale(10), page.left + scale(10) + half + scale(2)];
    let heads = match v.vcs {
        _ if v.in_log => [("수정 전", "이 커밋 바로 전"), ("수정 후", "이 커밋")],
        Vcs::Git => [("수정 전", "마지막 커밋"), ("수정 후", "지금 폴더에 있는 것")],
        Vcs::Svn => [("수정 전", "마지막으로 받은 것"), ("수정 후", "지금 폴더에 있는 것")],
    };
    for (x, (name, what)) in sides.into_iter().zip(heads) {
        let r = RECT { left: x + scale(10), top: page.top + scale(52), right: x + half, bottom: area.top - scale(4) };
        text(dc, a.fonts.strong, name, &r, C_TEXT, DT_LEFT | ONE_LINE);
        let r = RECT { left: r.left + text_w(dc, a.fonts.strong, name) + scale(8), ..r };
        text(dc, a.fonts.ui, what, &r, C_SOFT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
    }

    arrange(dc, v, half);
    v.scroll = clamp_scroll(v.scroll, v.total(), area.bottom - area.top);
    let saved = SaveDC(dc);
    IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
    let first = v.items.partition_point(|i| i.top + i.h <= v.scroll);
    let end = v.scroll + area.bottom - area.top;
    for i in v.items[first..].iter().take_while(|i| i.top < end) {
        let top = area.top + i.top - v.scroll;
        let r = RECT { left: sides[0], top, right: sides[1] + half, bottom: top + i.h };
        let f = &v.files()[i.file];
        match i.what {
            What::Message => {
                if let Some(c) = v.picked_commit().map(|i| &v.commits()[i]) {
                    let line = RECT { left: r.left + scale(10), top: r.top + scale(4), right: r.right - scale(10), bottom: r.top + scale(24) };
                    let who = format!("{} · {} · {}", c.short(v.vcs), c.author, c.date);
                    text(dc, a.fonts.ui, &who, &line, C_SOFT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
                    text(dc, a.fonts.body, &c.message, &RECT { top: r.top + scale(28), bottom: r.bottom, ..line }, C_TEXT, WRAP);
                }
            }
            What::Head => paint_head(dc, &r, f),
            What::Note => text(dc, a.fonts.ui, &f.note, &RECT { left: r.left + scale(10), ..r }, C_SOFT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE),
            What::Line(n) => paint_row(dc, &r, sides, half, &f.rows[n], &i.breaks),
        }
    }
    // the file whose lines are at the top keeps its name there
    if let Some(i) = v.items.get(first).filter(|i| v.picked_index().is_none() && !matches!(i.what, What::Message)) {
        let r = RECT { left: sides[0], top: area.top, right: sides[1] + half, bottom: area.top + head_h() };
        fill(dc, &r, C_SURFACE);
        paint_head(dc, &r, &v.files()[i.file]);
    }
    RestoreDC(dc, saved);
    // names can be clicked where they are not under the one at the top
    if v.picked_index().is_none() && !v.in_log {
        let mut from = area.top;
        if let Some(i) = v.items.get(first) {
            a.home_items.push((RECT { left: sides[0], top: from, right: sides[1] + half, bottom: from + head_h() }, HomeItem::DiffFile(i.file)));
            from += head_h();
        }
        for i in v.items[first..].iter().take_while(|i| i.top < end).filter(|i| matches!(i.what, What::Head)) {
            let top = area.top + i.top - v.scroll;
            let r = RECT { left: sides[0], top: top.max(from), right: sides[1] + half, bottom: (top + i.h).min(area.bottom) };
            if r.top < r.bottom {
                a.home_items.push((r, HomeItem::DiffFile(i.file)));
            }
        }
    }
    paint_thumb(dc, &area, page.right - scale(9), v.scroll, v.total());
}

fn full_name(f: &File) -> String {
    if f.old == f.path { f.path.clone() } else { format!("{} → {}", f.old, f.path) }
}

unsafe fn paint_head(dc: HDC, r: &RECT, f: &File) {
    let a = app();
    panel(dc, &RECT { bottom: r.bottom - scale(4), ..*r }, scale(8), C_SELECTED);
    let inner = RECT { left: r.left + scale(10), right: r.right - scale(12), bottom: r.bottom - scale(4), ..*r };
    let (kind, color) = kind_text(f.kind);
    text(dc, a.fonts.ui, kind, &inner, color, DT_LEFT | ONE_LINE);
    let left = inner.left + text_w(dc, a.fonts.ui, kind) + scale(10);
    let right = counts(dc, &inner, f.added, f.removed) - scale(8);
    text(dc, a.fonts.strong, &full_name(f), &RECT { left, right, ..inner }, C_TEXT, DT_LEFT | DT_PATH_ELLIPSIS | ONE_LINE);
}

unsafe fn paint_row(dc: HDC, r: &RECT, sides: [i32; 2], half: i32, row: &Row, breaks: &[Vec<usize>; 2]) {
    let place = |n: usize| RECT { left: sides[n], right: sides[n] + half, ..*r };
    match row {
        Row::Skip => {
            text(dc, app().fonts.small, "⋯ 같은 부분은 줄였어요", &RECT { left: r.left + gutter(), ..*r }, C_DIM, DT_LEFT | ONE_LINE);
        }
        Row::Same(a, b) => {
            paint_side(dc, &place(0), a, &breaks[0], None);
            paint_side(dc, &place(1), b, &breaks[1], None);
        }
        Row::Changed(a, b) => {
            let looks = [("-", C_REMOVED, C_REMOVED_BG, C_REMOVED_MARK), ("+", C_ADDED, C_ADDED_BG, C_ADDED_MARK)];
            for (n, s) in [a, b].into_iter().enumerate() {
                match s {
                    Some(s) => paint_side(dc, &place(n), s, &breaks[n], Some(looks[n])),
                    None => fill(dc, &place(n), C_FRAME), // nothing on this side
                }
            }
        }
    }
}

/// The part of `mark` inside of `line`, counted from its start.
fn overlap(mark: &Range<usize>, line: &Range<usize>) -> Option<Range<usize>> {
    let (from, to) = (mark.start.max(line.start), mark.end.min(line.end));
    (from < to).then(|| from - line.start..to - line.start)
}

/// One side of a row. `look` is the sign, its color, the background and that
/// of the part that differs.
unsafe fn paint_side(dc: HDC, r: &RECT, s: &Side, breaks: &[usize], look: Option<(&str, u32, u32, u32)>) {
    let font = app().fonts.code;
    let first = RECT { bottom: r.top + line_h(), ..*r };
    if let Some((sign, color, bg, _)) = look {
        fill(dc, r, bg);
        text(dc, font, sign, &RECT { left: r.left + scale(46), ..first }, color, DT_LEFT | ONE_LINE);
    }
    text(dc, app().fonts.mono, &s.no.to_string(), &RECT { right: r.left + scale(40), ..first }, C_DIM, DT_RIGHT | ONE_LINE);
    let x = r.left + gutter();
    let ends = breaks.iter().copied().chain([s.text.len()]);
    let mut from = 0;
    for (n, to) in ends.enumerate() {
        let part = &s.text[from..to];
        let top = r.top + n as i32 * line_h();
        let line = RECT { left: x, top, right: r.right, bottom: top + line_h() };
        if let (Some((.., mark)), Some(m)) = (look, overlap(&s.mark, &(from..to))) {
            let left = x + text_w(dc, font, &part[..m.start]);
            let right = (x + text_w(dc, font, &part[..m.end])).min(r.right);
            fill(dc, &RECT { left, right, ..line }, mark);
        }
        text(dc, font, part, &line, if look.is_some() { C_TEXT } else { C_SOFT }, DT_LEFT | ONE_LINE);
        from = to;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_windows_folders_of_wsl() {
        assert_eq!(wsl_to_windows("/mnt/d/내 작업/x").as_deref(), Some(r"D:\내 작업\x"));
        assert_eq!(wsl_to_windows("/mnt/c").as_deref(), Some(r"C:\"));
        for linux in ["/home/me", "~", "/mnt/wsl/x", "/mnt/", "/mnt"] {
            assert_eq!(wsl_to_windows(linux), None, "{linux}");
        }
    }

    #[test]
    fn goes_from_change_to_change() {
        let starts = [-10, 100, 300];
        assert_eq!((target(&starts, 0, 1), target(&starts, 100, 1), target(&starts, 300, 1)), (Some(100), Some(300), None));
        assert_eq!((target(&starts, 300, -1), target(&starts, 100, -1), target(&starts, 0, -1)), (Some(100), Some(0), None));
    }

    #[test]
    fn marks_only_the_part_in_a_line() {
        assert_eq!(overlap(&(5..12), &(0..10)), Some(5..10));
        assert_eq!(overlap(&(5..12), &(10..20)), Some(0..2));
        assert_eq!(overlap(&(5..12), &(12..20)), None);
        assert_eq!(overlap(&(0..0), &(0..10)), None);
    }
}
