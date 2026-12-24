//! The "SSH 접속" page: the servers in ~/.ssh/config.

use std::path::PathBuf;
use std::process::Command;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;

use crate::app::*;
use crate::list_page::*;
use crate::paint::*;
use crate::ssh;
use crate::tabs::*;

/// ~/.ssh as the ssh in Git for Windows sees it.
pub(crate) fn ssh_dir() -> PathBuf {
    PathBuf::from(&app().home).join(".ssh")
}

/// Read the config again; it may have been edited elsewhere.
pub(crate) fn reload() {
    let a = app();
    let hosts = ssh::load(&ssh_dir());
    if hosts != a.hosts {
        a.hosts = hosts;
        // the cards moved: a click that began on the old list must not land
        a.hover = Hit::None;
        a.pressed = Hit::None;
        refresh();
    }
}

pub(crate) fn open() {
    reload();
    show(Some(Page::Ssh));
}

/// Second line of the card on the home page.
pub(crate) fn card_text() -> String {
    match app().hosts.len() {
        0 => "서버를 등록해 두고 바로 접속".into(),
        n => format!("등록한 서버 {n}개에 바로 접속"),
    }
}

/// Connect to server `i` in tab `slot` (a home tab) or a new one.
pub(crate) fn connect(slot: Option<usize>, i: usize) {
    if let Some(h) = app().hosts.get(i) {
        start_term(slot, Profile::Ssh(h.alias.clone()), None);
    }
}

pub(crate) fn edit_config() {
    let _ = Command::new("notepad.exe").arg(ssh_dir().join("config")).spawn();
}

pub(crate) unsafe fn paint(dc: HDC, body: &RECT) {
    let a = app();
    let n = a.hosts.len();
    let title = if n == 0 { "SSH 접속".to_string() } else { format!("SSH 접속 {n}") };
    let mut buttons = vec![("+ 서버 추가", Some(HomeItem::SshAdd))];
    if n > 0 {
        buttons.insert(0, ("설정 파일 열기", Some(HomeItem::SshEdit)));
    }
    let hint = "클릭하면 접속해요 · 목록은 ~/.ssh/config에서 읽고, 비밀번호는 저장하지 않아요";
    let f = paint_frame(dc, body, &title, hint, &buttons);
    if n == 0 {
        f.paint_empty(dc, "등록한 서버가 없어요. '+ 서버 추가'를 눌러 주세요");
        return;
    }
    f.paint_list(dc, rows_h(n) + scale(14), |y| {
        for (i, h) in a.hosts.iter().enumerate() {
            f.paint_card(dc, y, i, &h.alias, "", &h.address(), HomeItem::Ssh(i));
        }
    });
}
