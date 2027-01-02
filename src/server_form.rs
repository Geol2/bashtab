//! The window that adds a server to ~/.ssh/config, or a PC to the Remote
//! Desktop list. It also asks for the link on the YouTube page.

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Controls::{SetWindowTheme, EM_SETCUEBANNER, EM_SETLIMITTEXT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::audio::{self, Format};
use crate::audio_view;
use crate::convert_ui::file_dialog;
use crate::paint::*;
use crate::rdp;
use crate::rdp_view;
use crate::ssh::{self, NewHost};
use crate::ssh_view;
use crate::tabs::*;
use crate::win::*;

const W: i32 = 440;
const ID_BROWSE: i32 = 10;
const KEY_FILE: usize = 4;
const FOLDER: (&str, &str) = ("폴더 (목록에서 묶을 이름)", "예: 회사/ERP (비워도 돼요)");

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Ssh,
    Rdp,
    Audio(Format),
}

/// Label and example of each field.
const SSH_FIELDS: [(&str, &str); 6] = [
    ("이름 (목록에 보일 이름)", "예: 개발서버"),
    ("주소", "예: 192.168.0.10"),
    ("사용자", "예: ubuntu (비우면 Windows 사용자 이름)"),
    ("포트", "22"),
    ("키 파일", "비우면 기본 키나 비밀번호로 접속"),
    FOLDER,
];
const RDP_FIELDS: [(&str, &str); 4] = [
    ("이름 (목록에 보일 이름)", "예: 사무실 PC"),
    ("주소", "예: 192.168.0.10 또는 PC 이름"),
    ("포트", "3389"),
    FOLDER,
];
const AUDIO_FIELDS: [(&str, &str); 1] = [("유튜브 링크 (내 영상이나 허용된 영상만)", "예: https://youtu.be/…")];

impl Kind {
    fn fields(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Kind::Ssh => &SSH_FIELDS,
            Kind::Rdp => &RDP_FIELDS,
            Kind::Audio(_) => &AUDIO_FIELDS,
        }
    }
    fn title(self) -> &'static str {
        match self {
            Kind::Ssh => "서버 추가",
            Kind::Rdp => "원격 데스크톱 PC 추가",
            Kind::Audio(Format::Mp3) => "MP3로 뽑기",
            Kind::Audio(Format::M4a) => "M4A로 뽑기",
        }
    }
    fn height(self) -> i32 {
        110 + 60 * self.fields().len() as i32
    }
}

struct Form {
    hwnd: HWND,
    kind: Kind,
    edits: [HWND; 6], // null past the last field
    brush: HBRUSH, // background of the edits
    error: String,
}

// Like OPTIONS: one window at most, used from the UI thread only.
const CLOSED: Form = Form { hwnd: null_mut(), kind: Kind::Ssh, edits: [null_mut(); 6], brush: null_mut(), error: String::new() };
static mut FORM: Form = CLOSED;

#[allow(static_mut_refs)]
fn form() -> &'static mut Form {
    unsafe { &mut FORM }
}

/// Tab, Enter and Esc in the window; true if `msg` was one of those.
pub(crate) fn handles(msg: &MSG) -> bool {
    let f = form();
    !f.hwnd.is_null() && unsafe { IsDialogMessageW(f.hwnd, msg) } != 0
}

fn label_top(i: usize) -> i32 {
    scale(18 + 60 * i as i32)
}

/// Open the window with `values` already in the first fields.
pub(crate) fn show(kind: Kind, values: &[&str]) {
    let f = form();
    unsafe {
        if !f.hwnd.is_null() {
            if f.kind == kind && values.is_empty() {
                SetForegroundWindow(f.hwnd);
                return;
            }
            DestroyWindow(f.hwnd);
        }
        f.kind = kind;
        let a = app();
        let hinst = GetModuleHandleW(null());
        let class = wide("BashtabServerForm");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(form_proc),
            hInstance: hinst,
            hIcon: LoadImageW(hinst, 1 as _, IMAGE_ICON, 0, 0, LR_DEFAULTSIZE | LR_SHARED) as _,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..zeroed()
        };
        RegisterClassExW(&wc); // fails harmlessly when already registered
        let style = WS_CAPTION | WS_SYSMENU | WS_POPUP | WS_CLIPCHILDREN;
        let mut r = RECT { left: 0, top: 0, right: scale(W), bottom: scale(kind.height()) };
        AdjustWindowRectEx(&mut r, style, 0, 0);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let mut m: RECT = zeroed();
        GetWindowRect(a.main, &mut m);
        let x = m.left + (m.right - m.left - w) / 2;
        let y = m.top + (m.bottom - m.top - h) / 3;
        f.hwnd = CreateWindowExW(0, class.as_ptr(), wide(kind.title()).as_ptr(), style, x, y, w, h, a.main, null_mut(), hinst, null());
        if f.hwnd.is_null() {
            return;
        }
        f.brush = CreateSolidBrush(C_CARD);
        f.error.clear();
        let dark: i32 = 1;
        DwmSetWindowAttribute(f.hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as _, &dark as *const i32 as _, 4);

        let (left, right) = (scale(24), scale(W - 24));
        let child = |class: &str, label: &str, style: u32, id: i32, r: RECT| {
            let h = CreateWindowExW(
                0, wide(class).as_ptr(), wide(label).as_ptr(), WS_CHILD | WS_VISIBLE | WS_TABSTOP | style,
                r.left, r.top, r.right - r.left, r.bottom - r.top, f.hwnd, id as isize as HMENU, hinst, null(),
            );
            SendMessageW(h, WM_SETFONT, a.fonts.ui as WPARAM, 1);
            SetWindowTheme(h, wide("DarkMode_Explorer").as_ptr(), null());
            h
        };
        for (i, (_, cue)) in kind.fields().iter().enumerate() {
            let top = label_top(i) + scale(22);
            let r = RECT { left, top, right: if kind == Kind::Ssh && i == KEY_FILE { right - scale(92) } else { right }, bottom: top + scale(25) };
            f.edits[i] = child("EDIT", "", WS_BORDER | ES_AUTOHSCROLL as u32, 100 + i as i32, r);
            SendMessageW(f.edits[i], EM_SETCUEBANNER, 1, wide(cue).as_ptr() as LPARAM);
            SendMessageW(f.edits[i], EM_SETLIMITTEXT, 500, 0);
            if let Some(v) = values.get(i) {
                SetWindowTextW(f.edits[i], wide(v).as_ptr());
            }
        }
        if kind == Kind::Ssh {
            let top = label_top(KEY_FILE) + scale(22);
            child("BUTTON", "찾아보기", 0, ID_BROWSE, RECT { left: right - scale(84), top, right, bottom: top + scale(25) });
        }
        let top = scale(kind.height() - 24 - 30);
        let ok = if let Kind::Audio(_) = kind { "뽑기" } else { "저장" };
        child("BUTTON", ok, BS_DEFPUSHBUTTON as u32, IDOK, RECT { left: right - scale(184), top, right: right - scale(96), bottom: top + scale(30) });
        child("BUTTON", "취소", 0, IDCANCEL, RECT { left: right - scale(88), top, right, bottom: top + scale(30) });
        ShowWindow(f.hwnd, SW_SHOW);
        SetFocus(f.edits[0]);
    }
}

