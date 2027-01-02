//! Tabs and panes: starting mintty, adopting its window, closing it.

use std::mem::{size_of, zeroed};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::closing::close_panes;
use crate::commands::*;
use crate::diff_view::{self, DiffView};
use crate::folders::*;
use crate::github_view;
use crate::layout::*;
use crate::list_page::Page;
use crate::paint::*;
use crate::session;
use crate::status::*;
use crate::win::*;
use crate::wsl::*;

pub(crate) const MAX_PANES: usize = 6;

/// One terminal: a mintty process and its window.
pub(crate) struct Pane {
    pub(crate) profile: Profile,
    pub(crate) child: Child,
    pub(crate) hwnd: HWND, // mintty window, null until it shows up
    // Job object holding mintty and everything started in it, so a
    // force-kill also takes down native programs (java, node, …) that
    // msys signals don't reach. Null if the job could not be set up.
    job: HANDLE,
    pub(crate) title: String,
    pub(crate) cwd: Option<String>, // folder the shell was last seen in; None = where it starts
    run_file: Option<PathBuf>, // where fast-rc.sh keeps the command that runs
    to_type: Option<String>, // for the first prompt
    started: Instant,
}

impl Pane {
    /// Kill mintty and every process started from this pane.
    pub(crate) fn kill_tree(&mut self) {
        if !self.job.is_null() {
            unsafe { TerminateJobObject(self.job, 1) };
        } else {
            let _ = self.child.kill();
        }
    }
    /// Command that runs in the shell, or that waits at its first prompt.
    pub(crate) fn command(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.run_file.as_ref()?).ok()?;
        (!text.is_empty()).then_some(text)
    }
    /// Tell mintty to close; it hangs up bash. See closing.rs for asking first.
    pub(crate) fn close(&mut self) {
        if self.hwnd.is_null() {
            self.kill_tree();
        } else {
            unsafe { PostMessageW(self.hwnd, WM_CLOSE, 0, 0) };
        }
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        if let Some(f) = &self.run_file {
            let _ = std::fs::remove_file(f);
        }
        if !self.job.is_null() {
            unsafe { CloseHandle(self.job) };
        }
    }
}

/// A home tab has no panes; a terminal tab shows 1 to MAX_PANES panes.
pub(crate) struct Tab {
    pub(crate) panes: Vec<Pane>,
    pub(crate) focus: usize, // pane that has (or last had) the keyboard
    pub(crate) xs: Vec<f32>, // column borders as fractions of the width (empty = even)
    pub(crate) ys: Vec<f32>, // per column, where its two panes meet (empty = halves)
    pub(crate) list: Option<(Page, i32)>, // home tab showing a list page, scrolled this far
    pub(crate) home_scroll: i32, // home page; painting keeps it inside the page
    pub(crate) diff: Option<DiffView>, // shows what changed in a git folder instead of the home page
    pub(crate) pinned: bool, // pinned tabs come first and don't close by accident
}

impl Tab {
    pub(crate) fn home() -> Tab {
        Tab { panes: Vec::new(), focus: 0, xs: Vec::new(), ys: Vec::new(), list: None, home_scroll: 0, diff: None, pinned: false }
    }
    pub(crate) fn is_home(&self) -> bool {
        self.panes.is_empty()
    }
    pub(crate) fn pane(&self) -> Option<&Pane> {
        self.panes.get(self.focus).or(self.panes.first())
    }
    pub(crate) fn profile(&self) -> Option<&Profile> {
        self.pane().map(|p| &p.profile)
    }
    /// Window of the focused pane; null for home or while starting.
    pub(crate) fn hwnd(&self) -> HWND {
        self.pane().map_or(null_mut(), |p| p.hwnd)
    }
    pub(crate) fn title(&self) -> &str {
        match self.pane() {
            None => self.diff.as_ref().map_or("홈", |d| &d.title),
            Some(p) if p.title.is_empty() => p.profile.label(),
            Some(p) => &p.title,
        }
    }
    pub(crate) fn kill_tree(&mut self) {
        for p in &mut self.panes {
            p.kill_tree();
        }
    }
}

/// Resume every thread of a process created with CREATE_SUSPENDED.
pub(crate) fn resume_process(pid: u32) {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return;
        }
        let mut te: THREADENTRY32 = zeroed();
        te.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut ok = Thread32First(snap, &mut te);
        while ok != 0 {
            if te.th32OwnerProcessID == pid {
                let th = OpenThread(THREAD_SUSPEND_RESUME, 0, te.th32ThreadID);
                if !th.is_null() {
                    ResumeThread(th);
                    CloseHandle(th);
                }
            }
            ok = Thread32Next(snap, &mut te);
        }
        CloseHandle(snap);
    }
}

