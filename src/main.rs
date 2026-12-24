#![windows_subsystem = "windows"]

//! bashtab: a tab strip that hosts Git for Windows' own mintty windows.
//! Each terminal tab is a real mintty process whose window is re-parented
//! into ours; the home tab is drawn by us. The system title bar is replaced
//! by the tab strip (Chrome style).

mod convert;
mod pdf;
mod repos;
mod repos_view;
mod win;

use std::mem::{size_of, zeroed};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::ptr::{null, null_mut};
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use win::*;
use win::{WM_MOUSELEAVE, WM_NCMOUSELEAVE};

/// Startup script that replaces /etc/profile without spawning processes.
const FAST_RC: &str = include_str!("../fast-rc.sh");

const TIMER_POLL: usize = 1;
const HK_NEW: i32 = 1;
const HK_CLOSE: i32 = 2;
const HK_NEXT: i32 = 3;
const HK_PREV: i32 = 4;
const HK_NEW_WSL: i32 = 5;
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
const HK_PANE_ADD: i32 = 6;
pub(crate) const MAX_PANES: usize = 6;
pub(crate) const MENU_FONT: usize = 1000; // MENU_FONT + font index
pub(crate) const MENU_WSL: usize = 100; // MENU_WSL + distro index
const MENU_GO: usize = 2000; // MENU_GO + index into jump_folders()
pub(crate) const MENU_GO_TAB: usize = 3000; // MENU_GO_TAB + tab index
const HK_TAB: i32 = 10; // HK_TAB + 1..=9

pub(crate) const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

pub(crate) const C_BAR: u32 = rgb(32, 32, 32);
pub(crate) const C_ACTIVE: u32 = rgb(14, 14, 16); // active tab + home background
pub(crate) const C_HOVER: u32 = rgb(46, 46, 50);
const C_CLOSE_HOVER: u32 = rgb(80, 80, 84);
const C_CAPTION_CLOSE: u32 = rgb(196, 43, 28);
pub(crate) const C_SEP: u32 = rgb(62, 62, 66);
pub(crate) const C_ACCENT: u32 = rgb(241, 78, 50);
pub(crate) const C_TEXT: u32 = rgb(240, 240, 240);
pub(crate) const C_DIM: u32 = rgb(150, 150, 156);
pub(crate) const C_FAINT: u32 = rgb(100, 100, 106);
const C_TERM_BG: u32 = rgb(0, 0, 0);
const C_WSL: u32 = rgb(170, 110, 230);
pub(crate) const C_CARD: u32 = rgb(28, 28, 32);
pub(crate) const C_CARD_HOVER: u32 = rgb(40, 40, 46);
pub(crate) const C_CARD_EDGE: u32 = rgb(48, 48, 54);

#[derive(Clone, PartialEq)]
pub(crate) enum Profile {
    GitBash,
    Wsl(String), // distribution name
}

impl Profile {
    pub(crate) fn label(&self) -> &str {
        match self {
            Profile::GitBash => "Git Bash",
            Profile::Wsl(d) => d,
        }
    }
}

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
    /// Ask mintty to close (it hangs up bash, or asks first if something runs).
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
    pub(crate) repos: Option<i32>, // home tab showing the repository list, scrolled this far
}

impl Tab {
    pub(crate) fn home() -> Tab {
        Tab { panes: Vec::new(), focus: 0, xs: Vec::new(), ys: Vec::new(), repos: None }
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
            None => "새 탭",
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
fn resume_process(pid: u32) {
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

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Hit {
    None,
    Tab(usize),
    Close(usize),
    Plus,
    Menu,
    Min,
    Max,
    CloseWin,
    Home(usize), // index into App::home_items
    Cmds,        // command panel toggle in the tab bar
    Split,       // pane layout picker in the tab bar
    Sash(Sash),  // border between panes, dragged to resize them
    Cmd(usize),  // index into App::cmds
    CmdEdit,
}

/// A draggable border: between columns `k` and `k+1`, or between the two
/// panes stacked in column `c`.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Sash {
    Col(usize),
    Row(usize),
}

#[derive(Clone)]
pub(crate) enum HomeItem {
    Profile(Profile),
    Fav(usize),
    AddFav,
    Recent(usize),
    FontPick,
    FontSmaller,
    FontBigger,
    Convert(Tool),
    ReposOpen,
    ReposClose,
    ReposScan,
    Repo(usize), // index into App::repos.list
}

pub(crate) struct Fonts {
    pub(crate) ui: HFONT,
    pub(crate) bold: HFONT,
    pub(crate) title: HFONT,
    pub(crate) small: HFONT,
    pub(crate) mono: HFONT,
    pub(crate) icons: HFONT,
}

pub(crate) struct App {
    pub(crate) main: HWND,
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active: usize,
    pub(crate) mintty: String,
    pub(crate) wsl: String,
    pub(crate) distros: Vec<String>, // default distribution first
    pub(crate) favorites: Vec<String>,
    pub(crate) recent: Vec<String>, // most recent first
    pub(crate) repos: repos_view::Repos,
    pub(crate) cmds: Vec<(String, String)>, // (name, command) from commands.txt
    pub(crate) cmds_mtime: Option<std::time::SystemTime>,
    pub(crate) cmds_open: bool, // panel shown beside terminal tabs
    pub(crate) cmds_scroll: i32, // may be past the end; read it with cmds_scroll()
    pub(crate) wheel_rest: i32, // wheel movement too small to scroll a pixel yet
    // Git Bash panes switch their console to code page 65001, so Windows
    // programs (java, …) that print UTF-8 show up right instead of being read
    // as the system code page (949 on Korean Windows).
    pub(crate) utf8_console: bool,
    pub(crate) status_bar: bool, // thin bar at the bottom with CPU, memory, disk, clock
    pub(crate) stats: Stats,
    pub(crate) term_font: String, // passed to mintty as Font=; empty = mintty's own setting
    pub(crate) term_size: i32,    // points, mintty FontHeight=
    pub(crate) rc: String,
    pub(crate) home: String,
    pub(crate) data_dir: PathBuf,
    pub(crate) dpi: u32,
    pub(crate) fonts: Fonts,
    pub(crate) icon_face: &'static str,
    pub(crate) hover: Hit,
    pub(crate) pressed: Hit,
    pub(crate) tracking: bool,
    pub(crate) tracking_nc: bool,
    pub(crate) closing: bool, // window close requested, waiting for tabs to exit
    pub(crate) focused: bool,
    pub(crate) home_items: Vec<(RECT, HomeItem)>, // rebuilt on every paint of the home tab
    pub(crate) drag: Option<Drag>,
    pub(crate) resize: Option<Sash>, // pane border being dragged
    pub(crate) converting: Option<Tool>, // the image conversion running (one at a time)
}

/// A tab being dragged to a new position.
pub(crate) struct Drag {
    pub(crate) idx: usize,  // current index of the dragged tab
    pub(crate) grab: i32,   // cursor x minus the tab's left edge at press
    pub(crate) start: i32,  // cursor x at press
    pub(crate) x: i32,      // latest cursor x
    pub(crate) moving: bool, // past the drag threshold
    // The tab that was showing before the press (by its first pane's pid,
    // since indices shift while tabs move): dragging down onto the terminal
    // shows it again, and dropping there splits it with the dragged tab.
    pub(crate) into: Option<u32>,
    pub(crate) drop: Option<usize>, // pane index the dragged panes would be inserted at
}

// Single-threaded Win32 UI; the window procedure is the only user.
pub(crate) static mut APP: *mut App = null_mut();

pub(crate) fn app() -> &'static mut App {
    unsafe { &mut *APP }
}

pub(crate) fn scale(v: i32) -> i32 {
    v * app().dpi as i32 / 96
}

/// Installed WSL distributions (default first), read from the registry
/// so no wsl.exe process is needed.
pub(crate) fn wsl_distros() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let base = wide(r"Software\Microsoft\Windows\CurrentVersion\Lxss");
        let mut key: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, base.as_ptr(), 0, KEY_READ, &mut key) != ERROR_SUCCESS {
            return out;
        }
        let default = reg_string(key, "", "DefaultDistribution").unwrap_or_default();
        for i in 0.. {
            let mut name = [0u16; 128];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(key, i, name.as_mut_ptr(), &mut len, null(), null_mut(), null_mut(), null_mut())
                != ERROR_SUCCESS
            {
                break;
            }
            let sub = String::from_utf16_lossy(&name[..len as usize]);
            match reg_string(key, &sub, "DistributionName") {
                Some(d) if d.starts_with("docker-desktop") => {}
                Some(d) if sub.eq_ignore_ascii_case(&default) => out.insert(0, d),
                Some(d) => out.push(d),
                None => {}
            }
        }
        RegCloseKey(key);
    }
    out
}

/// Disk image of a WSL 2 distribution, if it has one.
fn wsl_vhdx(distro: &str) -> Option<PathBuf> {
    unsafe {
        let base = wide(r"Software\Microsoft\Windows\CurrentVersion\Lxss");
        let mut key: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, base.as_ptr(), 0, KEY_READ, &mut key) != ERROR_SUCCESS {
            return None;
        }
        let mut found = None;
        for i in 0.. {
            let mut name = [0u16; 128];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(key, i, name.as_mut_ptr(), &mut len, null(), null_mut(), null_mut(), null_mut())
                != ERROR_SUCCESS
            {
                break;
            }
            let sub = String::from_utf16_lossy(&name[..len as usize]);
            if reg_string(key, &sub, "DistributionName").as_deref() == Some(distro) {
                if let Some(base) = reg_string(key, &sub, "BasePath") {
                    let file = reg_string(key, &sub, "VhdFileName").unwrap_or_else(|| "ext4.vhdx".into());
                    found = Some(Path::new(base.trim_start_matches(r"\\?\")).join(file));
                }
                break;
            }
        }
        RegCloseKey(key);
        found.filter(|p| p.exists())
    }
}

/// WSL has to rewrite the disk image's ACL to mount it, so the user needs
/// WRITE_DAC on it. That is missing when the distro was imported or moved
/// from an elevated shell (owner BUILTIN\Administrators), and WSL then fails
/// with Wsl/Service/CreateInstance/MountDisk/HCS/E_ACCESSDENIED.
fn can_write_dac(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    const WRITE_DAC: u32 = 0x0004_0000;
    std::fs::OpenOptions::new().access_mode(WRITE_DAC).open(path).is_ok()
}

/// Before starting a WSL tab, offer to take ownership of a disk image WSL
/// could not mount (one UAC prompt). Declining just starts the tab, which
/// then shows WSL's own error.
pub(crate) fn ensure_wsl_access(distro: &str) {
    let Some(vhdx) = wsl_vhdx(distro) else { return };
    if can_write_dac(&vhdx) {
        return;
    }
    let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
        (Ok(d), Ok(u)) => format!(r"{d}\{u}"),
        (_, Ok(u)) => u,
        _ => return,
    };
    let path = vhdx.to_string_lossy();
    let ask = format!(
        "WSL 배포판 '{distro}'의 디스크 파일에 권한이 없어 시작하지 못합니다.\n\
         (Wsl/Service/CreateInstance/MountDisk/HCS/E_ACCESSDENIED)\n\n{path}\n\n\
         관리자 권한으로 이 파일의 소유자를 {user}(으)로 바꿀까요?"
    );
    let yes = unsafe {
        MessageBoxW(app().main, wide(&ask).as_ptr(), wide("bashtab").as_ptr(), MB_YESNO | MB_ICONWARNING)
    } == IDYES;
    if !yes {
        return;
    }
    let params = format!("/c icacls \"{path}\" /setowner \"{user}\" /C && icacls \"{path}\" /grant \"{user}:F\" /C");
    let (verb, file, params) = (wide("runas"), wide("cmd.exe"), wide(&params));
    unsafe {
        let mut sei: SHELLEXECUTEINFOW = zeroed();
        sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        sei.hwnd = app().main;
        sei.lpVerb = verb.as_ptr();
        sei.lpFile = file.as_ptr();
        sei.lpParameters = params.as_ptr();
        sei.nShow = SW_HIDE;
        if ShellExecuteExW(&mut sei) == 0 {
            return; // UAC cancelled
        }
        if !sei.hProcess.is_null() {
            WaitForSingleObject(sei.hProcess, 30_000);
            CloseHandle(sei.hProcess);
        }
    }
    let ok = can_write_dac(&vhdx);
    dlog(&format!("wsl access fix for {distro}: ok={ok}"));
    if !ok {
        message_box(&format!(
            "권한을 바꾸지 못했습니다.\n관리자 PowerShell에서 실행해 주세요:\n\nicacls \"{path}\" /setowner \"{user}\""
        ));
    }
}

/// Git for Windows root: installer registry keys, common install dirs,
/// Scoop's PortableGit, then any `git.exe` on PATH (…\cmd or …\bin).
/// `BASHTAB_GIT_DIR` overrides the search (e.g. a PortableGit folder).
fn git_dir() -> String {
    if let Some(p) = std::env::var_os("BASHTAB_GIT_DIR").filter(|p| !p.is_empty()) {
        return p.to_string_lossy().trim_end_matches(['\\', '/']).to_string();
    }
    let has_mintty = |p: &Path| p.join(r"usr\bin\mintty.exe").exists();
    // HKLM for an all-users install, HKCU for a per-user (non-admin) one.
    for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        if let Some(p) = reg_string(hive, "SOFTWARE\\GitForWindows", "InstallPath") {
            if has_mintty(Path::new(&p)) {
                return p;
            }
        }
    }
    let mut candidates: Vec<PathBuf> = vec![r"C:\Program Files\Git".into(), r"C:\Program Files (x86)\Git".into()];
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        candidates.push(Path::new(&local).join(r"Programs\Git"));
    }
    if let Ok(home) = std::env::var("USERPROFILE") {
        candidates.push(Path::new(&home).join(r"scoop\apps\git\current"));
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            if dir.join("git.exe").exists() {
                if let Some(root) = dir.parent() {
                    candidates.push(root.to_path_buf());
                }
            }
        }
    }
    for p in candidates {
        if has_mintty(&p) {
            return p.to_string_lossy().into_owned();
        }
    }
    r"C:\Program Files\Git".into()
}

