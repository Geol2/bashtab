//! Small wrappers around Win32 calls that every other module needs.

use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;

// not exported by windows-sys
pub(crate) const WM_MOUSELEAVE: u32 = 0x02A3;

pub(crate) const WM_NCMOUSELEAVE: u32 = 0x02A2;

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub(crate) fn reg_string(key: HKEY, sub: &str, val: &str) -> Option<String> {
    let mut buf = [0u16; 520];
    let mut len = (buf.len() * 2) as u32;
    let sub = wide(sub);
    let val = wide(val);
    let ok = unsafe {
        RegGetValueW(key, sub.as_ptr(), val.as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr() as _, &mut len)
    } == ERROR_SUCCESS;
    ok.then(|| {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    })
}

pub(crate) fn dlog(s: &str) {
    use std::io::Write;
    if std::env::var_os("BASHTAB_LOG").is_some() {
        let p = Path::new(&std::env::var("LOCALAPPDATA").unwrap_or_default()).join("bashtab").join("debug.log");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{s}");
        }
    }
}

/// Open a web page in the default browser.
pub(crate) fn open_url(url: &str) {
    unsafe { ShellExecuteW(app().main, wide("open").as_ptr(), wide(url).as_ptr(), null(), null(), SW_SHOWNORMAL) };
}

pub(crate) fn message_box(text: &str) {
    unsafe {
        MessageBoxW(app().main, wide(text).as_ptr(), wide("bashtab").as_ptr(), MB_ICONERROR);
    }
}