/// Start a terminal. `slot` is a home tab to turn into the terminal;
/// with `None` a new tab is appended.
pub(crate) fn start_term(slot: Option<usize>, profile: Profile, cwd: Option<&str>) {
    start_term_with(slot, profile, cwd, &[]);
}

/// start_term with more environment variables; false if it didn't start.
pub(crate) fn start_term_with(slot: Option<usize>, profile: Profile, cwd: Option<&str>, env: &[(&str, &str)]) -> bool {
    let Some(pane) = spawn_pane(profile, cwd, env, None) else { return false };
    let a = app();
    let mut tab = Tab { panes: vec![pane], ..Tab::home() };
    match slot.filter(|&i| a.tabs.get(i).is_some_and(Tab::is_home)) {
        Some(i) => {
            tab.pinned = a.tabs[i].pinned;
            a.tabs[i] = tab;
            a.active = i;
        }
        None => {
            a.tabs.push(tab);
            a.active = a.tabs.len() - 1;
        }
    }
    layout();
    refresh();
    true
}

/// Folder with the run_file of every pane.
pub(crate) fn run_dir() -> PathBuf {
    app().data_dir.join("run")
}

/// Launch mintty for `profile`; its window is adopted later by poll().
/// `typed` waits at the first prompt of Git Bash, without Enter.
pub(crate) fn spawn_pane(profile: Profile, cwd: Option<&str>, extra: &[(&str, &str)], typed: Option<&str>) -> Option<Pane> {
    if let Profile::Wsl(distro) = &profile {
        ensure_wsl_access(distro);
    }
    let a = app();
    let mut cmd = Command::new(&a.mintty);
    // started suspended so it joins the tab's job before it can spawn anything
    cmd.creation_flags(CREATE_SUSPENDED);
    // Environment variables as Windows has them now, not as they were when
    // bashtab started: a variable changed in System Properties or with setx
    // shows up in the next tab without restarting bashtab.
    if let Some(env) = fresh_env() {
        cmd.env_clear().envs(env);
    }
    cmd.envs(extra.iter().copied());
    cmd.args(["--nodaemon", "-w", "hide", "-B", "void", "-o", "SwitchShortcuts=no", "-o", "CtrlShiftShortcuts=yes"])
        .args(["-o", "ConfirmExit=no"]) // closing.rs asks, once for all windows
        .args(["-t", &profile.title()]);
    if !a.term_font.is_empty() {
        cmd.args(["-o", &format!("Font={}", a.term_font), "-o", &format!("FontHeight={}", a.term_size)]);
    }
    let mut run_file = None;
    match &profile {
        Profile::GitBash => {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let file = run_dir().join(format!("{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
            let _ = std::fs::create_dir_all(run_dir());
            let _ = std::fs::write(&file, typed.unwrap_or(""));
            cmd.env("BASHTAB_RUN", file.to_string_lossy().replace('\\', "/"));
            run_file = Some(file);
            cmd.current_dir(cwd.unwrap_or(&a.home))
                .args(["/usr/bin/bash", "--noprofile", "--rcfile", &a.rc, "-i"])
                .env("MSYSTEM", "MINGW64")
                .env("BASHTAB_RECENT", recent_log().to_string_lossy().replace('\\', "/"))
                .env("CHERE_INVOKING", "1");
            if a.utf8_console {
                cmd.env("BASHTAB_CODEPAGE", "65001"); // fast-rc.sh runs chcp
            }
        }
        Profile::Wsl(distro) => {
            // -h error: keep the tab open to show why WSL failed to start.
            // The --cd value is quoted so mintty's cygwin command-line globbing
            // leaves it alone; forward slashes avoid a trailing \" escape.
            let dir = cwd.map(|c| c.replace('\\', "/")).unwrap_or_else(|| "~".into());
            cmd.current_dir(&a.home)
                .args(["-h", "error", &a.wsl, "-d", distro, "--cd"])
                .raw_arg(format!("\"{dir}\""))
                .env("MSYS_NO_PATHCONV", "1"); // a Linux folder is not one under Git's root
        }
        Profile::Ssh(host) | Profile::Sftp(host) => {
            let sftp = matches!(profile, Profile::Sftp(_));
            let downloads = std::path::Path::new(&a.home).join("Downloads");
            if sftp {
                cmd.env("BASHTAB_SFTP", "1");
            } else {
                cmd.env_remove("BASHTAB_SFTP");
            }
            // the name goes through the environment, where nothing expands it
            cmd.current_dir(if sftp && downloads.is_dir() { downloads } else { a.home.clone().into() })
                .args(["/usr/bin/bash", "--noprofile", "--norc", &a.ssh_script])
                .env_remove("BASH_ENV")
                .env("MSYSTEM", "MINGW64")
                .env("BASHTAB_SSH_HOST", host);
        }
    }
    match cmd.spawn() {
        Ok(child) => {
            let job = unsafe {
                let job = CreateJobObjectW(null(), null());
                if !job.is_null() && AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) == 0 {
                    CloseHandle(job);
                    null_mut()
                } else {
                    job
                }
            };
            resume_process(child.id());
            dlog(&format!("spawned pid {} ({}) cwd={cwd:?} job={}", child.id(), profile.label(), !job.is_null()));
            Some(Pane { title: profile.title(), cwd: cwd.map(String::from), to_type: run_file.as_ref().and(typed).map(String::from), run_file, profile, child, hwnd: null_mut(), job, started: Instant::now() })
        }
        Err(e) => {
            message_box(&format!("mintty 실행 실패: {e}"));
            None
        }
    }
}

/// fresh_env, or else the environment bashtab was started with.
pub(crate) fn current_env() -> Vec<(String, String)> {
    let own = || std::env::vars_os().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())).collect();
    fresh_env().unwrap_or_else(own)
}