fn mintty_path(git: &str) -> String {
    format!(r"{git}\usr\bin\mintty.exe")
}

const GIT_URL: &str = "https://gitforwindows.org";

/// winget arguments that install Git for Windows. No --accept-* flags: if
/// winget needs the user to agree to something, it asks in its own window.
const WINGET_GIT: [&str; 6] = ["install", "--id", "Git.Git", "-e", "--source", "winget"];

/// winget's own exit codes for "this package is already installed".
const WINGET_ALREADY_INSTALLED: u32 = 0x8A15_0061;

const WINGET_NO_UPDATE: u32 = 0x8A15_002B;

/// The console window was closed (or Ctrl+C) before winget finished:
/// winget's own code when it catches the signal, or Windows' when not.
const WINGET_CTRL_SIGNAL: u32 = 0x8A15_0005;

const STATUS_CONTROL_C_EXIT: u32 = 0xC000_013A;

/// What to tell the user when winget ran but Git still isn't found.
/// `code` is winget's exit code, None if winget could not be started.
fn winget_failure(code: Option<u32>) -> String {
    let not_found = "Git이 설치된 위치를 찾지 못했어요.\n\
                     Git 폴더(예: C:\\Program Files\\Git)를 환경 변수 BASHTAB_GIT_DIR에 지정하면 그 Git을 써요.";
    let why = match code {
        None => "winget을 실행하지 못했어요.".to_string(),
        Some(0) => format!("설치는 끝났는데 {not_found}"),
        Some(WINGET_ALREADY_INSTALLED | WINGET_NO_UPDATE) => format!("이미 설치되어 있다고 하는데 {not_found}"),
        Some(WINGET_CTRL_SIGNAL | STATUS_CONTROL_C_EXIT) => "설치 창이 닫혀서 설치가 중단됐어요.".to_string(),
        Some(c) => format!("winget이 오류로 끝났어요 (코드 {c:#010X})."),
    };
    format!("Git for Windows를 설치하지 못했어요.\n{why}\n\n예 = {GIT_URL} 열기 (직접 내려받아 설치)")
}

/// winget.exe on PATH (normally the App Installer alias in
/// %LOCALAPPDATA%\Microsoft\WindowsApps), if it answers `--version`. The
/// alias is a 0-byte reparse point, so it is looked up without following it.
fn find_winget() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|d| d.is_absolute()) // never a winget.exe in the current directory
        .map(|d| d.join("winget.exe"))
        .filter(|p| std::fs::symlink_metadata(p).is_ok())
        .find(|p| {
            Command::new(p)
                .arg("--version")
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .is_ok_and(|o| o.status.success())
        })
}

/// Run winget in a console window of its own and wait for it. `exe` is the
/// one find_winget checked (a bare "winget" could resolve elsewhere through
/// the shell's App Paths). Started
/// through the shell, not std::process: bashtab is a GUI program with no
/// standard handles, and Command would hand those null handles to winget,
/// leaving its window blank and unable to take answers.
fn run_winget(exe: &Path, args: &[&str]) -> Option<u32> {
    let params = args.join(" ");
    unsafe {
        let mut sei: SHELLEXECUTEINFOW = zeroed();
        sei.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        let (verb, file, params) = (wide("open"), wide(&exe.to_string_lossy()), wide(&params));
        sei.lpVerb = verb.as_ptr();
        sei.lpFile = file.as_ptr();
        sei.lpParameters = params.as_ptr();
        sei.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut sei) == 0 || sei.hProcess.is_null() {
            return None;
        }
        WaitForSingleObject(sei.hProcess, INFINITE);
        let mut code = 0u32;
        let ok = GetExitCodeProcess(sei.hProcess, &mut code) != 0;
        CloseHandle(sei.hProcess);
        ok.then_some(code)
    }
}

/// mintty.exe of Git for Windows. If Git is missing, offer to install it
/// with winget (in a console window the user can watch and answer), or to
/// open the download page when winget isn't there. None = quit.
pub(crate) fn find_or_install_mintty() -> Option<String> {
    let mintty = mintty_path(&git_dir());
    if Path::new(&mintty).exists() {
        return Some(mintty);
    }
    let ask = |text: &str, icon| unsafe {
        MessageBoxW(null_mut(), wide(text).as_ptr(), wide("bashtab").as_ptr(), MB_YESNO | MB_SETFOREGROUND | icon) == IDYES
    };
    let open_site = || unsafe {
        ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(GIT_URL).as_ptr(), null(), null(), SW_SHOWNORMAL);
    };
    let need = "bashtab은 Git for Windows에 들어 있는 터미널(mintty)로 탭을 띄워요.\n\
                그런데 이 PC에는 Git for Windows가 설치되어 있지 않아요.";
    let Some(winget) = find_winget() else {
        let text = format!(
            "{need}\n\n다운로드 페이지({GIT_URL})를 열까요?\n\
             설치한 뒤 bashtab을 다시 실행해 주세요."
        );
        if ask(&text, MB_ICONINFORMATION) {
            open_site();
        }
        return None;
    };
    let text = format!(
        "{need}\n\n지금 winget으로 설치할까요?\n\
         설치 창이 열리고, 관리자 권한(UAC) 확인 창이 뜰 수 있어요.\n\
         몇 분 걸릴 수 있어요. 설치가 끝나면 bashtab이 이어서 열려요."
    );
    if !ask(&text, MB_ICONQUESTION) {
        return None;
    }
    dlog(&format!("installing Git for Windows with {}", winget.display()));
    let code = run_winget(&winget, &WINGET_GIT);
    dlog(&format!("winget exit: {code:?}"));
    let mintty = mintty_path(&git_dir());
    if Path::new(&mintty).exists() {
        return Some(mintty);
    }
    if ask(&winget_failure(code), MB_ICONWARNING) {
        open_site();
    }
    None
}

/// Windows 11 ships "Segoe Fluent Icons"; Windows 10 has "Segoe MDL2 Assets"
/// with the same code points for the caption glyphs.
pub(crate) fn icon_face() -> &'static str {
    let fonts = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts";
    if reg_string(HKEY_LOCAL_MACHINE, fonts, "Segoe Fluent Icons (TrueType)").is_some() {
        "Segoe Fluent Icons"
    } else {
        "Segoe MDL2 Assets"
    }
}

const DEFAULT_FONT: &str = "Consolas";
pub(crate) const DEFAULT_FONT_SIZE: i32 = 11;
const MIN_FONT_SIZE: i32 = 6;
const MAX_FONT_SIZE: i32 = 32;

fn settings_file() -> PathBuf {
    app().data_dir.join("settings.ini")
}

