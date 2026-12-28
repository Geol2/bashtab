//! The "원격 데스크톱" page: PCs opened with Windows' Remote Desktop client,
//! each in a window of its own.

use std::path::PathBuf;
use std::process::Command;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;

use crate::app::*;
use crate::list_page::*;
use crate::paint::*;
use crate::rdp;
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

/// Second line of the card on the home page.
pub(crate) fn card_text() -> String {
    match app().desktops.len() {
        0 => "다른 PC를 등록해 두고 바로 접속".into(),
        n => format!("등록한 PC {n}대에 바로 접속"),
    }
}

pub(crate) fn connect(i: usize) {
    let Some(d) = app().desktops.get(i) else { return };
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let client = format!(r"{root}\System32\mstsc.exe");
    if let Err(e) = Command::new(client).arg(format!("/v:{}", d.address)).spawn() {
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
    let hint = "클릭하면 새 창으로 접속해요 · 상대 PC는 Windows Pro 이상에서 원격 데스크톱을 켜 두어야 해요 · 비밀번호는 Windows가 관리해요";
    let f = paint_frame(dc, body, &title, hint, &buttons);
    if n == 0 {
        f.paint_empty(dc, "등록한 PC가 없어요. '+ PC 추가'를 눌러 주세요");
        return;
    }
    f.paint_list(dc, rows_h(n) + scale(14), |y| {
        for (i, d) in a.desktops.iter().enumerate() {
            f.paint_card(dc, y, i, &d.name, "", &d.address, HomeItem::Rdp(i));
        }
    });
}
