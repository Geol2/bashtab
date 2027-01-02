#![windows_subsystem = "windows"]

//! bashtab: a tab strip that hosts Git for Windows' own mintty windows.
//! Each terminal tab is a real mintty process whose window is re-parented
//! into ours; the home tab is drawn by us. The system title bar is replaced
//! by the tab strip (Chrome style).

mod app;
mod audio;
mod audio_view;
mod closing;
mod commands;
mod convert;
mod convert_ui;
mod diff;
mod diff_view;
mod drag;
mod find;
mod find_view;
mod folders;
mod git_setup;
mod github;
mod github_view;
mod hiware;
mod home;
mod http;
mod images_view;
mod layout;
mod menu;
mod momentum;
mod nav;
mod paint;
mod list_page;
mod pdf;
mod rdp;
mod rdp_view;
mod repos;
mod repos_view;
mod server_form;
mod server_groups;
mod session;
mod settings;
mod smooth;
mod ssh;
mod ssh_view;
mod status;
mod svn;
mod tabs;
mod update;
mod win;
mod wsl;

use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use app::*;
use commands::*;
use convert_ui::*;
use drag::*;
use folders::*;
use git_setup::*;
use home::*;
use layout::*;
use menu::*;
use paint::*;
use settings::*;
use status::*;
use tabs::*;
use win::*;
use win::{WM_MOUSELEAVE, WM_NCMOUSELEAVE};
use wsl::*;

/// Startup script that replaces /etc/profile without spawning processes.
const FAST_RC: &str = include_str!("../fast-rc.sh");

/// Runs ssh in SSH tabs.
const SSH_TAB: &str = include_str!("../ssh-tab.sh");

/// Signs in to GitHub or clones, in a tab the GitHub page opens.
const GITHUB_TAB: &str = include_str!("../github-tab.sh");

const TIMER_POLL: usize = 1;
const HK_NEW: i32 = 1;
const HK_CLOSE: i32 = 2;
const HK_NEXT: i32 = 3;
const HK_PREV: i32 = 4;
const HK_NEW_WSL: i32 = 5;
const HK_PANE_ADD: i32 = 6;
const HK_QUIT: i32 = 7;
const HK_TAB: i32 = 10; // HK_TAB + 1..=9

/// Mouse wheel at a client position; false if nothing there scrolls.
fn on_wheel(delta: i32, x: i32, y: i32) -> bool {
    let a = app();
    if cmds_visible() && inside(&cmds_panel(), x, y) {
        let px = wheel_px(&mut a.wheel_rest, delta, scale(104));
        if find_view::searching() {
            find_view::wheel(px);
        } else {
            commands::wheel(px);
        }
        a.hover = hit(x, y);
        refresh();
        return true;
    }
    if y < bar_h() {
        if strip().view.is_none() {
            return false;
        }
        scroll_tabs(-wheel_px(&mut a.wheel_rest, delta, strip().w));
        a.hover = hit(x, y);
        refresh();
        return true;
    }
    diff_view::wheel(delta, x) || list_page::wheel(delta) || home::wheel(delta)
}

/// Our shortcuts: id, modifiers and key.
fn hotkeys() -> Vec<(i32, u32, u32)> {
    let ctrl_shift = MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT;
    let mut keys = vec![
        (HK_NEW, ctrl_shift, 'T' as u32),
        (HK_NEW_WSL, ctrl_shift, 'L' as u32),
        (HK_PANE_ADD, ctrl_shift, 'D' as u32),
        (HK_CLOSE, ctrl_shift, 'W' as u32),
        (HK_QUIT, MOD_ALT | MOD_NOREPEAT, VK_F4 as u32), // mintty would close one pane without asking
        (HK_NEXT, MOD_CONTROL, VK_TAB as u32),
        (HK_PREV, MOD_CONTROL | MOD_SHIFT, VK_TAB as u32),
    ];
    keys.extend((1..=9).map(|d| (HK_TAB + d, MOD_ALT | MOD_NOREPEAT, '0' as u32 + d as u32)));
    keys
}

