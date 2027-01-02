//! The application state, and the types shared between the modules.

use std::collections::HashMap;
use std::path::PathBuf;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;

use crate::audio::Format;
use crate::audio_view::Audio;
use crate::commands::{Cmd, CmdRow};
use crate::convert_ui::*;
use crate::diff::Vcs;
use crate::drag::*;
use crate::find_view;
use crate::github_view;
use crate::momentum::Momentum;
use crate::rdp::Desktop;
use crate::repos_view;
use crate::session::Session;
use crate::ssh::Host;
use crate::status::*;
use crate::tabs::*;
use crate::update;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Profile {
    GitBash,
    Wsl(String), // distribution name
    Ssh(String), // Host in ~/.ssh/config
    Sftp(String), // the same, to copy files
}

impl Profile {
    pub(crate) fn label(&self) -> &str {
        match self {
            Profile::GitBash => "Git Bash",
            Profile::Wsl(d) | Profile::Ssh(d) | Profile::Sftp(d) => d,
        }
    }

    /// What the tab is called until the program in it says otherwise.
    pub(crate) fn title(&self) -> String {
        match self {
            Profile::Sftp(d) => format!("SFTP: {d}"),
            _ => self.label().to_string(),
        }
    }

    /// On another computer, so the folders of this one mean nothing there.
    pub(crate) fn is_remote(&self) -> bool {
        matches!(self, Profile::Ssh(_) | Profile::Sftp(_))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Hit {
    None,
    Tab(usize),
    Close(usize),
    TabsLeft, // scroll a tab row that is too long
    TabsRight,
    Plus,
    Menu,
    Min,
    Max,
    CloseWin,
    Home(usize), // index into App::home_items
    Cmds,        // command panel toggle in the tab bar
    Split,       // pane layout picker in the tab bar
    Sash(Sash),  // border between panes, dragged to resize them
    Cmd(usize),  // index into App::cmds_rows
    CmdEdit,
    CmdDiff, // "변경 내용 보기" under the commands
    Found(usize), // index into App::find.rows
    FindClear,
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
    Version, // release notes of this version
    Update,  // install the newer version, or restart into it
    Options,
    Momentum, // sign in, or the account
    ImagesOpen,
    Convert(Tool),
    AudioOpen,
    Audio(Format),
    AudioStop,
    DiffAll, // the changes of every file
    DiffFile(usize), // of one, index into its list
    DiffVcs(Vcs), // of git or svn, in a folder that has both
    DiffPrev,
    DiffNext,
    DiffReload,
    DiffNow, // changes not committed yet
    DiffLog, // the commits
    DiffCommit(usize), // index into them
    DiffMore, // older ones
    HomeOpen, // from a list page back to the home page
    ReposOpen,
    ReposScan,
    Repo(usize), // index into App::repos.list
    GitHubOpen,
    GitHubReload,
    GitHub(usize), // tick a repository, index into the list on GitHub
    GitHubAll,
    GitHubClone,
    GitHubLogin,
    GhSite,
    SshOpen,
    SshAdd,
    SshEdit,
    Ssh(usize), // index into App::hosts
    RdpOpen,
    RdpAdd,
    RdpEdit,
    Rdp(usize), // index into App::desktops
    Hiware, // start the HIWARE client
}

pub(crate) struct Fonts {
    pub(crate) ui: HFONT,
    pub(crate) bold: HFONT,
    pub(crate) title: HFONT,
    pub(crate) small: HFONT,
    pub(crate) mono: HFONT,
    pub(crate) icons: HFONT,
    // the tab bar and the home tab
    pub(crate) body: HFONT,
    pub(crate) strong: HFONT,
    pub(crate) tile: HFONT, // names of recent folders
    pub(crate) code: HFONT, // branches
    pub(crate) icons_mid: HFONT,
    pub(crate) icons_big: HFONT,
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
    pub(crate) branches: HashMap<String, String>, // recent folder -> branch checked out there
    pub(crate) repos: repos_view::Repos,
    pub(crate) github: github_view::GitHub,
    pub(crate) hosts: Vec<Host>, // servers in ~/.ssh/config
    pub(crate) desktops: Vec<Desktop>, // PCs for Remote Desktop
    pub(crate) cmds: Vec<Cmd>, // from commands.txt
    pub(crate) cmds_mtime: Option<std::time::SystemTime>,
    pub(crate) cmds_open: bool, // panel shown beside terminal tabs
    pub(crate) cmds_toggled: Vec<String>, // groups folded or opened by the user
    pub(crate) cmds_scroll: i32,
    pub(crate) cmds_height: i32, // of everything in the list
    pub(crate) cmds_rows: Vec<(RECT, CmdRow)>, // rebuilt on every paint of the panel
    pub(crate) find: find_view::Find,
    pub(crate) wheel_rest: i32, // wheel movement too small to scroll a pixel yet
    // Git Bash panes switch their console to code page 65001, so Windows
    // programs (java, …) that print UTF-8 show up right instead of being read
    // as the system code page (949 on Korean Windows).
    pub(crate) utf8_console: bool,
    pub(crate) tabs_multi: bool, // too many tabs wrap into rows instead of scrolling
    pub(crate) tabs_scroll: i32, // may be past the end; read it with tabs_scroll()
    pub(crate) tabs_seen: (usize, usize, i32), // active tab, tab count and width layout() last scrolled for
    pub(crate) update_check: bool, // look for new versions; off only by hand in settings.ini
    pub(crate) update: update::Update,
    pub(crate) momentum: Momentum,
    pub(crate) hiware_pick: String, // HIWARE as chosen by hand; empty = look for its shortcut
    pub(crate) hiware: Option<std::path::PathBuf>, // what starts HIWARE, if it is on this PC
    pub(crate) restore_tabs: bool, // open the last tabs at the start; off only by hand in settings.ini
    pub(crate) session: Session,
    pub(crate) status_bar: bool, // thin bar at the bottom with CPU, memory, disk, clock
    pub(crate) stats: Stats,
    pub(crate) term_font: String, // passed to mintty as Font=; empty = mintty's own setting
    pub(crate) term_size: i32,    // points, mintty FontHeight=
    pub(crate) rc: String,
    pub(crate) ssh_script: String,
    pub(crate) github_script: String,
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
    pub(crate) hotkeys_missing: Vec<i32>, // shortcuts another window still holds
    pub(crate) misfits: u32, // polls in a row that found a pane out of place
    pub(crate) home_items: Vec<(RECT, HomeItem)>, // rebuilt on every paint of the home tab
    pub(crate) drag: Option<Drag>,
    pub(crate) resize: Option<Sash>, // pane border being dragged
    pub(crate) converting: Option<Tool>, // the image conversion running (one at a time)
    pub(crate) audio: Audio,
}

// Single-threaded Win32 UI; the window procedure is the only user.
pub(crate) static mut APP: *mut App = null_mut();

pub(crate) fn app() -> &'static mut App {
    unsafe { &mut *APP }
}

pub(crate) fn scale(v: i32) -> i32 {
    v * app().dpi as i32 / 96
}