fn field(i: usize) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(form().edits[i], buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize]).trim().to_string()
}

fn save() {
    let f = form();
    let kind = f.kind; // closing the window forgets it
    let added = match kind {
        Kind::Audio(format) => audio::video_id(&field(0)).map(|id| {
            unsafe { DestroyWindow(f.hwnd) };
            audio_view::start(format, id);
        }),
        Kind::Ssh => {
            let new = NewHost { alias: field(0), host: field(1), user: field(2), port: field(3), key: field(KEY_FILE), folder: field(5) };
            ssh::add(&ssh_view::ssh_dir(), &new)
        }
        Kind::Rdp => rdp::add(&rdp_view::list_file(), &field(0), &field(1), &field(2), &field(3)),
    };
    match added {
        Ok(()) => {
            match kind {
                Kind::Ssh => ssh_view::reload(),
                Kind::Rdp => rdp_view::reload(),
                Kind::Audio(_) => return, // closed already
            }
            unsafe { DestroyWindow(f.hwnd) };
        }
        Err(e) => {
            f.error = e;
            unsafe { InvalidateRect(f.hwnd, null(), 1) };
        }
    }
}

/// Pick a key file, starting in ~/.ssh.
fn browse() {
    let f = form();
    let mut buf = [0u16; 512];
    let filter = wide("모든 파일\0*.*\0");
    let title = wide("개인 키 파일을 고르세요");
    let dir = wide(&ssh_view::ssh_dir().to_string_lossy());
    let mut ofn: OPENFILENAMEW = unsafe { zeroed() };
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = f.hwnd;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrInitialDir = dir.as_ptr();
    ofn.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_HIDEREADONLY;
    if file_dialog(&mut ofn, false) {
        unsafe { SetWindowTextW(f.edits[KEY_FILE], buf.as_ptr()) };
    }
}

unsafe extern "system" fn form_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let f = form();
    match msg {
        WM_PAINT => {
            let a = app();
            let mut ps: PAINTSTRUCT = zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = zeroed();
            GetClientRect(hwnd, &mut rc);
            fill(dc, &rc, C_ACTIVE);
            SetBkMode(dc, TRANSPARENT as _);
            let line = |top: i32| RECT { left: scale(24), top, right: rc.right - scale(24), bottom: top + scale(20) };
            for (i, (label, _)) in f.kind.fields().iter().enumerate() {
                text(dc, a.fonts.ui, label, &line(label_top(i)), C_DIM, DT_LEFT | ONE_LINE);
            }
            text(dc, a.fonts.ui, &f.error, &line(scale(f.kind.height() - 24 - 30 - 28)), C_ACCENT, DT_LEFT | DT_END_ELLIPSIS | ONE_LINE);
            EndPaint(hwnd, &ps);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_CTLCOLOREDIT => {
            SetTextColor(wp as HDC, C_TEXT);
            SetBkColor(wp as HDC, C_CARD);
            return f.brush as LRESULT;
        }
        // behind the buttons' round corners
        WM_CTLCOLORBTN => {
            SetDCBrushColor(wp as HDC, C_ACTIVE);
            return GetStockObject(DC_BRUSH) as LRESULT;
        }
        WM_COMMAND => {
            match (wp & 0xffff) as i32 {
                IDOK => save(),
                IDCANCEL => {
                    DestroyWindow(hwnd);
                }
                ID_BROWSE => browse(),
                _ => {}
            }
            return 0;
        }
        WM_DESTROY => {
            DeleteObject(f.brush as _);
            *f = CLOSED;
            focus_active();
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}