/// Take the shortcuts while our window is active, and give them back.
fn set_hotkeys(on: bool) {
    let a = app();
    for (id, ..) in hotkeys() {
        unsafe { UnregisterHotKey(a.main, id) };
    }
    a.hotkeys_missing = if on { hotkeys().into_iter().map(|k| k.0).collect() } else { Vec::new() };
    retry_hotkeys();
}

/// Register the shortcuts we don't have yet. Another window can still hold
/// them when ours becomes active (a second bashtab lets go a moment later),
/// and mintty would act on them instead: its Ctrl+Shift+D is "default size".
fn retry_hotkeys() {
    let a = app();
    if a.hotkeys_missing.is_empty() {
        return;
    }
    for (id, mods, key) in hotkeys() {
        if a.hotkeys_missing.contains(&id) && unsafe { RegisterHotKey(a.main, id, mods, key) } != 0 {
            a.hotkeys_missing.retain(|&m| m != id);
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
        HK_CLOSE => quick_close(a.active),
        HK_QUIT => unsafe {
            PostMessageW(a.main, WM_CLOSE, 0, 0);
        },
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
            retry_hotkeys();
            update::tick();
            session::tick();
            return 0;
        }
        WM_ACTIVATE => {
            a.focused = wp & 0xffff != WA_INACTIVE as usize;
            InvalidateRect(hwnd, null(), 0);
            if a.focused {
                set_hotkeys(true);
                update::returned();
                if list_page::showing(list_page::Page::Ssh) {
                    ssh_view::reload(); // the config may have been edited
                }
                if list_page::showing(list_page::Page::Rdp) {
                    rdp_view::reload();
                }
                if a.tabs.get(a.active).is_some_and(Tab::is_home) {
                    read_branches(); // another program may have switched them
                }
                diff_view::shown(); // files may have been edited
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
        WM_KEYDOWN if diff_view::key(wp as u16) => return 0,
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
            if matches!(h, Hit::Home(_) | Hit::Cmd(_) | Hit::CmdEdit | Hit::CmdDiff | Hit::Found(_) | Hit::FindClear) {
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
                    a.drag = Some(Drag { idx: i, grab, start: (x, y), x, moving: false, into, drop: None });
                    SetCapture(hwnd);
                }
                Hit::Close(i) => close_tab(i),
                Hit::TabsLeft | Hit::TabsRight => {
                    page_tabs(if h == Hit::TabsLeft { -1 } else { 1 });
                    refresh();
                }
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
                    Hit::Cmd(i) => click_row(i),
                    Hit::CmdEdit => edit_commands(),
                    Hit::CmdDiff => diff_view::open_for_tab(a.active),
                    Hit::Found(i) => find_view::click(i),
                    Hit::FindClear => find_view::clear(),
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
                Hit::Cmd(i) => row_menu(i),
                Hit::Home(i) => {
                    if let Some((_, item @ (HomeItem::Fav(_) | HomeItem::Recent(_) | HomeItem::Repo(_)))) = a.home_items.get(i).cloned() {
                        folder_menu(item);
                    } else if let Some((_, item @ (HomeItem::Ssh(_) | HomeItem::Rdp(_)))) = a.home_items.get(i).cloned() {
                        server_menu(item);
                    } else if let Some((_, HomeItem::Hiware)) = a.home_items.get(i) {
                        hiware::menu();
                    }
                }
                _ => {}
            }
            return 0;
        }
        WM_MBUTTONUP => {
            let (x, y) = mouse_xy(lp);
            if let Hit::Tab(i) | Hit::Close(i) = hit(x, y) {
                quick_close(i);
            }
            return 0;
        }
        WM_COMMAND if find_view::command(lp as HWND, (wp >> 16) as u32 & 0xffff) => return 0,
        WM_CTLCOLOREDIT => return find_view::color(wp as HDC),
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
        audio_view::WM_AUDIO => {
            audio_view::news();
            return 0;
        }
        repos_view::WM_REPOS_DONE => {
            repos_view::scan_done();
            return 0;
        }
        github_view::WM_GITHUB_DONE => {
            github_view::done();
            return 0;
        }
        diff_view::WM_DIFF_DONE => {
            diff_view::done();
            return 0;
        }
        update::WM_UPDATE_DONE => {
            update::done();
            return 0;
        }
        momentum::WM_MOMENTUM_DONE => {
            momentum::done();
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
        // sideways on a touchpad or a tilting wheel, over the tabs
        WM_MOUSEHWHEEL => {
            let (x, y) = mouse_xy(lp);
            let mut pt = POINT { x, y };
            ScreenToClient(hwnd, &mut pt);
            if pt.y < bar_h() && on_wheel(-((wp >> 16) as i16 as i32), pt.x, pt.y) {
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
        // First close: ask once if anything runs, then have each mintty close so
        // it hangs up bash (killing mintty would orphan bash); the window goes
        // away once the poll timer sees every tab gone. Closing again while that
        // is pending forces it.
        WM_CLOSE => {
            if a.closing {
                for t in a.tabs.iter_mut() {
                    t.kill_tree();
                }
                DestroyWindow(hwnd);
                return 0;
            }
            let pids: Vec<u32> = a.tabs.iter().flat_map(|t| &t.panes).map(|p| p.child.id()).collect();
            if !closing::confirm(&pids) {
                update::stay();
                focus_active();
                return 0;
            }
            session::finish();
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
        // the shells may be gone before we are, and take their tabs along
        WM_QUERYENDSESSION => {
            session::ending(true);
            return 1;
        }
        WM_ENDSESSION => {
            session::ending(wp != 0);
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
        let ssh_script = data_dir.join("ssh-tab.sh");
        let _ = std::fs::write(&ssh_script, SSH_TAB.replace("\r\n", "\n"));
        let github_script = data_dir.join("github-tab.sh");
        let _ = std::fs::write(&github_script, GITHUB_TAB.replace("\r\n", "\n"));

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
            branches: Default::default(),
            repos: Default::default(),
            github: Default::default(),
            hosts: Vec::new(),
            desktops: Vec::new(),
            cmds: Vec::new(),
            cmds_mtime: None,
            cmds_open: true,
            cmds_toggled: Vec::new(),
            cmds_scroll: 0,
            cmds_height: 0,
            cmds_rows: Vec::new(),
            find: Default::default(),
            wheel_rest: 0,
            utf8_console: false,
            tabs_multi: false,
            tabs_scroll: 0,
            tabs_seen: (0, 0, 0),
            update_check: true,
            update: Default::default(),
            momentum: Default::default(),
            hiware_pick: String::new(),
            hiware: None,
            restore_tabs: true,
            session: Default::default(),
            status_bar: true,
            stats: Stats::default(),
            term_font: String::new(),
            term_size: DEFAULT_FONT_SIZE,
            rc: rc.to_string_lossy().replace('\\', "/"),
            ssh_script: ssh_script.to_string_lossy().replace('\\', "/"),
            github_script: github_script.to_string_lossy().replace('\\', "/"),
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
                body: null_mut(),
                strong: null_mut(),
                tile: null_mut(),
                code: null_mut(),
                icons_mid: null_mut(),
                icons_big: null_mut(),
            },
            icon_face: icon_face(),
            hover: Hit::None,
            pressed: Hit::None,
            tracking: false,
            tracking_nc: false,
            closing: false,
            focused: true,
            hotkeys_missing: Vec::new(),
            misfits: 0,
            home_items: Vec::new(),
            drag: None,
            resize: None,
            converting: None,
            audio: Default::default(),
        }));
        app().favorites = load_favorites();
        app().recent = load_recent();
        repos_view::load();
        app().hosts = ssh::load(&ssh_view::ssh_dir());
        app().desktops = rdp::load(&rdp_view::list_file());
        load_settings();
        hiware::look();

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

        update::clean_up();
        momentum::load();
        update_fonts();
        find_view::create();
        session::restore();
        SetTimer(hwnd, TIMER_POLL, 100, None);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if server_form::handles(&msg) || find_view::handles(&msg) {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        update::finish();
    }
}