/// The user's environment as a fresh logon would get it (registry user +
/// system variables, expanded), like Explorer builds for a new program.
fn fresh_env() -> Option<Vec<(String, String)>> {
    use windows_sys::Win32::Security::{TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_QUERY};
    use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    unsafe {
        let mut tok: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_IMPERSONATE, &mut tok) == 0 {
            return None;
        }
        let mut block: *mut core::ffi::c_void = null_mut();
        let ok = CreateEnvironmentBlock(&mut block, tok, 0);
        CloseHandle(tok);
        if ok == 0 || block.is_null() {
            return None;
        }
        // NAME=value entries, each ending in a NUL, then one more NUL
        let mut out = Vec::new();
        let mut p = block as *const u16;
        loop {
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            if n == 0 {
                break;
            }
            let entry = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            // skip the hidden per-drive "=C:=C:\..." entries
            if let Some((k, v)) = entry.split_once('=').filter(|(k, _)| !k.is_empty()) {
                out.push((k.to_string(), v.to_string()));
            }
            p = p.add(n + 1);
        }
        DestroyEnvironmentBlock(block);
        dlog(&format!("fresh env: {} vars", out.len()));
        (!out.is_empty()).then_some(out)
    }
}

/// Folder for `wsl --cd` from a title like "me@pc: ~/work", which Ubuntu's and
/// Debian's bash show. None for other titles, and for those of another
/// computer (ssh inside WSL).
fn wsl_dir(title: &str, pc: &str) -> Option<String> {
    let (who, dir) = title.trim().split_once(": ")?;
    let (user, host) = who.split_once('@')?;
    if pc.is_empty() || user.contains([' ', '/']) || !host.to_lowercase().starts_with(&pc.to_lowercase()) {
        return None;
    }
    if dir.contains('"') {
        return None; // ends the quotes around it
    }
    if let Some(rest) = dir.strip_prefix("~/") {
        let home = if user == "root" { "/root".into() } else { format!("/home/{user}") };
        return Some(format!("{home}/{rest}"));
    }
    (dir == "~" || dir.starts_with('/')).then(|| dir.to_string())
}

/// Folder a pane's shell is in, if its title says so. Programs change the
/// title while they run.
fn title_dir(p: &Pane) -> Option<String> {
    match p.profile {
        Profile::GitBash => pane_cwd(p),
        Profile::Wsl(_) => wsl_dir(&p.title, &std::env::var("COMPUTERNAME").unwrap_or_default()),
        Profile::Ssh(_) | Profile::Sftp(_) => None,
    }
}

/// Folder a Git Bash pane is in, from its title (it shows `\w`).
fn pane_cwd(p: &Pane) -> Option<String> {
    if p.profile != Profile::GitBash {
        return None;
    }
    let t = p.title.trim();
    let dir = if t == "~" {
        app().home.clone()
    } else if let Some(rest) = t.strip_prefix("~/") {
        format!("{}\\{}", app().home, rest.replace('/', "\\"))
    } else if t.starts_with('/') {
        msys_to_windows(t)
    } else {
        return None;
    };
    Path::new(&dir).is_dir().then_some(dir)
}

