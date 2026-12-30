//! settings.ini, the terminal font and the options window.

use std::mem::{size_of, zeroed};
use std::path::PathBuf;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::layout::*;
use crate::menu::*;
use crate::mouse_xy;
use crate::paint::*;
use crate::tabs::*;
use crate::win::*;
use crate::win::WM_MOUSELEAVE;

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
            "command_groups" => a.cmds_toggled = v.trim().split('\t').filter(|k| !k.is_empty()).map(str::to_string).collect(),
            "utf8_console" => a.utf8_console = v.trim() == "1",
            "tab_rows" => a.tabs_multi = v.trim() == "1",
            "status_bar" => a.status_bar = v.trim() != "0",
            "hiware" => a.hiware_pick = v.trim().to_string(),
            "restore_tabs" => a.restore_tabs = v.trim() != "0",
            "update_check" => a.update_check = v.trim() != "0",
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
        "font={}\nfont_size={}\ncommands_panel={}\nutf8_console={}\nstatus_bar={}\ntab_rows={}\nupdate_check={}\nrestore_tabs={}\nhiware={}\ncommand_groups={}\n",
        a.term_font, a.term_size, a.cmds_open as i32, a.utf8_console as i32, a.status_bar as i32, a.tabs_multi as i32,
        a.update_check as i32, a.restore_tabs as i32, a.hiware_pick, a.cmds_toggled.join("\t")
    );
    let _ = std::fs::write(settings_file(), text);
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

#[derive(Clone, Copy, PartialEq)]
enum Opt {
    None,
    CpUtf8,
    CpSystem,
    TabsScroll,
    TabsRows,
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

const OPT_W: i32 = 780;
const OPT_LEFT: i32 = 480; // the options themselves; the shortcuts are beside them
const OPT_H: i32 = 640;

const SHORTCUTS: [(&str, &str); 11] = [
    ("Ctrl+Shift+T", "새 Git Bash 탭"),
    ("Ctrl+Shift+L", "새 WSL 탭"),
    ("Ctrl+Shift+D", "창 하나 추가"),
    ("Ctrl+Shift+W", "탭 닫기"),
    ("Ctrl+Tab", "다음 탭"),
    ("Ctrl+Shift+Tab", "이전 탭"),
    ("Alt+1~9", "N번째 탭"),
    ("Ctrl+Shift+C", "복사"),
    ("Ctrl+Shift+V", "붙여넣기"),
    ("+", "새 탭"),
    ("▾", "셸 고르기"),
];

/// Clickable parts of the options window, in client coordinates.
fn option_rects(full_w: i32, h: i32) -> Vec<(RECT, Opt)> {
    let pad = scale(24);
    let w = scale(OPT_LEFT);
    let row = |top: i32| RECT { left: pad, top, right: w - pad, bottom: top + scale(52) };
    let close = RECT { left: full_w - pad - scale(88), top: h - pad - scale(34), right: full_w - pad, bottom: h - pad };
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
        (RECT { right: (w - scale(8)) / 2, ..row(scale(408)) }, Opt::TabsScroll),
        (RECT { left: (w + scale(8)) / 2, ..row(scale(408)) }, Opt::TabsRows),
        (row(scale(508)), Opt::StatusBar),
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
        // all of it on the screen, whatever the size of the main window
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        let (x, y) = if GetMonitorInfoW(MonitorFromWindow(a.main, MONITOR_DEFAULTTONEAREST), &mut mi) != 0 {
            let s = mi.rcWork;
            (x.min(s.right - w).max(s.left), y.min(s.bottom - h).max(s.top))
        } else {
            (x, y)
        };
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
    let left_w = scale(OPT_LEFT);
    let line = |top: i32, h: i32| RECT { left: pad, top, right: left_w - pad, bottom: top + h };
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
    let card = font_card(left_w);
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

    text(mem, a.fonts.bold, "탭이 많을 때", &line(scale(372), scale(24)), C_TEXT, ONE_LINE);
    text(mem, a.fonts.bold, "상태 바", &line(scale(472), scale(24)), C_TEXT, ONE_LINE);

    let x = left_w + scale(8);
    let keys = |top: i32, h: i32| RECT { left: x, top, right: rc.right - pad, bottom: top + h };
    text(mem, a.fonts.bold, "단축키", &keys(pad, scale(24)), C_TEXT, ONE_LINE);
    for (k, (key, what)) in SHORTCUTS.iter().enumerate() {
        let r = keys(pad + scale(34 + 28 * k as i32), scale(24));
        text(mem, a.fonts.mono, key, &r, C_TEXT, ONE_LINE);
        text(mem, a.fonts.ui, what, &RECT { left: r.left + scale(136), ..r }, C_DIM, ONE_LINE | DT_END_ELLIPSIS);
    }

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
        let on = match opt {
            Opt::StatusBar => a.status_bar,
            Opt::TabsScroll | Opt::TabsRows => a.tabs_multi == (opt == Opt::TabsRows),
            _ => a.utf8_console == (opt == Opt::CpUtf8),
        };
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
            Opt::TabsScroll => ("한 줄로 두고 스크롤", "탭 위에서 휠, 양쪽 화살표"),
            Opt::TabsRows => ("여러 줄로 보기", "탭 줄이 아래로 늘어남"),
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
                o @ (Opt::TabsScroll | Opt::TabsRows) => {
                    app().tabs_multi = o == Opt::TabsRows;
                    save_settings();
                    layout();
                    refresh();
                }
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