/// `key=value` lines; unknown keys are ignored.
pub(crate) fn load_settings() {
    let a = app();
    a.term_font = DEFAULT_FONT.into();
    a.term_size = DEFAULT_FONT_SIZE;
    a.cmds_open = true;
    for line in std::fs::read_to_string(settings_file()).unwrap_or_default().lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "font" => a.term_font = v.trim().to_string(),
            "commands_panel" => a.cmds_open = v.trim() != "0",
            "utf8_console" => a.utf8_console = v.trim() == "1",
            "status_bar" => a.status_bar = v.trim() != "0",
            "font_size" => {
                if let Ok(n) = v.trim().parse::<i32>() {
                    a.term_size = n.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn save_settings() {
    let a = app();
    let text = format!(
        "font={}\nfont_size={}\ncommands_panel={}\nutf8_console={}\nstatus_bar={}\n",
        a.term_font, a.term_size, a.cmds_open as i32, a.utf8_console as i32, a.status_bar as i32
    );
    let _ = std::fs::write(settings_file(), text);
}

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

unsafe extern "system" fn font_cb(lf: *const LOGFONTW, _tm: *const TEXTMETRICW, kind: u32, lp: LPARAM) -> i32 {
    let out = &mut *(lp as *mut Vec<String>);
    let lf = &*lf;
    let end = lf.lfFaceName.iter().position(|&c| c == 0).unwrap_or(lf.lfFaceName.len());
    let name = String::from_utf16_lossy(&lf.lfFaceName[..end]);
    // fixed-pitch TrueType/OpenType only; '@' names are vertical CJK variants
    let fixed = lf.lfPitchAndFamily & 3 == FIXED_PITCH as u8;
    if fixed && kind & RASTER_FONTTYPE == 0 && !name.starts_with('@') && !out.contains(&name) {
        out.push(name);
    }
    1
}

/// Installed monospace fonts, sorted by name.
fn mono_fonts() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    unsafe {
        let hdc = GetDC(null_mut());
        let mut lf: LOGFONTW = zeroed();
        lf.lfCharSet = DEFAULT_CHARSET as u8;
        EnumFontFamiliesExW(hdc, &lf, Some(font_cb), &mut out as *mut _ as LPARAM, 0);
        ReleaseDC(null_mut(), hdc);
    }
    out.sort_by_key(|s| s.to_lowercase());
    out
}

/// Font picker: "mintty default" plus every installed monospace font.
pub(crate) fn font_menu() {
    let a = app();
    let fonts = mono_fonts();
    let mut items = vec![(MENU_FONT_DEFAULT, "mintty 기본 설정 사용 (~/.minttyrc)".to_string()), (0, String::new())];
    items.extend(fonts.iter().enumerate().map(|(i, f)| (MENU_FONT + i, f.clone())));
    let checked = if a.term_font.is_empty() {
        MENU_FONT_DEFAULT
    } else {
        fonts.iter().position(|f| f.eq_ignore_ascii_case(&a.term_font)).map_or(0, |i| MENU_FONT + i)
    };
    let cmd = unsafe {
        let mut pt: POINT = zeroed();
        GetCursorPos(&mut pt);
        popup_checked(&items, pt, checked)
    };
    match cmd {
        MENU_FONT_DEFAULT => a.term_font.clear(),
        c if c >= MENU_FONT => match fonts.get(c - MENU_FONT) {
            Some(f) => a.term_font = f.clone(),
            None => return,
        },
        _ => return,
    }
    save_settings();
    refresh();
}

pub(crate) fn change_font_size(delta: i32) {
    let a = app();
    a.term_size = (a.term_size + delta).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
    save_settings();
    refresh();
}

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

pub(crate) fn client_rect() -> RECT {
    unsafe {
        let mut rc: RECT = zeroed();
        GetClientRect(app().main, &mut rc);
        rc
    }
}

pub(crate) fn is_maximized() -> bool {
    unsafe { IsZoomed(app().main) != 0 }
}

/// Thickness of the (now client-side) top resize border.
pub(crate) fn frame_thickness() -> i32 {
    unsafe {
        let dpi = app().dpi;
        GetSystemMetricsForDpi(SM_CYFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

pub(crate) fn bar_h() -> i32 {
    scale(40)
}

/// Gap above the tabs; it stays draggable like a title bar.
fn tab_top() -> i32 {
    if is_maximized() { scale(4) } else { scale(8) }
}

fn caption_w() -> i32 {
    scale(46)
}

fn plus_w() -> i32 {
    scale(34)
}

fn menu_w() -> i32 {
    scale(22)
}

pub(crate) fn tabs_left() -> i32 {
    scale(8)
}

pub(crate) fn tab_w() -> i32 {
    let n = app().tabs.len().max(1) as i32;
    let avail = client_rect().right - tabs_left() - plus_w() - menu_w() - 3 * caption_w() - 2 * cmds_btn_w() - scale(60);
    (avail / n).clamp(scale(72), scale(220))
}

pub(crate) fn tab_rect(i: usize) -> RECT {
    let w = tab_w();
    let x = tabs_left() + i as i32 * w;
    RECT { left: x, top: tab_top(), right: x + w, bottom: bar_h() }
}

/// Where tab `i` is drawn: its slot, or under the cursor while dragged.
pub(crate) fn drawn_tab_rect(i: usize) -> RECT {
    let r = tab_rect(i);
    match &app().drag {
        Some(d) if d.moving && d.idx == i => {
            let last = tab_rect(app().tabs.len() - 1).left;
            let left = (d.x - d.grab).clamp(tabs_left(), last);
            RECT { left, right: left + (r.right - r.left), ..r }
        }
        _ => r,
    }
}

/// Follow the cursor while dragging a tab, moving it to the slot under
/// its center; below the tab bar, offer to split the tab shown before.
pub(crate) fn drag_tab(x: i32, y: i32) {
    let a = app();
    let n = a.tabs.len();
    let Some(d) = a.drag.as_mut() else { return };
    if d.idx >= n {
        return; // the tab exited mid-drag; poll() already ended the drag
    }
    d.x = x;
    if y >= bar_h() + scale(8) {
        drag_into(x, y);
        return;
    }
    if d.drop.take().is_some() {
        // back in the tab bar: show the dragged tab again
        drop_overlay(None);
        a.active = d.idx;
        layout();
    }
    if !d.moving && (x - d.start).abs() < scale(6) {
        return;
    }
    d.moving = true;
    let w = tab_w();
    let center = x - d.grab + w / 2;
    let target = ((center - tabs_left()) / w).clamp(0, n as i32 - 1) as usize;
    if target != d.idx {
        let tab = a.tabs.remove(d.idx);
        a.tabs.insert(target, tab);
        d.idx = target;
        a.active = target;
    }
    refresh();
}

/// Index of the tab whose first pane is process `pid`.
fn tab_by_pid(pid: u32) -> Option<usize> {
    app().tabs.iter().position(|t| t.panes.first().is_some_and(|p| p.child.id() == pid))
}

/// The dragged tab is over the terminal area: show the tab it can join and
/// where its panes would go (left or right half of the pane under the cursor).
fn drag_into(x: i32, y: i32) {
    let a = app();
    let Some(d) = a.drag.as_mut() else { return };
    let target = d.into.and_then(tab_by_pid).filter(|&t| t != d.idx);
    let fits = |t: usize| {
        let moving = a.tabs[d.idx].panes.len();
        moving > 0 && a.tabs[t].panes.len() + moving <= MAX_PANES
    };
    let Some(t) = target.filter(|&t| fits(t)) else {
        d.drop = None;
        drop_overlay(None);
        return;
    };
    d.moving = true;
    if a.active != t {
        a.active = t;
        layout();
        refresh();
    }
    let rects = pane_rects(&a.tabs[t], &term_area(), pane_gap());
    let Some((j, r)) = rects.iter().enumerate().find(|(_, r)| inside(r, x, y)) else { return };
    let mid = (r.left + r.right) / 2;
    let (pos, half) = if x < mid {
        (j, RECT { right: mid, ..*r })
    } else {
        (j + 1, RECT { left: mid, ..*r })
    };
    d.drop = Some(pos);
    drop_overlay(Some(half));
}

/// Move the dragged tab's panes into the tab it was dropped on.
pub(crate) fn drop_tab() {
    let a = app();
    let Some(d) = a.drag.take() else { return };
    drop_overlay(None);
    let (Some(pos), Some(t)) = (d.drop, d.into.and_then(tab_by_pid)) else { return };
    if t == d.idx || d.idx >= a.tabs.len() {
        return;
    }
    let moved: Vec<Pane> = a.tabs[d.idx].panes.drain(..).collect();
    let count = moved.len();
    let target = &mut a.tabs[t];
    let pos = pos.min(target.panes.len());
    for (k, p) in moved.into_iter().enumerate() {
        target.panes.insert(pos + k, p);
    }
    target.focus = pos;
    a.tabs.remove(d.idx);
    a.active = if d.idx < t { t - 1 } else { t };
    dlog(&format!("dropped {count} pane(s) into tab {} at {pos}", a.active));
    layout();
    focus_active();
    refresh();
}

/// Translucent accent box over the terminal marking where a dropped tab
/// goes; it has to be its own window to show above the mintty children.
pub(crate) fn drop_overlay(r: Option<RECT>) {
    static mut OVERLAY: HWND = null_mut();
    unsafe {
        let a = app();
        let Some(r) = r else {
            if !OVERLAY.is_null() {
                ShowWindow(OVERLAY, SW_HIDE);
            }
            return;
        };
        if OVERLAY.is_null() {
            let hinst = GetModuleHandleW(null());
            let class = wide("BashtabDrop");
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: hinst,
                hbrBackground: CreateSolidBrush(C_ACCENT),
                lpszClassName: class.as_ptr(),
                ..zeroed()
            };
            RegisterClassExW(&wc);
            let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            OVERLAY = CreateWindowExW(ex, class.as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, a.main, null_mut(), hinst, null());
            if OVERLAY.is_null() {
                return;
            }
            SetLayeredWindowAttributes(OVERLAY, 0, 70, LWA_ALPHA);
        }
        let mut tl = POINT { x: r.left, y: r.top };
        ClientToScreen(a.main, &mut tl);
        let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        SetWindowPos(OVERLAY, HWND_TOP, tl.x, tl.y, r.right - r.left, r.bottom - r.top, flags);
    }
}

pub(crate) fn close_rect(r: &RECT) -> RECT {
    let s = scale(20);
    let cy = (r.top + r.bottom) / 2;
    let right = r.right - scale(8);
    RECT { left: right - s, top: cy - s / 2, right, bottom: cy + s / 2 }
}

pub(crate) fn plus_rect() -> RECT {
    let x = tabs_left() + app().tabs.len() as i32 * tab_w() + scale(4);
    let cy = (tab_top() + bar_h()) / 2;
    let h = scale(28);
    RECT { left: x, top: cy - h / 2, right: x + plus_w(), bottom: cy + h / 2 }
}

pub(crate) fn menu_rect() -> RECT {
    let p = plus_rect();
    RECT { left: p.right, right: p.right + menu_w(), ..p }
}

fn cmds_btn_w() -> i32 {
    scale(34)
}

/// Command panel toggle, left of the caption buttons.
pub(crate) fn cmds_btn_rect() -> RECT {
    let right = caption_rect(0).left - scale(8);
    let p = plus_rect();
    RECT { left: right - cmds_btn_w(), right, ..p }
}

/// Pane layout button, left of the command panel toggle.
pub(crate) fn split_btn_rect() -> RECT {
    let c = cmds_btn_rect();
    RECT { left: c.left - scale(4) - cmds_btn_w(), right: c.left - scale(4), ..c }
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

fn status_h() -> i32 {
    if app().status_bar { scale(22) } else { 0 }
}

/// Bottom of the area under the tab bar (the status bar is below it).
pub(crate) fn body_bottom() -> i32 {
    client_rect().bottom - status_h()
}

pub(crate) fn status_rect() -> RECT {
    let rc = client_rect();
    RECT { left: 0, top: rc.bottom - status_h(), right: rc.right, bottom: rc.bottom }
}

pub(crate) fn cmd_edit_rect() -> RECT {
    let p = cmds_panel();
    let top = p.top + scale(10);
    RECT { left: p.right - scale(12) - scale(52), top, right: p.right - scale(12), bottom: top + scale(26) }
}

/// The part of the panel below its title, where the commands scroll.
pub(crate) fn cmds_list() -> RECT {
    let p = cmds_panel();
    RECT { top: (p.top + scale(42)).min(p.bottom), ..p }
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

pub(crate) fn clamp_scroll(scroll: i32, total: i32, view: i32) -> i32 {
    scroll.clamp(0, (total - view).max(0))
}

/// Top and height of the scroll bar's thumb inside a `view` high track, or
/// None when everything fits.
pub(crate) fn scroll_thumb(scroll: i32, total: i32, view: i32, min: i32) -> Option<(i32, i32)> {
    if total <= view || view <= 0 {
        return None;
    }
    let h = ((view as i64 * view as i64 / total as i64) as i32).max(min).min(view);
    Some(((view - h) * clamp_scroll(scroll, total, view) / (total - view), h))
}

/// Pixels to scroll for a wheel message. Touchpads send many small steps, so
/// what doesn't make a whole pixel is kept for the next one.
pub(crate) fn wheel_px(rest: &mut i32, delta: i32, notch: i32) -> i32 {
    *rest += delta * notch;
    let px = *rest / 120;
    *rest -= px * 120;
    px
}

/// Mouse wheel at a client position; false if nothing there scrolls.
fn on_wheel(delta: i32, x: i32, y: i32) -> bool {
    let a = app();
    if cmds_visible() && inside(&cmds_panel(), x, y) {
        a.cmds_scroll = cmds_scroll() - wheel_px(&mut a.wheel_rest, delta, scale(104));
        a.cmds_scroll = cmds_scroll();
        a.hover = hit(x, y);
        refresh();
        return true;
    }
    y >= bar_h() && repos_view::wheel(delta)
}

pub(crate) fn cmd_row(i: usize) -> RECT {
    let p = cmds_panel();
    let top = p.top + scale(46) + i as i32 * scale(52) - cmds_scroll();
    RECT { left: p.left + scale(10), top, right: p.right - scale(10), bottom: top + scale(46) }
}

/// Minimize, maximize/restore, close: right-aligned, full bar height.
pub(crate) fn caption_rect(n: i32) -> RECT {
    let right = client_rect().right - (2 - n) * caption_w();
    RECT { left: right - caption_w(), top: 0, right, bottom: bar_h() }
}

pub(crate) fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

pub(crate) fn hit(x: i32, y: i32) -> Hit {
    let a = app();
    if y >= bar_h() {
        if cmds_visible() && inside(&cmds_panel(), x, y) {
            if inside(&cmd_edit_rect(), x, y) {
                return Hit::CmdEdit;
            }
            let shown = inside(&cmds_list(), x, y); // rows scrolled under the title
            if let Some(i) = (0..a.cmds.len()).find(|&i| shown && inside(&cmd_row(i), x, y)) {
                return Hit::Cmd(i);
            }
            return Hit::None;
        }
        if let Some(s) = sash_at(x, y) {
            return Hit::Sash(s);
        }
        if a.tabs.get(a.active).is_some_and(Tab::is_home) {
            let shown = y < body_bottom(); // items cut off by the status bar
            if let Some(i) = a.home_items.iter().position(|(r, _)| shown && inside(r, x, y)) {
                return Hit::Home(i);
            }
        }
        return Hit::None;
    }
    for (n, h) in [(0, Hit::Min), (1, Hit::Max), (2, Hit::CloseWin)] {
        if inside(&caption_rect(n), x, y) {
            return h;
        }
    }
    for i in 0..a.tabs.len() {
        let r = tab_rect(i);
        if inside(&r, x, y) {
            return if inside(&close_rect(&r), x, y) { Hit::Close(i) } else { Hit::Tab(i) };
        }
    }
    if inside(&plus_rect(), x, y) {
        return Hit::Plus;
    }
    if inside(&menu_rect(), x, y) {
        return Hit::Menu;
    }
    if inside(&cmds_btn_rect(), x, y) {
        return Hit::Cmds;
    }
    if inside(&split_btn_rect(), x, y) {
        return Hit::Split;
    }
    Hit::None
}

/// Start a terminal. `slot` is a home tab to turn into the terminal;
/// with `None` a new tab is appended.
pub(crate) fn start_term(slot: Option<usize>, profile: Profile, cwd: Option<&str>) {
    let Some(pane) = spawn_pane(profile, cwd) else { return };
    let a = app();
    let tab = Tab { panes: vec![pane], focus: 0, xs: Vec::new(), ys: Vec::new(), repos: None };
    match slot.filter(|&i| a.tabs.get(i).is_some_and(Tab::is_home)) {
        Some(i) => {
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
}

/// Launch mintty for `profile`; its window is adopted later by poll().
fn spawn_pane(profile: Profile, cwd: Option<&str>) -> Option<Pane> {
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
    cmd.args(["--nodaemon", "-w", "hide", "-B", "void", "-o", "SwitchShortcuts=no", "-o", "CtrlShiftShortcuts=yes"])
        .args(["-t", profile.label()]);
    if !a.term_font.is_empty() {
        cmd.args(["-o", &format!("Font={}", a.term_font), "-o", &format!("FontHeight={}", a.term_size)]);
    }
    match &profile {
        Profile::GitBash => {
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
                .raw_arg(format!("\"{dir}\""));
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
            Some(Pane { title: profile.label().to_string(), profile, child, hwnd: null_mut(), job, started: Instant::now() })
        }
        Err(e) => {
            message_box(&format!("mintty 실행 실패: {e}"));
            None
        }
    }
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

/// Folder a pane's shell is in, from its title (Git Bash shows `\w`).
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
        for j in (0..t.panes.len()).rev() {
            if extra == 0 {
                break;
            }
            if j != keep {
                t.panes[j].close();
                extra -= 1;
            }
        }
        return; // poll() drops them as they exit
    }
    while t.panes.len() < n {
        let Some(p) = spawn_pane(profile.clone(), cwd.as_deref()) else { break };
        t.panes.push(p);
        t.focus = t.panes.len() - 1;
    }
    a.active = i;
    layout();
    refresh();
}

/// Panes per column for `n` panes: 1 and 2 side by side, then columns of
/// two with any single pane on the left (3 = one left + two stacked right,
/// 4 = 2x2, 5 = one + 2x2, 6 = 3x2).
fn grid(n: usize) -> Vec<usize> {
    match n {
        0..=2 => vec![1; n],
        _ => {
            let cols = n.div_ceil(2);
            (0..cols).map(|c| if c < cols * 2 - n { 1 } else { 2 }).collect()
        }
    }
}

/// The tab's column borders, or even ones if they don't fit `cols`.
fn tab_xs(t: &Tab, cols: usize) -> Vec<f32> {
    if t.xs.len() + 1 == cols {
        t.xs.clone()
    } else {
        (1..cols).map(|i| i as f32 / cols as f32).collect()
    }
}

fn tab_ys(t: &Tab, cols: usize) -> Vec<f32> {
    if t.ys.len() == cols { t.ys.clone() } else { vec![0.5; cols] }
}

/// Panes per column, column border x's (area edges included) and, per
/// column, the y where its stacked panes meet.
fn grid_lines(t: &Tab, area: &RECT) -> (Vec<usize>, Vec<i32>, Vec<i32>) {
    let counts = grid(t.panes.len());
    let cols = counts.len().max(1);
    let w = (area.right - area.left) as f32;
    let h = (area.bottom - area.top) as f32;
    let mut xb = vec![area.left];
    xb.extend(tab_xs(t, cols).iter().map(|f| area.left + (f * w).round() as i32));
    xb.push(area.right);
    let yb = tab_ys(t, cols).iter().map(|f| area.top + (f * h).round() as i32).collect();
    (counts, xb, yb)
}

/// Where each pane of `t` goes in `area`, column by column, `gap` apart.
pub(crate) fn pane_rects(t: &Tab, area: &RECT, gap: i32) -> Vec<RECT> {
    let g = gap / 2;
    let (counts, xb, yb) = grid_lines(t, area);
    let last = counts.len().saturating_sub(1);
    let mut out = Vec::new();
    for (c, &k) in counts.iter().enumerate() {
        let l = if c == 0 { xb[c] } else { xb[c] + g };
        let r = if c == last { xb[c + 1] } else { xb[c + 1] - g };
        let rc = |t, b| RECT { left: l, top: t, right: r, bottom: b };
        if k == 1 {
            out.push(rc(area.top, area.bottom));
        } else {
            out.push(rc(area.top, yb[c] - g));
            out.push(rc(yb[c] + g, area.bottom));
        }
    }
    out
}

/// The pane border under (x, y) in the active tab, if any.
fn sash_at(x: i32, y: i32) -> Option<Sash> {
    let a = app();
    let t = a.tabs.get(a.active).filter(|t| t.panes.len() > 1)?;
    let area = term_area();
    if !inside(&area, x, y) {
        return None;
    }
    let (counts, xb, yb) = grid_lines(t, &area);
    let g = pane_gap() / 2 + scale(1);
    for (c, &k) in counts.iter().enumerate() {
        if k == 2 && x >= xb[c] && x < xb[c + 1] && (y - yb[c]).abs() <= g {
            return Some(Sash::Row(c));
        }
    }
    (1..counts.len()).find(|&c| (x - xb[c]).abs() <= g).map(|c| Sash::Col(c - 1))
}

/// Move border `s` of the active tab to the cursor, keeping panes usable.
pub(crate) fn resize_to(s: Sash, x: i32, y: i32) {
    let a = app();
    let area = term_area();
    let Some(t) = a.tabs.get_mut(a.active) else { return };
    let cols = grid(t.panes.len()).len();
    if cols == 0 {
        return;
    }
    t.xs = tab_xs(t, cols);
    t.ys = tab_ys(t, cols);
    let w = (area.right - area.left).max(1) as f32;
    let h = (area.bottom - area.top).max(1) as f32;
    let (min_w, min_h) = (scale(120) as f32 / w, scale(60) as f32 / h);
    match s {
        Sash::Col(k) if k < t.xs.len() => {
            let lo = if k == 0 { 0.0 } else { t.xs[k - 1] } + min_w;
            let hi = t.xs.get(k + 1).copied().unwrap_or(1.0) - min_w;
            if lo < hi {
                t.xs[k] = ((x - area.left) as f32 / w).clamp(lo, hi);
            }
        }
        Sash::Row(c) if c < t.ys.len() && min_h < 0.5 => {
            t.ys[c] = ((y - area.top) as f32 / h).clamp(min_h, 1.0 - min_h);
        }
        _ => return,
    }
    layout();
    refresh();
}

pub(crate) fn sash_cursor(s: Sash) {
    let c = if matches!(s, Sash::Col(_)) { IDC_SIZEWE } else { IDC_SIZENS };
    unsafe { SetCursor(LoadCursorW(null_mut(), c)) };
}

/// Area under the tab bar that terminal panes share.
pub(crate) fn term_area() -> RECT {
    let rc = client_rect();
    let right = if cmds_visible() { cmds_panel().left } else { rc.right };
    RECT { left: 0, top: bar_h(), right, bottom: body_bottom() }
}

pub(crate) fn pane_gap() -> i32 {
    scale(6)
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

pub(crate) fn layout() {
    let a = app();
    let rc = client_rect();
    let top = bar_h();
    // Minimized, the client area is 0x0. Shrinking mintty to that makes the
    // terminal one column wide: output wraps one character per line and the
    // screen comes back blank. Keep the last size instead.
    if unsafe { IsIconic(a.main) } != 0 || rc.right < scale(100) || rc.bottom - top < scale(40) {
        return;
    }
    let area = term_area();
    unsafe {
        for (i, t) in a.tabs.iter().enumerate() {
            if i != a.active {
                for p in t.panes.iter().filter(|p| !p.hwnd.is_null()) {
                    ShowWindow(p.hwnd, SW_HIDE);
                }
            }
        }
        if let Some(t) = a.tabs.get(a.active) {
            for (p, r) in t.panes.iter().zip(pane_rects(t, &area, pane_gap())) {
                if !p.hwnd.is_null() {
                    let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_FRAMECHANGED;
                    SetWindowPos(p.hwnd, null_mut(), r.left, r.top, r.right - r.left, (r.bottom - r.top).max(0), flags);
                }
            }
        }
    }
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
    }
    layout();
    focus_active();
    refresh();
}

pub(crate) fn spawn_default_wsl() {
    let a = app();
    a.distros = wsl_distros();
    match a.distros.first().cloned() {
        Some(d) => spawn_tab(Profile::Wsl(d)),
        None => message_box("설치된 WSL 배포판이 없습니다.\n`wsl --install`로 설치할 수 있습니다."),
    }
}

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
        c if c >= MENU_WSL => {
            if let Some(d) = a.distros.get(c - MENU_WSL).cloned() {
                spawn_tab(Profile::Wsl(d));
            }
        }
        _ => {}
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Opt {
    None,
    CpUtf8,
    CpSystem,
    StatusBar,
    FontSmaller,
    FontBigger,
    FontPick,
    Close,
}

struct Options {
    hwnd: HWND,
    hover: Opt,
    tracking: bool,
}

static mut OPTIONS: Options = Options { hwnd: null_mut(), hover: Opt::None, tracking: false };

#[allow(static_mut_refs)]
fn options() -> &'static mut Options {
    unsafe { &mut OPTIONS }
}

const OPT_W: i32 = 480;
const OPT_H: i32 = 540;

/// Clickable parts of the options window, in client coordinates.
fn option_rects(w: i32, h: i32) -> Vec<(RECT, Opt)> {
    let pad = scale(24);
    let row = |top: i32| RECT { left: pad, top, right: w - pad, bottom: top + scale(52) };
    let close = RECT { left: w - pad - scale(88), top: h - pad - scale(34), right: w - pad, bottom: h - pad };
    let card = font_card(w);
    let cy = (card.top + card.bottom) / 2;
    let btn = |right: i32, bw: i32| RECT { left: right - bw, top: cy - scale(15), right, bottom: cy + scale(15) };
    let pick = btn(card.right - scale(12), scale(96));
    let bigger = btn(pick.left - scale(8), scale(32));
    let smaller = btn(bigger.left - scale(4), scale(32));
    vec![
        (row(scale(108)), Opt::CpUtf8),
        (row(scale(168)), Opt::CpSystem),
        (smaller, Opt::FontSmaller),
        (bigger, Opt::FontBigger),
        (pick, Opt::FontPick),
        (row(scale(408)), Opt::StatusBar),
        (close, Opt::Close),
    ]
}

/// The terminal font card in the options window.
fn font_card(w: i32) -> RECT {
    let pad = scale(24);
    RECT { left: pad, top: scale(286), right: w - pad, bottom: scale(286) + scale(64) }
}

/// Settings window ("옵션" in the ▾ menu). Changes apply right away.
pub(crate) fn show_options() {
    let o = options();
    unsafe {
        if !o.hwnd.is_null() {
            SetForegroundWindow(o.hwnd);
            return;
        }
        let a = app();
        let hinst = GetModuleHandleW(null());
        let class = wide("BashtabOptions");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(options_proc),
            hInstance: hinst,
            hIcon: LoadImageW(hinst, 1 as _, IMAGE_ICON, 0, 0, LR_DEFAULTSIZE | LR_SHARED) as _,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..zeroed()
        };
        RegisterClassExW(&wc); // fails harmlessly when already registered
        // client size OPT_W x OPT_H, centered on the main window
        let style = WS_CAPTION | WS_SYSMENU | WS_POPUP;
        let mut r = RECT { left: 0, top: 0, right: scale(OPT_W), bottom: scale(OPT_H) };
        AdjustWindowRectEx(&mut r, style, 0, 0);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let mut m: RECT = zeroed();
        GetWindowRect(a.main, &mut m);
        let x = m.left + (m.right - m.left - w) / 2;
        let y = m.top + (m.bottom - m.top - h) / 3;
        o.hwnd = CreateWindowExW(0, class.as_ptr(), wide("옵션").as_ptr(), style, x, y, w, h, a.main, null_mut(), hinst, null());
        if o.hwnd.is_null() {
            return;
        }
        let dark: i32 = 1;
        DwmSetWindowAttribute(o.hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as _, &dark as *const i32 as _, 4);
        ShowWindow(o.hwnd, SW_SHOW);
    }
}

fn option_hit(hwnd: HWND, x: i32, y: i32) -> Opt {
    let mut rc: RECT = unsafe { zeroed() };
    unsafe { GetClientRect(hwnd, &mut rc) };
    option_rects(rc.right, rc.bottom).into_iter().find(|(r, _)| inside(r, x, y)).map_or(Opt::None, |(_, o)| o)
}

unsafe fn paint_options(hwnd: HWND) {
    let a = app();
    let o = options();
    let mut ps: PAINTSTRUCT = zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = zeroed();
    GetClientRect(hwnd, &mut rc);
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, rc.right.max(1), rc.bottom.max(1));
    let old_bmp = SelectObject(mem, bmp as _);
    SetBkMode(mem, TRANSPARENT as _);
    fill(mem, &rc, C_ACTIVE);

    let pad = scale(24);
    let line = |top: i32, h: i32| RECT { left: pad, top, right: rc.right - pad, bottom: top + h };
    text(mem, a.fonts.bold, "Windows 프로그램 출력 인코딩 (Git Bash)", &line(pad, scale(24)), C_TEXT, ONE_LINE);
    let lines = [
        "java·Tomcat 같은 Windows 프로그램의 한글이 硫붾돱처럼 깨지면 UTF-8로.",
        "새로 여는 창부터 적용돼요. 열린 창은 다시 시작하면 바뀌어요.",
    ];
    for (k, l) in lines.iter().enumerate() {
        text(mem, a.fonts.ui, l, &line(pad + scale(34 + 22 * k as i32), scale(22)), C_DIM, ONE_LINE | DT_END_ELLIPSIS);
    }

    // terminal font: name and size, a preview in it, size -/+ and a picker
    text(mem, a.fonts.bold, "터미널 글꼴 (새 탭부터 적용)", &line(scale(246), scale(24)), C_TEXT, ONE_LINE);
    let card = font_card(rc.right);
    round_rect(mem, &card, scale(10), C_CARD, Some(C_CARD_EDGE));
    let btns_left = option_rects(rc.right, rc.bottom).iter().find(|(_, o)| *o == Opt::FontSmaller).map_or(card.right, |(r, _)| r.left);
    let cy = (card.top + card.bottom) / 2;
    let info = |top: i32, bottom: i32| RECT { left: card.left + scale(16), top, right: btns_left - scale(12), bottom };
    let name = if a.term_font.is_empty() { "mintty 기본 설정 (~/.minttyrc)".to_string() } else { format!("{} · {}pt", a.term_font, a.term_size) };
    text(mem, a.fonts.ui, &name, &info(card.top + scale(6), cy), C_TEXT, ONE_LINE | DT_END_ELLIPSIS);
    if !a.term_font.is_empty() {
        let px = a.term_size * a.dpi as i32 / 72;
        let preview = CreateFontW(
            -px, 0, 0, 0, 400, 0, 0, 0,
            DEFAULT_CHARSET as _, OUT_DEFAULT_PRECIS as _, CLIP_DEFAULT_PRECIS as _,
            CLEARTYPE_QUALITY as _, (FIXED_PITCH | FF_MODERN) as _,
            wide(&a.term_font).as_ptr(),
        );
        text(mem, preview, "~/project (main) $ ls 한글", &info(cy, card.bottom - scale(6)), rgb(35, 209, 139), ONE_LINE | DT_END_ELLIPSIS);
        DeleteObject(preview as _);
    }

    text(mem, a.fonts.bold, "상태 바", &line(scale(372), scale(24)), C_TEXT, ONE_LINE);

    for (r, opt) in option_rects(rc.right, rc.bottom) {
        let hovered = o.hover == opt;
        let button = match opt {
            Opt::Close => Some(("닫기", a.fonts.ui, C_CARD)),
            Opt::FontSmaller => Some(("\u{E738}", a.fonts.icons, C_ACTIVE)),
            Opt::FontBigger => Some(("\u{E710}", a.fonts.icons, C_ACTIVE)),
            Opt::FontPick => Some(("글꼴 변경", a.fonts.ui, C_ACTIVE)),
            _ => None,
        };
        if let Some((label, font, bg)) = button {
            round_rect(mem, &r, scale(8), if hovered { C_CARD_HOVER } else { bg }, Some(C_CARD_EDGE));
            text(mem, font, label, &r, C_TEXT, DT_CENTER | ONE_LINE);
            continue;
        }
        let check = opt == Opt::StatusBar; // a checkbox; the others are radios
        let on = if check { a.status_bar } else { a.utf8_console == (opt == Opt::CpUtf8) };
        round_rect(mem, &r, scale(10), if hovered { C_CARD_HOVER } else { C_CARD }, Some(if on { C_ACCENT } else { C_CARD_EDGE }));
        let d = scale(16);
        let cx = r.left + scale(16);
        let cy = (r.top + r.bottom) / 2;
        let ring = RECT { left: cx, top: cy - d / 2, right: cx + d, bottom: cy + d / 2 };
        if check {
            round_rect(mem, &ring, scale(5), if on { C_ACCENT } else { C_CARD }, Some(if on { C_ACCENT } else { C_DIM }));
            if on {
                text(mem, a.fonts.icons, "\u{E73E}", &ring, C_TEXT, DT_CENTER | ONE_LINE);
            }
        } else {
            round_rect(mem, &ring, d, C_CARD, Some(if on { C_ACCENT } else { C_DIM }));
            if on {
                dot(mem, cx + scale(4), cy, d - scale(8), C_ACCENT);
            }
        }
        let (title, sub) = match opt {
            Opt::StatusBar => ("하단 상태 바 보이기", "CPU · 메모리 · 디스크 사용량과 시계를 창 아래 얇은 줄에 표시"),
            Opt::CpUtf8 => ("UTF-8", "코드페이지 65001. UTF-8로 찍는 Java·Tomcat·node 로그에 맞음"),
            _ => ("시스템 기본 (CP949)", "Windows 기본값. 예전 프로그램·배치 파일이 CP949로 찍을 때"),
        };
        let tx = cx + d + scale(12);
        let t1 = RECT { left: tx, top: r.top + scale(7), right: r.right - scale(12), bottom: cy };
        let t2 = RECT { left: tx, top: cy, right: r.right - scale(12), bottom: r.bottom - scale(7) };
        text(mem, a.fonts.ui, title, &t1, C_TEXT, ONE_LINE);
        text(mem, a.fonts.small, sub, &t2, C_DIM, ONE_LINE | DT_END_ELLIPSIS);
    }

    BitBlt(hdc, 0, 0, rc.right, rc.bottom, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as _);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn options_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let o = options();
    match msg {
        WM_PAINT => {
            paint_options(hwnd);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_MOUSEMOVE => {
            let (x, y) = mouse_xy(lp);
            let h = option_hit(hwnd, x, y);
            if h != o.hover {
                o.hover = h;
                InvalidateRect(hwnd, null(), 0);
            }
            if !o.tracking {
                let mut tme = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                TrackMouseEvent(&mut tme);
                o.tracking = true;
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            o.tracking = false;
            o.hover = Opt::None;
            InvalidateRect(hwnd, null(), 0);
            return 0;
        }
        WM_SETCURSOR if (lp & 0xffff) as u32 == HTCLIENT && o.hover != Opt::None => {
            SetCursor(LoadCursorW(null_mut(), IDC_HAND));
            return 1;
        }
        WM_LBUTTONUP => {
            let (x, y) = mouse_xy(lp);
            match option_hit(hwnd, x, y) {
                Opt::CpUtf8 | Opt::CpSystem => {
                    let a = app();
                    a.utf8_console = option_hit(hwnd, x, y) == Opt::CpUtf8;
                    save_settings();
                }
                Opt::FontSmaller => change_font_size(-1),
                Opt::FontBigger => change_font_size(1),
                Opt::FontPick => font_menu(),
                Opt::StatusBar => {
                    let a = app();
                    a.status_bar = !a.status_bar;
                    save_settings();
                    layout();
                    refresh();
                }
                Opt::Close => {
                    DestroyWindow(hwnd);
                    return 0;
                }
                Opt::None => {}
            }
            InvalidateRect(hwnd, null(), 0);
            return 0;
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            DestroyWindow(hwnd);
            return 0;
        }
        WM_DESTROY => {
            *o = Options { hwnd: null_mut(), hover: Opt::None, tracking: false };
            focus_active();
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

pub(crate) const WM_CONVERT_DONE: u32 = WM_APP + 1;

/// The image tools on the home tab (and the drop menu).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Tool {
    Pdf,
    Tiff,
    Jpg,
}

impl Tool {
    pub(crate) const ALL: [Tool; 3] = [Tool::Pdf, Tool::Tiff, Tool::Jpg];

    /// Card title and message box caption.
    pub(crate) fn title(self) -> &'static str {
        match self {
            Tool::Pdf => "PDF 만들기",
            Tool::Tiff => "TIFF 만들기",
            Tool::Jpg => "JPG로 바꾸기",
        }
    }

    pub(crate) fn format(self) -> &'static str {
        match self {
            Tool::Pdf => "PDF",
            Tool::Tiff => "TIFF",
            Tool::Jpg => "JPG",
        }
    }
}

/// What a finished conversion hands back from its worker thread.
struct Done {
    tool: Tool,
    out: PathBuf,                  // the file made, or the JPG folder
    result: Result<usize, String>, // pages (PDF, TIFF) or files (JPG) made
    skipped: Vec<PathBuf>,         // not images
    already_jpeg: Vec<PathBuf>,    // left out of JPG로 바꾸기
}

static CONVERT_RESULT: std::sync::Mutex<Option<Done>> = std::sync::Mutex::new(None);

/// File names for a message: the first few, then how many more.
fn name_list(paths: &[PathBuf]) -> String {
    let mut names: Vec<String> = paths.iter().take(5).map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
    if paths.len() > 5 {
        names.push(format!("외 {}개", paths.len() - 5));
    }
    names.join(", ")
}

pub(crate) fn busy_message(tool: Tool) -> String {
    let doing = match tool {
        Tool::Jpg => "JPG로 바꾸는".to_string(),
        _ => format!("{}를 만드는", tool.format()),
    };
    format!("{doing} 중이에요. 끝난 다음 다시 해 주세요.")
}

/// An image card on the home tab: pick images, then hand them to `tool`.
pub(crate) fn pick_images(tool: Tool) {
    let a = app();
    if let Some(running) = a.converting {
        message_box(&busy_message(running));
        return;
    }
    let exts: Vec<String> = pdf::IMAGE_EXTS.iter().chain(&pdf::RAW_EXTS).map(|e| format!("*.{e}")).collect();
    let filter = wide(&format!("이미지 ({0})\0{0}\0모든 파일 (*.*)\0*.*\0", exts.join(";")));
    let title = wide(match tool {
        Tool::Pdf => "PDF로 묶을 이미지를 고르세요 (여러 개 선택 가능)",
        Tool::Tiff => "TIFF 한 파일로 묶을 이미지를 고르세요 (여러 개 선택 가능)",
        Tool::Jpg => "JPG로 바꿀 이미지를 고르세요 (여러 개 선택 가능)",
    });
    let mut buf = vec![0u16; 64 * 1024];
    let mut ofn: OPENFILENAMEW = unsafe { zeroed() };
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = a.main;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_ALLOWMULTISELECT | OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY;
    if !file_dialog(&mut ofn, false) {
        return;
    }
    // one file: its full path; several: the folder, then each name
    let parts: Vec<String> = buf.split(|&c| c == 0).take_while(|s| !s.is_empty()).map(String::from_utf16_lossy).collect();
    let files: Vec<PathBuf> = match parts.as_slice() {
        [] => return,
        [one] => vec![PathBuf::from(one)],
        [dir, names @ ..] => names.iter().map(|n| Path::new(dir).join(n)).collect(),
    };
    if let Some((images, skipped)) = images_of(files) {
        convert(tool, images, skipped);
    }
}

/// Run an open or save dialog; false on cancel. The open dialog moves the
/// process's current folder (which would keep that folder locked while we
/// run), so it is put back; a full name buffer is reported, not ignored.
fn file_dialog(ofn: &mut OPENFILENAMEW, save: bool) -> bool {
    let cwd = std::env::current_dir().ok();
    let ok = unsafe { if save { GetSaveFileNameW(ofn) } else { GetOpenFileNameW(ofn) } } != 0;
    if let Some(dir) = cwd {
        let _ = std::env::set_current_dir(dir);
    }
    if !ok && unsafe { CommDlgExtendedError() } == FNERR_BUFFERTOOSMALL {
        message_box("파일을 너무 많이 골랐어요. 나눠서 골라 주세요.");
    }
    ok
}

/// The `files` that really are images (judged by their bytes, not their
/// names), and the rest; None, after saying so, if none are.
pub(crate) fn images_of(files: Vec<PathBuf>) -> Option<(Vec<PathBuf>, Vec<PathBuf>)> {
    if files.is_empty() {
        return None;
    }
    let (images, skipped): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(|p| pdf::is_image(p));
    if images.is_empty() {
        message_box(&format!("이미지 파일이 아니에요.\n{}", name_list(&skipped)));
        return None;
    }
    Some((images, skipped))
}

/// The suggested name for a PDF or TIFF of `images` (sorted): the first
/// one's, with `ext`. A TIFF named like an input gets "_합본" so the
/// suggestion never points at one of the files being read.
fn default_name(images: &[PathBuf], ext: &str) -> String {
    let first = &images[0];
    let stem = first.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "images".into());
    let name = format!("{stem}.{ext}");
    let same = first.with_file_name(&name).to_string_lossy().to_lowercase();
    if images.iter().any(|p| p.to_string_lossy().to_lowercase() == same) {
        format!("{stem}_합본.{ext}")
    } else {
        name
    }
}

/// Ask where to save the PDF or TIFF of `images`; None on cancel.
fn ask_save_path(tool: Tool, images: &[PathBuf]) -> Option<PathBuf> {
    let (ext, filter) = match tool {
        Tool::Tiff => ("tif", "TIFF (*.tif;*.tiff)\0*.tif;*.tiff\0"),
        _ => ("pdf", "PDF (*.pdf)\0*.pdf\0"),
    };
    let dir = images[0].parent().map(Path::to_path_buf).unwrap_or_default();
    let mut buf = vec![0u16; 1024];
    let name: Vec<u16> = default_name(images, ext).encode_utf16().collect();
    buf[..name.len().min(1023)].copy_from_slice(&name[..name.len().min(1023)]);
    let filter = wide(filter);
    let title = wide(&format!("{} 저장 ({}개 이미지)", tool.format(), images.len()));
    let dir_w = wide(&dir.to_string_lossy());
    let ext = wide(ext);
    let mut ofn: OPENFILENAMEW = unsafe { zeroed() };
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = app().main;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrInitialDir = dir_w.as_ptr();
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrDefExt = ext.as_ptr();
    ofn.Flags = OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR;
    if !file_dialog(&mut ofn, true) {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
}

/// Sort `images` by name, ask where the result goes (a file for PDF and
/// TIFF, a folder for JPG), then convert on a worker thread;
/// WM_CONVERT_DONE reports back. `skipped` (not images) are only reported.
pub(crate) fn convert(tool: Tool, mut images: Vec<PathBuf>, skipped: Vec<PathBuf>) {
    let a = app();
    if a.converting.is_some() || images.is_empty() {
        return;
    }
    pdf::sort_paths(&mut images);
    let out = match tool {
        Tool::Pdf | Tool::Tiff => ask_save_path(tool, &images),
        Tool::Jpg => browse_folder("JPG를 저장할 폴더를 고르세요", images[0].parent()).map(PathBuf::from),
    };
    let Some(out) = out else { return };
    a.converting = Some(tool);
    refresh();
    let main = a.main as isize;
    dlog(&format!("{tool:?}: {} image(s) -> {}", images.len(), out.display()));
    std::thread::spawn(move || {
        let (result, already_jpeg) = match tool {
            Tool::Pdf => (pdf::images_to_pdf(&images, &out), Vec::new()),
            Tool::Tiff => (crate::convert::images_to_tiff(&images, &out), Vec::new()),
            Tool::Jpg => match crate::convert::images_to_jpgs(&images, &out) {
                Ok(r) => (Ok(r.made.len()), r.already_jpeg),
                Err(e) => (Err(e), Vec::new()),
            },
        };
        *CONVERT_RESULT.lock().unwrap() = Some(Done { tool, out, result, skipped, already_jpeg });
        unsafe { PostMessageW(main as HWND, WM_CONVERT_DONE, 0, 0) };
    });
}

pub(crate) fn convert_done() {
    let a = app();
    a.converting = None;
    refresh();
    let Some(Done { tool, out, result, skipped, already_jpeg }) = CONVERT_RESULT.lock().unwrap().take() else { return };
    let mut notes = String::new();
    if !skipped.is_empty() {
        notes += &format!("\n\n이미지가 아니라서 뺀 파일 {}개: {}", skipped.len(), name_list(&skipped));
    }
    if !already_jpeg.is_empty() {
        notes += &format!("\n\n이미 JPG라서 뺀 파일 {}개: {}", already_jpeg.len(), name_list(&already_jpeg));
    }
    let ask = |msg: String, flags: MESSAGEBOX_STYLE| unsafe {
        MessageBoxW(a.main, wide(&msg).as_ptr(), wide(tool.title()).as_ptr(), flags | MB_ICONINFORMATION) == IDYES
    };
    let open = |p: &Path| unsafe {
        ShellExecuteW(a.main, wide("open").as_ptr(), wide(&p.to_string_lossy()).as_ptr(), null(), null(), SW_SHOWNORMAL);
    };
    match (tool, result) {
        (_, Err(e)) => message_box(&format!("{}를 만들지 못했어요.\n{e}{notes}", tool.format())),
        (Tool::Jpg, Ok(0)) => {
            ask(format!("JPG로 바꿀 이미지가 없어요.{notes}"), MB_OK);
        }
        (Tool::Jpg, Ok(n)) => {
            if ask(format!("JPG {n}개를 만들었어요.\n{}{notes}\n\n폴더를 열까요?", out.display()), MB_YESNO) {
                open(&out);
            }
        }
        (_, Ok(pages)) => {
            if ask(format!("{}를 만들었어요 ({pages}쪽).\n{}{notes}\n\n지금 열까요?", tool.format(), out.display()), MB_YESNO) {
                open(&out);
            }
        }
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
    let terms: Vec<_> = a.tabs.iter().enumerate().filter(|(_, t)| !t.hwnd().is_null()).collect();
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
        None => return,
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
    let line = format!("\x05\x15{text}{}", if run { "\r" } else { "" });
    for c in line.encode_utf16() {
        unsafe { PostMessageW(hwnd, WM_CHAR, c as WPARAM, 0) };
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
        HomeItem::FontPick => font_menu(),
        HomeItem::FontSmaller => change_font_size(-1),
        HomeItem::FontBigger => change_font_size(1),
        HomeItem::Convert(t) => pick_images(t),
        HomeItem::ReposOpen => repos_view::open(),
        HomeItem::ReposClose => repos_view::close(),
        HomeItem::ReposScan => repos_view::scan(),
        HomeItem::Repo(r) => {
            if let Some(path) = a.repos.list.get(r).map(|r| r.path.clone()) {
                start_term(slot, Profile::GitBash, Some(&path));
            }
        }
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
        remove_tab(i);
    } else {
        for p in &mut t.panes {
            p.close();
        }
    }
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
    if let Some(p) = spawn_pane(profile, None) {
        t.panes[j] = p;
    }
    layout();
    refresh();
}

/// Right-click menu on a tab.
pub(crate) fn tab_menu(i: usize) {
    let a = app();
    let Some(t) = a.tabs.get(i) else { return };
    let mut items = Vec::new();
    let folders = if t.hwnd().is_null() { Vec::new() } else { jump_folders() };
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
    items.push((MENU_CLOSE, "탭 닫기\tCtrl+Shift+W".into()));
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
                t.panes[j].close(); // poll() drops it once it exits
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

fn remove_tab(i: usize) {
    let a = app();
    a.tabs.remove(i);
    if a.tabs.is_empty() {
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
                relayout = true;
                changed = true;
            } else if p.started.elapsed().as_secs() > 60 {
                let _ = p.child.kill();
            }
        } else {
            let title = window_title(p.hwnd);
            if title != p.title {
                p.title = title;
                changed = true;
            }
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
        unsafe { DestroyWindow(a.main) };
        return;
    }
    a.active = a.active.min(a.tabs.len() - 1);
    if relayout {
        layout();
        focus_active();
    }
    if changed {
        refresh();
    }
}

pub(crate) fn refresh() {
    let a = app();
    unsafe {
        InvalidateRect(a.main, null(), 0);
        let title = match a.tabs.get(a.active) {
            Some(t) if !t.is_home() => t.title(),
            _ => "bashtab",
        };
        SetWindowTextW(a.main, wide(title).as_ptr());
    }
}

unsafe fn make_font(size: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(
        -scale(size), 0, 0, 0, weight, 0, 0, 0,
        DEFAULT_CHARSET as _, OUT_DEFAULT_PRECIS as _, CLIP_DEFAULT_PRECIS as _,
        CLEARTYPE_QUALITY as _, (DEFAULT_PITCH | FF_DONTCARE) as _,
        wide(face).as_ptr(),
    )
}

pub(crate) fn update_fonts() {
    let a = app();
    unsafe {
        let f = &a.fonts;
        for h in [f.ui, f.bold, f.title, f.small, f.mono, f.icons] {
            if !h.is_null() {
                DeleteObject(h as _);
            }
        }
        a.fonts = Fonts {
            ui: make_font(12, 400, "Segoe UI"),
            bold: make_font(14, 600, "Segoe UI"),
            title: make_font(26, 600, "Segoe UI"),
            small: make_font(11, 400, "Segoe UI"),
            mono: make_font(11, 400, "Cascadia Mono"),
            icons: make_font(10, 400, a.icon_face),
        };
    }
}

pub(crate) unsafe fn fill(hdc: HDC, r: &RECT, color: u32) {
    let b = CreateSolidBrush(color);
    FillRect(hdc, r, b);
    DeleteObject(b as _);
}

/// Filled shape with no outline (or with `edge` outline when given).
unsafe fn shape(hdc: HDC, color: u32, edge: Option<u32>, draw: impl FnOnce(HDC)) {
    let brush = CreateSolidBrush(color);
    let pen = match edge {
        Some(c) => CreatePen(PS_SOLID, 1, c),
        None => null_mut(),
    };
    let old_brush = SelectObject(hdc, brush as _);
    let old_pen = SelectObject(hdc, if pen.is_null() { GetStockObject(NULL_PEN) } else { pen as _ });
    draw(hdc);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
    DeleteObject(brush as _);
    if !pen.is_null() {
        DeleteObject(pen as _);
    }
}

pub(crate) unsafe fn round_rect(hdc: HDC, r: &RECT, radius: i32, color: u32, edge: Option<u32>) {
    shape(hdc, color, edge, |dc| {
        RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
    });
}

pub(crate) unsafe fn dot(hdc: HDC, x: i32, cy: i32, size: i32, color: u32) {
    shape(hdc, color, None, |dc| {
        Ellipse(dc, x, cy - size / 2, x + size + 1, cy + size / 2 + 1);
    });
}

/// Join Hangul stored as separate letters (ㄱ+ㅗ+ㅇ), as names synced from a Mac
/// are; GDI would draw them side by side. For display only: the real path
/// keeps its letters.
fn join_hangul(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let (n, prev) = (c as u32, out.chars().last().map_or(0, |p| p as u32));
        let joined = match n {
            0x1161..=0x1175 if (0x1100..=0x1112).contains(&prev) => 0xAC00 + ((prev - 0x1100) * 21 + n - 0x1161) * 28,
            // a final consonant, after a syllable that has none yet
            0x11A8..=0x11C2 if (0xAC00..=0xD7A3).contains(&prev) && (prev - 0xAC00) % 28 == 0 => prev + n - 0x11A7,
            _ => 0,
        };
        match char::from_u32(joined).filter(|_| joined != 0) {
            Some(j) => {
                out.pop();
                out.push(j);
            }
            None => out.push(c),
        }
    }
    out
}

pub(crate) unsafe fn text(hdc: HDC, font: HFONT, s: &str, r: &RECT, color: u32, fmt: u32) {
    // an empty Vec's pointer is dangling; DrawTextW must not see it
    if s.is_empty() {
        return;
    }
    let w: Vec<u16> = join_hangul(s).encode_utf16().collect();
    let mut r = *r;
    let old = SelectObject(hdc, font as _);
    SetTextColor(hdc, color);
    DrawTextW(hdc, w.as_ptr() as _, w.len() as i32, &mut r, fmt);
    SelectObject(hdc, old);
}

pub(crate) const ONE_LINE: u32 = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;

pub(crate) fn profile_color(p: Option<&Profile>) -> u32 {
    match p {
        Some(Profile::GitBash) => C_ACCENT,
        Some(Profile::Wsl(_)) => C_WSL,
        None => C_FAINT,
    }
}

unsafe fn paint_bar(dc: HDC, rc: &RECT) {
    let a = app();
    let bh = bar_h();
    fill(dc, &RECT { left: 0, top: 0, right: rc.right, bottom: bh }, C_BAR);
    let radius = scale(16);

    // the dragged tab is drawn last, under the cursor
    let dragged = a.drag.as_ref().filter(|d| d.moving && d.idx < a.tabs.len()).map(|d| d.idx);
    let order = (0..a.tabs.len()).filter(|&i| Some(i) != dragged).chain(dragged);
    for i in order {
        let t = &a.tabs[i];
        let r = drawn_tab_rect(i);
        let active = i == a.active;
        let hovered = a.hover == Hit::Tab(i) || a.hover == Hit::Close(i);
        if active {
            // rounded top corners; the bottom runs into the body below
            round_rect(dc, &RECT { bottom: r.bottom + radius, ..r }, radius, C_ACTIVE, None);
        } else if hovered {
            let h = RECT { left: r.left + scale(2), right: r.right - scale(2), top: r.top + scale(2), bottom: r.bottom - scale(4) };
            round_rect(dc, &h, scale(12), C_HOVER, None);
        } else if a.active != i + 1 {
            fill(dc, &RECT { left: r.right - 1, top: r.top + scale(9), bottom: r.bottom - scale(9), ..r }, C_SEP);
        }
        let cr = close_rect(&r);
        if a.hover == Hit::Close(i) {
            round_rect(dc, &cr, scale(6), C_CLOSE_HOVER, None);
        }
        let title = if t.is_home() || !t.hwnd().is_null() { t.title() } else { "시작 중…" };
        let title = if t.panes.len() > 1 { format!("{title} (+{})", t.panes.len() - 1) } else { title.to_string() };
        let cy = (r.top + r.bottom) / 2;
        let dx = r.left + scale(12);
        dot(dc, dx, cy, scale(6), profile_color(t.profile()));
        let tr = RECT { left: dx + scale(14), right: cr.left - scale(4), ..r };
        let color = if active { C_TEXT } else { C_DIM };
        text(dc, a.fonts.ui, &title, &tr, color, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        text(dc, a.fonts.icons, "\u{E8BB}", &cr, color, DT_CENTER | ONE_LINE);
    }

    let pr = plus_rect();
    if a.hover == Hit::Plus {
        round_rect(dc, &pr, scale(8), C_HOVER, None);
    }
    text(dc, a.fonts.icons, "\u{E710}", &pr, C_TEXT, DT_CENTER | ONE_LINE);
    let mr = menu_rect();
    if a.hover == Hit::Menu {
        round_rect(dc, &mr, scale(8), C_HOVER, None);
    }
    text(dc, a.fonts.icons, "\u{E70D}", &mr, C_DIM, DT_CENTER | ONE_LINE);

    let cb = cmds_btn_rect();
    if a.hover == Hit::Cmds || a.cmds_open {
        round_rect(dc, &cb, scale(8), C_HOVER, None);
    }
    text(dc, a.fonts.icons, "\u{E756}", &cb, if a.cmds_open { C_TEXT } else { C_DIM }, DT_CENTER | ONE_LINE);
    let sb = split_btn_rect();
    let split = a.tabs.get(a.active).map_or(0, |t| t.panes.len());
    if a.hover == Hit::Split || split > 1 {
        round_rect(dc, &sb, scale(8), C_HOVER, None);
    }
    text(dc, a.fonts.icons, "\u{E8A9}", &sb, if split > 1 { C_TEXT } else { C_DIM }, DT_CENTER | ONE_LINE);

    // caption buttons
    let glyph = if a.focused { C_TEXT } else { C_FAINT };
    let max_glyph = if is_maximized() { "\u{E923}" } else { "\u{E922}" };
    for (n, h, g) in [(0, Hit::Min, "\u{E921}"), (1, Hit::Max, max_glyph), (2, Hit::CloseWin, "\u{E8BB}")] {
        let r = caption_rect(n);
        let hovered = a.hover == h;
        if hovered {
            fill(dc, &r, if h == Hit::CloseWin { C_CAPTION_CLOSE } else { C_HOVER });
        }
        let c = if hovered && h == Hit::CloseWin { rgb(255, 255, 255) } else { glyph };
        text(dc, a.fonts.icons, g, &r, c, DT_CENTER | ONE_LINE);
    }
}

/// Frequently used commands beside a terminal tab: click runs one in it.
#[derive(Default)]
pub(crate) struct Stats {
    pub(crate) at: Option<Instant>,
    idle: u64, // previous GetSystemTimes totals, for the CPU delta
    pub(crate) total: u64,
    cpu: Option<u32>, // percent busy since the previous sample
    mem_used: u64,
    mem_total: u64,
    disk_free: u64, // system drive
    disk_total: u64,
}

fn ft(f: &FILETIME) -> u64 {
    (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
}

pub(crate) fn sample_stats() {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let st = &mut app().stats;
    unsafe {
        let (mut idle, mut kernel, mut user): (FILETIME, FILETIME, FILETIME) = (zeroed(), zeroed(), zeroed());
        if GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0 {
            // kernel time includes idle time
            let (idle, total) = (ft(&idle), ft(&kernel) + ft(&user));
            if st.total != 0 && total > st.total {
                let busy = (total - st.total).saturating_sub(idle - st.idle.min(idle));
                st.cpu = Some((busy * 100 / (total - st.total)).min(100) as u32);
            }
            st.idle = idle;
            st.total = total;
        }
        let mut m: MEMORYSTATUSEX = zeroed();
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut m) != 0 {
            st.mem_total = m.ullTotalPhys;
            st.mem_used = m.ullTotalPhys - m.ullAvailPhys;
        }
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()) + "\\";
        let (mut free, mut total) = (0u64, 0u64);
        if GetDiskFreeSpaceExW(wide(&drive).as_ptr(), &mut free, &mut total, null_mut()) != 0 {
            st.disk_free = free;
            st.disk_total = total;
        }
    }
    st.at = Some(Instant::now());
}

fn gb(b: u64) -> f64 {
    b as f64 / (1u64 << 30) as f64
}

/// Green, then amber, then red as `pct` climbs.
fn load_color(pct: u32) -> u32 {
    match pct {
        0..=69 => rgb(35, 209, 139),
        70..=89 => rgb(240, 180, 60),
        _ => rgb(240, 80, 70),
    }
}

/// "label  [meter] value" items left to right, a clock on the right.
pub(crate) unsafe fn paint_status(dc: HDC, r: &RECT) {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let a = app();
    fill(dc, r, C_BAR);
    fill(dc, &RECT { bottom: r.top + 1, ..*r }, C_SEP);
    let st = &a.stats;
    let mut x = r.left + scale(12);
    let cy = (r.top + r.bottom) / 2 + 1;
    let width = |s: &str| {
        let w: Vec<u16> = s.encode_utf16().collect();
        let old = SelectObject(dc, a.fonts.small as _);
        let mut m = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        DrawTextW(dc, w.as_ptr() as _, w.len() as i32, &mut m, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(dc, old);
        m.right - m.left
    };
    let mut item = |label: &str, pct: Option<u32>, value: String| {
        let lw = width(label);
        text(dc, a.fonts.small, label, &RECT { left: x, right: x + lw, ..*r }, C_DIM, ONE_LINE);
        x += lw + scale(6);
        if let Some(p) = pct {
            let w = scale(44);
            let bar = RECT { left: x, top: cy - scale(3), right: x + w, bottom: cy + scale(3) };
            round_rect(dc, &bar, scale(6), C_HOVER, None);
            let fillw = (w * p.min(100) as i32 / 100).max(if p > 0 { scale(3) } else { 0 });
            if fillw > 0 {
                round_rect(dc, &RECT { right: x + fillw, ..bar }, scale(6), load_color(p), None);
            }
            x += w + scale(6);
        }
        let vr = RECT { left: x, right: x + width(&value), ..*r };
        text(dc, a.fonts.small, &value, &vr, C_TEXT, ONE_LINE);
        x = vr.right + scale(18);
    };
    item("CPU", st.cpu, st.cpu.map_or("—".into(), |c| format!("{c}%")));
    if st.mem_total > 0 {
        let p = (st.mem_used * 100 / st.mem_total) as u32;
        item("메모리", Some(p), format!("{:.1} / {:.1} GB", gb(st.mem_used), gb(st.mem_total)));
    }
    if st.disk_total > 0 {
        let used = st.disk_total - st.disk_free;
        let p = (used * 100 / st.disk_total) as u32;
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        item(&format!("디스크 {drive}"), Some(p), format!("{:.0} GB 남음", gb(st.disk_free)));
    }
    let mut t = zeroed();
    GetLocalTime(&mut t);
    let (h, ampm) = match t.wHour {
        0 => (12, "오전"),
        h @ 1..=11 => (h, "오전"),
        12 => (12, "오후"),
        h => (h - 12, "오후"),
    };
    let clock = RECT { left: r.right - scale(120), right: r.right - scale(12), ..*r };
    text(dc, a.fonts.small, &format!("{ampm} {h}:{:02}", t.wMinute), &clock, C_DIM, DT_RIGHT | ONE_LINE);
}

pub(crate) unsafe fn paint_cmds(dc: HDC) {
    let a = app();
    let p = cmds_panel();
    fill(dc, &p, C_BAR);
    fill(dc, &RECT { right: p.left + 1, ..p }, C_SEP);
    let head = RECT { left: p.left + scale(14), top: p.top + scale(10), right: p.right, bottom: p.top + scale(36) };
    text(dc, a.fonts.bold, "자주 쓰는 명령", &head, C_TEXT, DT_LEFT | ONE_LINE);
    let er = cmd_edit_rect();
    if a.hover == Hit::CmdEdit {
        round_rect(dc, &er, scale(6), C_HOVER, None);
    }
    text(dc, a.fonts.ui, "편집", &er, C_DIM, DT_CENTER | ONE_LINE);

    if a.cmds.is_empty() {
        let r = RECT { top: p.top + scale(46), bottom: p.top + scale(120), ..cmd_row(0) };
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

/// Thin scroll position marker at `x`, beside a list shown in `view`.
pub(crate) unsafe fn paint_thumb(dc: HDC, view: &RECT, x: i32, scroll: i32, total: i32) {
    if let Some((top, h)) = scroll_thumb(scroll, total, view.bottom - view.top, scale(24)) {
        let r = RECT { left: x, top: view.top + top, right: x + scale(4), bottom: view.top + top + h };
        round_rect(dc, &r, scale(4), C_FAINT, None);
    }
}

pub(crate) unsafe fn section(dc: HDC, label: &str, x: i32, y: i32, w: i32) {
    let a = app();
    text(dc, a.fonts.small, label, &RECT { left: x, top: y, right: x + w, bottom: y + scale(20) }, C_DIM, DT_LEFT | ONE_LINE);
}

/// The home tab: profile cards, favorite folders and a shortcut cheat sheet.
/// Clickable areas are recorded in `home_items` for hit testing.
pub(crate) unsafe fn paint_home(dc: HDC, body: &RECT) {
    let a = app();
    a.home_items.clear();
    fill(dc, body, C_ACTIVE);

    let colw = (body.right - body.left - scale(64)).min(scale(760));
    let x0 = (body.left + body.right - colw) / 2;
    let x1 = x0 + colw;
    let mut y = body.top + scale(40);

    text(dc, a.fonts.title, "bashtab", &RECT { left: x0, top: y, right: x1, bottom: y + scale(40) }, C_TEXT, DT_LEFT | ONE_LINE);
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
    for (i, p) in profiles.iter().enumerate() {
        let (col, row) = (i as i32 % per_row, i as i32 / per_row);
        let left = x0 + col * (cw + gap);
        let top = y + row * (ch + gap);
        let r = RECT { left, top, right: left + cw, bottom: top + ch };
        let hovered = a.hover == Hit::Home(a.home_items.len());
        round_rect(dc, &r, scale(12), if hovered { C_CARD_HOVER } else { C_CARD }, Some(C_CARD_EDGE));
        let cy1 = top + scale(22);
        dot(dc, left + scale(16), cy1, scale(8), profile_color(Some(p)));
        let name = RECT { left: left + scale(32), top: cy1 - scale(11), right: r.right - scale(12), bottom: cy1 + scale(11) };
        text(dc, a.fonts.bold, p.label(), &name, C_TEXT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        let (desc, keys) = match p {
            Profile::GitBash => ("Git for Windows · MINGW64", "Ctrl+Shift+T"),
            Profile::Wsl(_) if i == 1 => ("WSL · 기본 배포판", "Ctrl+Shift+L"),
            Profile::Wsl(_) => ("WSL", ""),
        };
        let line2 = RECT { left: left + scale(32), top: top + scale(34), right: r.right - scale(12), bottom: top + scale(54) };
        text(dc, a.fonts.small, desc, &line2, C_DIM, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        text(dc, a.fonts.mono, keys, &name, C_FAINT, DT_RIGHT | ONE_LINE);
        a.home_items.push((r, HomeItem::Profile(p.clone())));
    }
    // the image tools sit in the same grid, after the shells
    for (k, tool) in Tool::ALL.into_iter().enumerate() {
        let i = (profiles.len() + k) as i32;
        let (col, row) = (i % per_row, i / per_row);
        let left = x0 + col * (cw + gap);
        let top = y + row * (ch + gap);
        let r = RECT { left, top, right: left + cw, bottom: top + ch };
        let hovered = a.hover == Hit::Home(a.home_items.len());
        round_rect(dc, &r, scale(12), if hovered { C_CARD_HOVER } else { C_CARD }, Some(C_CARD_EDGE));
        let cy1 = top + scale(22);
        let icon = RECT { left: left + scale(6), top: cy1 - scale(10), right: left + scale(26), bottom: cy1 + scale(10) };
        let (glyph, desc) = match tool {
            Tool::Pdf => ("\u{EA90}", "JPG·PNG·WebP·HEIC 등을 PDF로"),
            Tool::Tiff => ("\u{E8C8}", "여러 장을 TIFF 한 파일로"),
            Tool::Jpg => ("\u{EB9F}", "이미지를 JPG로 (TIFF는 쪽마다)"),
        };
        text(dc, a.fonts.icons, glyph, &icon, C_ACCENT, DT_CENTER | ONE_LINE);
        let name = RECT { left: left + scale(32), top: cy1 - scale(11), right: r.right - scale(12), bottom: cy1 + scale(11) };
        text(dc, a.fonts.bold, tool.title(), &name, C_TEXT, DT_LEFT | ONE_LINE);
        let desc = match a.converting {
            Some(t) if t == tool && t == Tool::Jpg => "바꾸는 중…",
            Some(t) if t == tool => "만드는 중…",
            _ => desc,
        };
        let line2 = RECT { left: left + scale(32), top: top + scale(34), right: r.right - scale(12), bottom: top + scale(54) };
        text(dc, a.fonts.small, desc, &line2, C_DIM, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
        a.home_items.push((r, HomeItem::Convert(tool)));
    }
    let i = (profiles.len() + Tool::ALL.len()) as i32;
    let (left, top) = (x0 + i % per_row * (cw + gap), y + i / per_row * (ch + gap));
    let r = RECT { left, top, right: left + cw, bottom: top + ch };
    let hovered = a.hover == Hit::Home(a.home_items.len());
    round_rect(dc, &r, scale(12), if hovered { C_CARD_HOVER } else { C_CARD }, Some(C_CARD_EDGE));
    let icon = RECT { left: left + scale(6), top: top + scale(12), right: left + scale(26), bottom: top + scale(32) };
    text(dc, a.fonts.icons, "\u{E8B7}", &icon, C_ACCENT, DT_CENTER | ONE_LINE);
    let name = RECT { left: left + scale(32), top: top + scale(11), right: r.right - scale(12), bottom: top + scale(33) };
    text(dc, a.fonts.bold, "Git 저장소", &name, C_TEXT, DT_LEFT | ONE_LINE);
    let line2 = RECT { top: top + scale(34), bottom: top + scale(54), ..name };
    text(dc, a.fonts.small, &repos_view::card_text(), &line2, C_DIM, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
    a.home_items.push((r, HomeItem::ReposOpen));
    let cards = i + 1;
    let rows = (cards + per_row - 1) / per_row;
    y += rows * (ch + gap) + scale(20);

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
}

pub(crate) unsafe fn paint(hwnd: HWND) {
    let a = app();
    let mut ps: PAINTSTRUCT = zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let rc = client_rect();
    let bh = bar_h();

    // whole client, double-buffered; WS_CLIPCHILDREN keeps the mintty window intact
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, rc.right.max(1), rc.bottom.max(1));
    let old_bmp = SelectObject(mem, bmp as _);
    SetBkMode(mem, TRANSPARENT as _);

    paint_bar(mem, &rc);
    let body = RECT { left: 0, top: bh, right: rc.right, bottom: body_bottom() };
    if a.status_bar {
        paint_status(mem, &status_rect());
    }
    match a.tabs.get(a.active) {
        // the home page can be taller than the window: keep it off the status bar
        Some(t) if t.is_home() => {
            let saved = SaveDC(mem);
            IntersectClipRect(mem, body.left, body.top, body.right, body.bottom);
            if t.repos.is_some() {
                repos_view::paint(mem, &body);
            } else {
                paint_home(mem, &body);
            }
            RestoreDC(mem, saved);
        }
        Some(t) => {
            fill(mem, &body, C_TERM_BG);
            let rects = pane_rects(t, &term_area(), pane_gap());
            if t.panes.len() > 1 {
                // gaps between panes, the focused one outlined
                fill(mem, &term_area(), C_BAR);
                let g = pane_gap() / 2;
                if let Some(r) = rects.get(t.focus) {
                    let ring = RECT { left: r.left - g, top: r.top - g, right: r.right + g, bottom: r.bottom + g };
                    fill(mem, &ring, C_ACCENT);
                }
            }
            for (p, r) in t.panes.iter().zip(&rects) {
                if p.hwnd.is_null() {
                    fill(mem, r, C_TERM_BG);
                    let msg = format!("{} 시작 중…", p.profile.label());
                    text(mem, a.fonts.ui, &msg, r, C_DIM, DT_CENTER | ONE_LINE);
                }
            }
            if cmds_visible() {
                paint_cmds(mem);
            }
        }
        None => fill(mem, &body, C_TERM_BG),
    }

    BitBlt(hdc, 0, 0, rc.right, rc.bottom, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as _);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

fn set_hotkeys(on: bool) {
    let h = app().main;
    unsafe {
        if on {
            RegisterHotKey(h, HK_NEW, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, 'T' as u32);
            RegisterHotKey(h, HK_NEW_WSL, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, 'L' as u32);
            RegisterHotKey(h, HK_PANE_ADD, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, 'D' as u32);
            RegisterHotKey(h, HK_CLOSE, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, 'W' as u32);
            RegisterHotKey(h, HK_NEXT, MOD_CONTROL, VK_TAB as u32);
            RegisterHotKey(h, HK_PREV, MOD_CONTROL | MOD_SHIFT, VK_TAB as u32);
            for d in 1..=9 {
                RegisterHotKey(h, HK_TAB + d, MOD_ALT | MOD_NOREPEAT, '0' as u32 + d as u32);
            }
        } else {
            for id in [HK_NEW, HK_NEW_WSL, HK_PANE_ADD, HK_CLOSE, HK_NEXT, HK_PREV] {
                UnregisterHotKey(h, id);
            }
            for d in 1..=9 {
                UnregisterHotKey(h, HK_TAB + d);
            }
        }
    }
}

fn on_hotkey(id: i32) {
    dlog(&format!("hotkey {id}"));
    let a = app();
    match id {
        HK_NEW => spawn_tab(Profile::GitBash),
        HK_NEW_WSL => spawn_default_wsl(),
        HK_PANE_ADD => {
            let n = a.tabs.get(a.active).filter(|t| !t.is_home()).map_or(0, |t| t.panes.len());
            if n > 0 && n < MAX_PANES {
                split_tab(a.active, n + 1);
            }
        }
        HK_CLOSE => close_tab(a.active),
        HK_NEXT => cycle(1),
        HK_PREV => cycle(-1),
        _ if id > HK_TAB && id <= HK_TAB + 9 => {
            let n = (id - HK_TAB) as usize;
            let len = a.tabs.len();
            if len > 0 {
                activate(if n == 9 { len - 1 } else { n - 1 });
            }
        }
        _ => {}
    }
}

fn mouse_xy(lp: LPARAM) -> (i32, i32) {
    ((lp & 0xffff) as i16 as i32, ((lp >> 16) & 0xffff) as i16 as i32)
}

fn set_hover(h: Hit) {
    let a = app();
    if h != a.hover {
        a.hover = h;
        unsafe { InvalidateRect(a.main, null(), 0) };
    }
}

fn track_mouse(hwnd: HWND, nonclient: bool) {
    let a = app();
    let flag = if nonclient { &mut a.tracking_nc } else { &mut a.tracking };
    if *flag {
        return;
    }
    let mut tme = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: if nonclient { TME_LEAVE | TME_NONCLIENT } else { TME_LEAVE },
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe { TrackMouseEvent(&mut tme) };
    *flag = true;
}

fn toggle_maximize() {
    unsafe { ShowWindow(app().main, if is_maximized() { SW_RESTORE } else { SW_MAXIMIZE }) };
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let a = app();
    match msg {
        WM_NCCREATE => {
            a.main = hwnd;
            a.dpi = GetDpiForWindow(hwnd).max(96);
        }
        // Drop the system caption; keep the side/bottom resize frame.
        WM_NCCALCSIZE if wp != 0 => {
            let p = &mut *(lp as *mut NCCALCSIZE_PARAMS);
            let top = p.rgrc[0].top;
            DefWindowProcW(hwnd, msg, wp, lp);
            p.rgrc[0].top = top;
            if IsZoomed(hwnd) != 0 {
                // a maximized window hangs over the monitor edge by the frame size
                p.rgrc[0].top += frame_thickness();
            }
            return 0;
        }
        WM_NCHITTEST => {
            let def = DefWindowProcW(hwnd, msg, wp, lp);
            if def != HTCLIENT as LRESULT {
                return def;
            }
            let (sx, sy) = mouse_xy(lp);
            let mut pt = POINT { x: sx, y: sy };
            ScreenToClient(hwnd, &mut pt);
            if !is_maximized() && pt.y < frame_thickness() {
                let corner = frame_thickness() * 2;
                let w = client_rect().right;
                return if pt.x < corner {
                    HTTOPLEFT
                } else if pt.x >= w - corner {
                    HTTOPRIGHT
                } else {
                    HTTOP
                } as LRESULT;
            }
            if pt.y < bar_h() {
                return match hit(pt.x, pt.y) {
                    Hit::None => HTCAPTION,
                    Hit::Max => HTMAXBUTTON, // enables the Windows 11 snap layout flyout
                    _ => HTCLIENT,
                } as LRESULT;
            }
            return HTCLIENT as LRESULT;
        }
        WM_NCMOUSEMOVE => {
            set_hover(if wp == HTMAXBUTTON as usize { Hit::Max } else { Hit::None });
            track_mouse(hwnd, true);
        }
        WM_NCMOUSELEAVE => {
            a.tracking_nc = false;
            if a.hover == Hit::Max {
                set_hover(Hit::None);
            }
        }
        WM_NCLBUTTONDOWN if wp == HTMAXBUTTON as usize => return 0,
        WM_NCLBUTTONUP if wp == HTMAXBUTTON as usize => {
            toggle_maximize();
            return 0;
        }
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lp as *mut MINMAXINFO);
            mmi.ptMinTrackSize = POINT { x: scale(520), y: scale(360) };
            return 0;
        }
        WM_PAINT => {
            paint(hwnd);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_SIZE => {
            layout();
            redraw_active();
            InvalidateRect(hwnd, null(), 0);
            return 0;
        }
        WM_TIMER if wp == TIMER_POLL => {
            poll();
            return 0;
        }
        WM_ACTIVATE => {
            a.focused = wp & 0xffff != WA_INACTIVE as usize;
            InvalidateRect(hwnd, null(), 0);
            if a.focused {
                set_hotkeys(true);
                focus_active();
                redraw_active();
                return 0;
            }
            set_hotkeys(false);
        }
        WM_SETFOCUS => {
            focus_active();
            return 0;
        }
        WM_HOTKEY => {
            on_hotkey(wp as i32);
            return 0;
        }
        WM_SETCURSOR if (lp & 0xffff) as u32 == HTCLIENT => {
            let mut pt: POINT = zeroed();
            GetCursorPos(&mut pt);
            ScreenToClient(hwnd, &mut pt);
            let h = hit(pt.x, pt.y);
            if let Hit::Sash(s) = h {
                sash_cursor(s);
                return 1;
            }
            if matches!(h, Hit::Home(_) | Hit::Cmd(_) | Hit::CmdEdit) {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                return 1;
            }
        }
        WM_MOUSEMOVE => {
            let (x, y) = mouse_xy(lp);
            if a.drag.is_some() {
                drag_tab(x, y);
                return 0;
            }
            if let Some(s) = a.resize {
                sash_cursor(s);
                resize_to(s, x, y);
                return 0;
            }
            set_hover(hit(x, y));
            track_mouse(hwnd, false);
            return 0;
        }
        WM_CAPTURECHANGED => {
            if a.resize.take().is_some() {
                focus_active();
            }
            if a.drag.take().is_some() {
                drop_overlay(None);
                refresh();
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            a.tracking = false;
            set_hover(Hit::None);
            return 0;
        }
        WM_LBUTTONDOWN => {
            let (x, y) = mouse_xy(lp);
            let h = hit(x, y);
            a.pressed = h;
            match h {
                Hit::Tab(i) => {
                    let into = a.tabs.get(a.active).filter(|_| a.active != i).and_then(|t| t.panes.first()).map(|p| p.child.id());
                    activate(i);
                    let grab = x - tab_rect(i).left;
                    a.drag = Some(Drag { idx: i, grab, start: x, x, moving: false, into, drop: None });
                    SetCapture(hwnd);
                }
                Hit::Close(i) => close_tab(i),
                Hit::Plus => new_home_tab(),
                Hit::Menu => show_menu(),
                Hit::Cmds => toggle_commands(),
                Hit::Split => split_menu(),
                Hit::Sash(s) => {
                    a.resize = Some(s);
                    sash_cursor(s);
                    SetCapture(hwnd);
                }
                _ => {}
            }
            return 0;
        }
        WM_LBUTTONUP => {
            if a.drag.as_ref().is_some_and(|d| d.drop.is_some()) {
                drop_tab();
            }
            if a.drag.is_some() || a.resize.is_some() {
                ReleaseCapture(); // WM_CAPTURECHANGED ends the drag
                a.pressed = Hit::None;
                return 0;
            }
            let (x, y) = mouse_xy(lp);
            let h = hit(x, y);
            if h == a.pressed {
                match h {
                    Hit::Min => {
                        ShowWindow(hwnd, SW_MINIMIZE);
                    }
                    Hit::Max => toggle_maximize(),
                    Hit::CloseWin => {
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    }
                    Hit::Home(i) => home_click(i),
                    Hit::Cmd(i) => run_command(i, true),
                    Hit::CmdEdit => edit_commands(),
                    _ => {}
                }
            }
            a.pressed = Hit::None;
            return 0;
        }
        WM_RBUTTONUP => {
            let (x, y) = mouse_xy(lp);
            match hit(x, y) {
                Hit::Plus | Hit::Menu => show_menu(),
                Hit::Tab(i) | Hit::Close(i) => tab_menu(i),
                Hit::Cmd(i) => command_menu(i),
                Hit::Home(i) => {
                    if let Some((_, item @ (HomeItem::Fav(_) | HomeItem::Recent(_) | HomeItem::Repo(_)))) = a.home_items.get(i).cloned() {
                        folder_menu(item);
                    }
                }
                _ => {}
            }
            return 0;
        }
        WM_MBUTTONUP => {
            let (x, y) = mouse_xy(lp);
            if let Hit::Tab(i) | Hit::Close(i) = hit(x, y) {
                close_tab(i);
            }
            return 0;
        }
        WM_DROPFILES => {
            let drop = wp as HDROP;
            let n = DragQueryFileW(drop, u32::MAX, null_mut(), 0);
            let mut paths = Vec::new();
            for i in 0..n {
                let mut buf = [0u16; 1024];
                let len = DragQueryFileW(drop, i, buf.as_mut_ptr(), buf.len() as u32) as usize;
                paths.push(String::from_utf16_lossy(&buf[..len]));
            }
            DragFinish(drop);
            // folders become favorites (as before); image files get a menu
            // of the image tools
            let (folders, files): (Vec<PathBuf>, Vec<PathBuf>) = paths.iter().map(PathBuf::from).partition(|p| p.is_dir());
            for f in &folders {
                add_favorite(&f.to_string_lossy());
            }
            if !files.is_empty() {
                if let Some(t) = a.converting {
                    message_box(&busy_message(t));
                } else if let Some((images, skipped)) = images_of(files) {
                    let items: Vec<(usize, String)> = Tool::ALL
                        .iter()
                        .enumerate()
                        .map(|(k, t)| (MENU_CONVERT + k, if *t == Tool::Tiff { "TIFF 만들기 (한 파일로)".into() } else { t.title().into() }))
                        .collect();
                    let mut pt: POINT = zeroed();
                    GetCursorPos(&mut pt);
                    SetForegroundWindow(hwnd); // so the menu closes when clicking elsewhere
                    let cmd = popup(&items, pt);
                    if let Some(t) = cmd.checked_sub(MENU_CONVERT).and_then(|k| Tool::ALL.get(k)) {
                        convert(*t, images, skipped);
                    }
                }
            }
            return 0;
        }
        WM_CONVERT_DONE => {
            convert_done();
            return 0;
        }
        repos_view::WM_REPOS_DONE => {
            repos_view::scan_done();
            return 0;
        }
        WM_MOUSEWHEEL => {
            let (x, y) = mouse_xy(lp); // on the screen, unlike the button messages
            let mut pt = POINT { x, y };
            ScreenToClient(hwnd, &mut pt);
            if on_wheel((wp >> 16) as i16 as i32, pt.x, pt.y) {
                return 0;
            }
        }
        WM_DPICHANGED => {
            a.dpi = ((wp >> 16) & 0xffff) as u32;
            update_fonts();
            let r = &*(lp as *const RECT);
            SetWindowPos(hwnd, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            return 0;
        }
        // First close: ask each mintty to close so it hangs up bash (killing
        // mintty would orphan bash); the window goes away once the poll timer
        // sees every tab gone. Closing again while that is pending forces it.
        WM_CLOSE => {
            if a.closing {
                for t in a.tabs.iter_mut() {
                    t.kill_tree();
                }
                DestroyWindow(hwnd);
                return 0;
            }
            a.closing = true;
            a.tabs.retain(|t| !t.is_home());
            for p in a.tabs.iter_mut().flat_map(|t| t.panes.iter_mut()) {
                p.close();
            }
            if a.tabs.is_empty() {
                DestroyWindow(hwnd);
            } else {
                a.active = 0;
                layout();
                refresh();
            }
            return 0;
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn main() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as _); // folder picker

        let Some(mintty) = find_or_install_mintty() else { return };

        let local = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into());
        let data_dir = Path::new(&local).join("bashtab");
        let _ = std::fs::create_dir_all(&data_dir);
        let rc = data_dir.join("fast-rc.sh");
        let _ = std::fs::write(&rc, FAST_RC.replace("\r\n", "\n"));

        APP = Box::into_raw(Box::new(App {
            main: null_mut(),
            tabs: Vec::new(),
            active: 0,
            mintty,
            wsl: format!(r"{}\System32\wsl.exe", std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()))
                .replace('\\', "/"),
            distros: wsl_distros(),
            favorites: Vec::new(),
            recent: Vec::new(),
            repos: Default::default(),
            cmds: Vec::new(),
            cmds_mtime: None,
            cmds_open: true,
            cmds_scroll: 0,
            wheel_rest: 0,
            utf8_console: false,
            status_bar: true,
            stats: Stats::default(),
            term_font: String::new(),
            term_size: DEFAULT_FONT_SIZE,
            rc: rc.to_string_lossy().replace('\\', "/"),
            home: std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into()),
            data_dir,
            dpi: GetDpiForSystem().max(96),
            fonts: Fonts {
                ui: null_mut(),
                bold: null_mut(),
                title: null_mut(),
                small: null_mut(),
                mono: null_mut(),
                icons: null_mut(),
            },
            icon_face: icon_face(),
            hover: Hit::None,
            pressed: Hit::None,
            tracking: false,
            tracking_nc: false,
            closing: false,
            focused: true,
            home_items: Vec::new(),
            drag: None,
            resize: None,
            converting: None,
        }));
        app().favorites = load_favorites();
        app().recent = load_recent();
        repos_view::load();
        load_settings();

        let hinst = GetModuleHandleW(null());
        let class = wide("BashtabWindow");
        let icon = LoadImageW(hinst, 1 as _, IMAGE_ICON, 0, 0, LR_DEFAULTSIZE | LR_SHARED);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hIcon: icon as _,
            hIconSm: icon as _,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..zeroed()
        };
        RegisterClassExW(&wc);

        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("bashtab").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            scale(1100),
            scale(720),
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        if hwnd.is_null() {
            message_box("창을 만들 수 없습니다.");
            return;
        }
        let dark: i32 = 1;
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as _, &dark as *const i32 as _, 4);
        // re-run WM_NCCALCSIZE so the custom frame applies from the start
        SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER);
        DragAcceptFiles(hwnd, 1);

        update_fonts();
        new_home_tab();
        ShowWindow(hwnd, SW_SHOW);
        SetTimer(hwnd, TIMER_POLL, 100, None);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_dir_can_be_overridden() {
        // The only test touching this variable, so no race with other tests.
        std::env::set_var("BASHTAB_GIT_DIR", r"D:\PortableGit\");
        assert_eq!(git_dir(), r"D:\PortableGit");
        assert_eq!(mintty_path(&git_dir()), r"D:\PortableGit\usr\bin\mintty.exe");
        std::env::set_var("BASHTAB_GIT_DIR", "");
        assert_ne!(git_dir(), "", "an empty override falls back to the normal search");
        std::env::remove_var("BASHTAB_GIT_DIR");
    }

    #[test]
    fn installs_git_with_winget_without_agreeing_for_the_user() {
        assert_eq!(WINGET_GIT.join(" "), "install --id Git.Git -e --source winget");
        assert!(!WINGET_GIT.iter().any(|a| a.starts_with("--accept")));
    }

    #[test]
    fn suggests_a_tiff_name_that_is_not_an_input() {
        let paths = |names: &[&str]| names.iter().map(|n| Path::new(r"C:\scans").join(n)).collect::<Vec<_>>();
        assert_eq!(default_name(&paths(&["a.jpg", "b.jpg"]), "tif"), "a.tif");
        assert_eq!(default_name(&paths(&["a.tif", "b.tif"]), "tif"), "a_합본.tif");
        assert_eq!(default_name(&paths(&["A.TIF", "b.tif"]), "tif"), "A_합본.tif", "case-insensitive, like Windows");
        assert_eq!(default_name(&paths(&["a.png", "a.tif"]), "tif"), "a_합본.tif", "any input, not just the first");
        assert_eq!(default_name(&paths(&["a.tif"]), "pdf"), "a.pdf");
    }

    #[test]
    fn scrolling_stays_inside_the_list() {
        assert_eq!(clamp_scroll(-5, 500, 200), 0);
        assert_eq!(clamp_scroll(999, 500, 200), 300);
        assert_eq!(clamp_scroll(50, 100, 200), 0, "everything fits");
        assert_eq!(scroll_thumb(0, 200, 200, 24), None);
        assert_eq!(scroll_thumb(0, 10, 0, 24), None, "no room at all");
        assert_eq!(scroll_thumb(0, 400, 200, 24), Some((0, 100)));
        assert_eq!(scroll_thumb(999, 400, 200, 24), Some((100, 100)), "ends at the bottom");
        assert_eq!(scroll_thumb(0, 100_000, 200, 24), Some((0, 24)));
    }

    #[test]
    fn joins_hangul_from_a_mac() {
        let apart = "\u{1100}\u{1169}\u{11BC}\u{1107}\u{116E}\u{110C}\u{1161}\u{1105}\u{116D}";
        assert_eq!(join_hangul(apart), "공부자료");
        for same in ["공부자료 abc", "ㄱㅏ", "\u{1161}", ""] {
            assert_eq!(join_hangul(same), same);
        }
    }

    #[test]
    fn small_wheel_steps_add_up() {
        let mut rest = 0;
        assert_eq!((0..120).map(|_| wheel_px(&mut rest, 1, 96)).sum::<i32>(), 96);
        assert_eq!(rest, 0);
        assert_eq!(wheel_px(&mut rest, -120, 96), -96);
    }

    #[test]
    fn says_which_conversion_is_running() {
        assert_eq!(busy_message(Tool::Pdf), "PDF를 만드는 중이에요. 끝난 다음 다시 해 주세요.");
        assert_eq!(busy_message(Tool::Tiff), "TIFF를 만드는 중이에요. 끝난 다음 다시 해 주세요.");
        assert_eq!(busy_message(Tool::Jpg), "JPG로 바꾸는 중이에요. 끝난 다음 다시 해 주세요.");
    }

    #[test]
    fn explains_why_the_install_failed() {
        let m = winget_failure(Some(0x8A15_0011));
        assert!(m.contains("0x8A150011"), "{m}");
        assert!(m.contains(GIT_URL));
        assert!(winget_failure(None).contains("실행하지 못했어요"));
        for code in [WINGET_CTRL_SIGNAL, STATUS_CONTROL_C_EXIT] {
            assert!(winget_failure(Some(code)).contains("창이 닫혀서"));
        }
        for code in [0, WINGET_ALREADY_INSTALLED, WINGET_NO_UPDATE] {
            let m = winget_failure(Some(code));
            assert!(m.contains("BASHTAB_GIT_DIR") && !m.contains("코드"), "{m}");
        }
    }
}