/// Show tab `i` as `n` panes (1..=MAX_PANES): new panes start the focused
/// pane's shell in its folder; extra panes are asked to close.
pub(crate) fn split_tab(i: usize, n: usize) {
    let n = n.clamp(1, MAX_PANES);
    let a = app();
    let Some(t) = a.tabs.get_mut(i) else { return };
    let Some(src) = t.pane() else { return };
    let (profile, cwd) = (src.profile.clone(), pane_cwd(src));
    if t.panes.len() > n {
        // keep the focused pane, close the rest from the end
        let keep = t.focus.min(t.panes.len() - 1);
        let mut extra = t.panes.len() - n;
        let mut close = Vec::new();
        for j in (0..t.panes.len()).rev() {
            if extra == 0 {
                break;
            }
            if j != keep {
                close.push(t.panes[j].child.id());
                extra -= 1;
            }
        }
        close_panes(&close);
        return;
    }
    while t.panes.len() < n {
        let Some(p) = spawn_pane(profile.clone(), cwd.as_deref(), &[], None) else { break };
        t.panes.push(p);
        t.focus = t.panes.len() - 1;
    }
    a.active = i;
    layout();
    refresh();
}

pub(crate) fn spawn_tab(profile: Profile) {
    start_term(None, profile, None);
}

pub(crate) fn new_home_tab() {
    let a = app();
    a.distros = wsl_distros();
    a.tabs.push(Tab::home());
    activate(a.tabs.len() - 1);
}

unsafe extern "system" fn find_cb(hwnd: HWND, lp: LPARAM) -> BOOL {
    let data = &mut *(lp as *mut (u32, HWND));
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == data.0 && GetWindow(hwnd, GW_OWNER).is_null() {
        let mut cls = [0u16; 32];
        let n = GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32);
        if String::from_utf16_lossy(&cls[..n.max(0) as usize]) == "mintty" {
            data.1 = hwnd;
            return 0;
        }
    }
    1
}

fn find_mintty_window(pid: u32) -> HWND {
    let mut data: (u32, HWND) = (pid, null_mut());
    unsafe { EnumWindows(Some(find_cb), &mut data as *mut _ as LPARAM) };
    data.1
}

/// Turn mintty's (hidden, borderless) top-level window into a child of ours.
fn adopt(hwnd: HWND) {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let style = (style
            & !(WS_POPUP | WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX))
            | WS_CHILD;
        SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32
            & !(WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_DLGMODALFRAME);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);
        SetParent(hwnd, app().main);
    }
}

fn window_title(hwnd: HWND) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    // mintty pads its title with spaces
    String::from_utf16_lossy(&buf[..n.max(0) as usize]).trim_end().to_string()
}

/// Make the active tab's mintty windows repaint, in case they missed a
/// paint while the window was covered or minimized.
pub(crate) fn redraw_active() {
    let a = app();
    let Some(t) = a.tabs.get(a.active) else { return };
    for p in t.panes.iter().filter(|p| !p.hwnd.is_null()) {
        unsafe { RedrawWindow(p.hwnd, null(), null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN) };
    }
}

pub(crate) fn focus_active() {
    let a = app();
    let Some(t) = a.tabs.get(a.active) else { return };
    unsafe {
        if !t.hwnd().is_null() {
            SetFocus(t.hwnd());
        } else if GetFocus() != a.main {
            SetFocus(a.main);
        }
    }
}

/// Which pane has the keyboard: mintty takes focus on its own when clicked,
/// so ask the (shared) input queue. Returns true if it changed.
fn track_pane_focus() -> bool {
    let a = app();
    let Some(t) = a.tabs.get_mut(a.active) else { return false };
    if t.panes.len() < 2 {
        return false;
    }
    let focused = unsafe {
        let mut gti: GUITHREADINFO = zeroed();
        gti.cbSize = size_of::<GUITHREADINFO>() as u32;
        if GetGUIThreadInfo(0, &mut gti) == 0 {
            return false;
        }
        gti.hwndFocus
    };
    match t.panes.iter().position(|p| !p.hwnd.is_null() && (p.hwnd == focused || unsafe { IsChild(p.hwnd, focused) } != 0)) {
        Some(j) if j != t.focus => {
            t.focus = j;
            true
        }
        _ => false,
    }
}

