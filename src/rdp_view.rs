//! The "원격 데스크톱" page: PCs opened with Windows' Remote Desktop client,
//! each in a window of its own.

use std::mem::{size_of, zeroed};
use std::path::PathBuf;
use std::process::Command;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;

use crate::app::*;
use crate::list_page::*;
use crate::paint::*;
use crate::rdp::{self, Mode};
use crate::win::*;

pub(crate) fn list_file() -> PathBuf {
    app().data_dir.join("desktops.txt")
}

/// Read the list again; it may have been edited in Notepad.
pub(crate) fn reload() {
    let a = app();
    let desktops = rdp::load(&list_file());
    if desktops != a.desktops {
        a.desktops = desktops;
        // the cards moved: a click that began on the old list must not land
        a.hover = Hit::None;
        a.pressed = Hit::None;
        refresh();
    }
}

pub(crate) fn open() {
    reload();
    show(Some(Page::Rdp));
}

pub(crate) fn connect(i: usize) {
    if let Some(d) = app().desktops.get(i) {
        connect_to(&d.address, Mode::Last);
    }
}

/// A remote screen that fits in a window on the monitor bashtab is on.
pub(crate) fn window_mode() -> Mode {
    unsafe {
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromWindow(app().main, MONITOR_DEFAULTTONEAREST), &mut mi) == 0 {
            return Mode::Window(1280, 800);
        }
        let s = mi.rcWork;
        Mode::Window((s.right - s.left) * 4 / 5, (s.bottom - s.top) * 4 / 5)
    }
}

pub(crate) fn connect_to(address: &str, mode: Mode) {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let client = format!(r"{root}\System32\mstsc.exe");
    if let Err(e) = Command::new(client).args(rdp::client_args(address, mode)).spawn() {
        message_box(&format!("원격 데스크톱을 열지 못했어요.\n{e}"));
    }
}

pub(crate) fn edit_list() {
    let _ = Command::new("notepad.exe").arg(list_file()).spawn();
}

pub(crate) unsafe fn paint(dc: HDC, body: &RECT) {
    let a = app();
    let n = a.desktops.len();
    let title = if n == 0 { "원격 데스크톱".to_string() } else { format!("원격 데스크톱 {n}") };
    let mut buttons = vec![("+ PC 추가", Some(HomeItem::RdpAdd))];
    if n > 0 {
        buttons.insert(0, ("목록 편집", Some(HomeItem::RdpEdit)));
    }
    buttons.insert(0, ("HIWARE 열기", Some(HomeItem::Hiware)));
    let hint = "클릭하면 접속해요 · 우클릭: 전체 화면, 창, 콘솔, SFTP · 상대 PC는 원격 데스크톱을 켜 두어야 해요 · 비밀번호는 Windows가 관리해요";
    let f = paint_frame(dc, body, &title, hint, &buttons);
    if n == 0 {
        f.paint_empty(dc, "등록한 PC가 없어요. '+ PC 추가'를 눌러 주세요");
        return;
    }
    f.paint_folders(dc, &a.desktops, |d| &d.folder, |y, k, i, d| {
        f.paint_card(dc, y, k, &d.name, "", &d.address, HomeItem::Rdp(i));
    });
}