pub(crate) fn activate(i: usize) {
    let a = app();
    if i >= a.tabs.len() {
        return;
    }
    a.active = i;
    if a.tabs[i].is_home() {
        update_recent();
        read_branches();
    }
    layout();
    focus_active();
    refresh();
    github_view::shown();
    diff_view::shown();
}

pub(crate) fn spawn_default_wsl() {
    let a = app();
    a.distros = wsl_distros();
    match a.distros.first().cloned() {
        Some(d) => spawn_tab(Profile::Wsl(d)),
        None => message_box("설치된 WSL 배포판이 없습니다.\n`wsl --install`로 설치할 수 있습니다."),
    }
}

/// Make the shell in terminal tab `i` (its focused pane) cd to `path` by
/// typing the command.
pub(crate) fn cd_in_tab(i: usize, path: &str) {
    let Some(t) = app().tabs.get(i) else { return };
    let dir = match t.profile() {
        Some(Profile::GitBash) => path.replace('\\', "/"),
        Some(Profile::Wsl(_)) => {
            let b = path.as_bytes();
            if b.len() < 2 || b[1] != b':' {
                return; // no /mnt path for UNC folders
            }
            let rest = path[2..].replace('\\', "/");
            format!("/mnt/{}{}", (b[0] as char).to_ascii_lowercase(), rest.trim_end_matches('/'))
        }
        Some(Profile::Ssh(_) | Profile::Sftp(_)) | None => return,
    };
    type_in_tab(i, &format!("cd '{}'", dir.replace('\'', r"'\''")), true);
}

/// Type `text` on the prompt line of terminal tab `i`'s focused pane
/// (Ctrl+E Ctrl+U first clears whatever is there), pressing Enter if `run`.
pub(crate) fn type_in_tab(i: usize, text: &str, run: bool) {
    let Some(t) = app().tabs.get(i) else { return };
    let hwnd = t.hwnd();
    if hwnd.is_null() {
        return;
    }
    type_into(hwnd, &format!("\x05\x15{text}{}", if run { "\r" } else { "" }));
}

fn type_into(hwnd: HWND, text: &str) {
    for c in text.encode_utf16() {
        unsafe { PostMessageW(hwnd, WM_CHAR, c as WPARAM, 0) };
    }
}

pub(crate) fn cycle(delta: isize) {
    let a = app();
    let n = a.tabs.len() as isize;
    if n > 0 {
        activate(((a.active as isize + delta).rem_euclid(n)) as usize);
    }
}

pub(crate) fn close_tab(i: usize) {
    let a = app();
    let Some(t) = a.tabs.get_mut(i) else { return };
    if t.is_home() {
        // back to the terminal it was opened from
        if t.diff.is_some() && i == a.active && i > 0 {
            a.active -= 1;
        }
        remove_tab(i);
    } else {
        let pids: Vec<u32> = t.panes.iter().map(|p| p.child.id()).collect();
        close_panes(&pids);
    }
}

/// Close a tab with a shortcut or the middle button. Pinned tabs only close
/// from their menu.
pub(crate) fn quick_close(i: usize) {
    if app().tabs.get(i).is_some_and(|t| !t.pinned) {
        close_tab(i);
    }
}

/// Pin tab `i` (after the tabs pinned before) or let it go (before the others).
pub(crate) fn toggle_pin(i: usize) {
    let a = app();
    if i >= a.tabs.len() {
        return;
    }
    let mut tab = a.tabs.remove(i);
    tab.pinned = !tab.pinned;
    let to = pinned_tabs();
    a.tabs.insert(to, tab);
    a.active = index_after_move(a.active, i, to);
    layout();
    focus_active();
    refresh();
}

/// Where the tab at `k` is once the tab at `from` has moved to `to`.
fn index_after_move(k: usize, from: usize, to: usize) -> usize {
    if k == from {
        return to;
    }
    let k = if k > from { k - 1 } else { k };
    if k >= to { k + 1 } else { k }
}

/// Kill everything in the tab's focused pane and start the same shell
/// again in its place.
pub(crate) fn restart_tab(i: usize) {
    let a = app();
    let Some(t) = a.tabs.get_mut(i) else { return };
    let j = t.focus.min(t.panes.len().saturating_sub(1));
    let Some(old) = t.panes.get_mut(j) else { return };
    let profile = old.profile.clone();
    old.kill_tree();
    if let Some(p) = spawn_pane(profile, None, &[], None) {
        t.panes[j] = p;
    }
    layout();
    refresh();
}

fn remove_tab(i: usize) {
    let a = app();
    a.tabs.remove(i);
    if a.tabs.is_empty() {
        session::finish();
        unsafe { DestroyWindow(a.main) };
        return;
    }
    if i < a.active || a.active >= a.tabs.len() {
        a.active = a.active.saturating_sub(1);
    }
    activate(a.active);
}

/// Adopt newly created mintty windows, track titles, drop exited tabs.
pub(crate) fn poll() {
    let a = app();
    let mut changed = false;
    let mut relayout = false;
    load_commands();
    if a.status_bar && a.stats.at.is_none_or(|t| t.elapsed().as_millis() >= 1000) {
        sample_stats();
        let r = status_rect();
        unsafe { InvalidateRect(a.main, &r, 0) };
    }

    for p in a.tabs.iter_mut().flat_map(|t| t.panes.iter_mut()) {
        if p.hwnd.is_null() {
            let h = find_mintty_window(p.child.id());
            if !h.is_null() {
                dlog(&format!("adopt pid {} hwnd {:?}", p.child.id(), h));
                adopt(h);
                p.hwnd = h;
                p.title = window_title(h);
                p.cwd = title_dir(p).or(p.cwd.take());
                relayout = true;
                changed = true;
            } else if p.started.elapsed().as_secs() > 60 {
                let _ = p.child.kill();
            }
        } else {
            let title = window_title(p.hwnd);
            if title != p.title {
                p.title = title;
                p.cwd = title_dir(p).or(p.cwd.take());
                changed = true;
            }
        }
        // the prompt sets the title; ~/.bashrc may have one that doesn't
        if p.to_type.is_some() && !p.hwnd.is_null() && (title_dir(p).is_some() || p.started.elapsed().as_secs() >= 10) {
            type_into(p.hwnd, &p.to_type.take().unwrap_or_default());
        }
    }
    if track_pane_focus() {
        changed = true;
    }

    let mut i = 0;
    while i < a.tabs.len() {
        let t = &mut a.tabs[i];
        let before = t.panes.len();
        t.panes.retain_mut(|p| {
            let dead = matches!(p.child.try_wait(), Ok(Some(_))) || (!p.hwnd.is_null() && unsafe { IsWindow(p.hwnd) } == 0);
            !dead
        });
        if t.panes.len() != before {
            t.focus = t.focus.min(t.panes.len().saturating_sub(1));
            changed = true;
            relayout = true;
        }
        if before > 0 && t.panes.is_empty() {
            dlog(&format!("tab {i} dead"));
            if a.drag.take().is_some() {
                unsafe { ReleaseCapture() };
            }
            a.tabs.remove(i);
            if i < a.active {
                a.active -= 1;
            }
            changed = true;
            relayout = true;
        } else {
            i += 1;
        }
    }

    if a.tabs.is_empty() {
        session::finish();
        unsafe { DestroyWindow(a.main) };
        return;
    }
    a.active = a.active.min(a.tabs.len() - 1);
    if relayout {
        layout();
        focus_active();
    } else if out_of_place() {
        // give up after a while on a window that won't take its place
        a.misfits += 1;
        if a.misfits <= 20 {
            dlog("pane out of place");
            layout();
            redraw_active();
        }
    } else {
        a.misfits = 0;
    }
    if changed {
        refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsl_folder_from_title() {
        let dir = |t| wsl_dir(t, "MY-PC");
        assert_eq!(dir("me@my-pc: ~").as_deref(), Some("~"));
        assert_eq!(dir("me@my-pc: ~/a b").as_deref(), Some("/home/me/a b"));
        assert_eq!(dir("root@MY-PC: ~/x").as_deref(), Some("/root/x"));
        assert_eq!(dir("me@my-pc: /mnt/d/work").as_deref(), Some("/mnt/d/work"));
        assert_eq!(dir("me@server: /srv"), None);
        assert_eq!(dir("Ubuntu"), None);
        assert_eq!(dir("vim: a@b"), None);
    }

    #[test]
    fn active_tab_follows_a_move() {
        for n in 1..6 {
            for (from, to) in (0..n).flat_map(|f| (0..n).map(move |t| (f, t))) {
                let mut v: Vec<usize> = (0..n).collect();
                let x = v.remove(from);
                v.insert(to, x);
                for k in 0..n {
                    assert_eq!(v[index_after_move(k, from, to)], k, "{from} -> {to}");
                }
            }
        }
    }
}
