//! Opens HIWARE, the access-control client some companies reach their servers
//! through. Signing in and choosing a server happen there; bashtab only finds
//! its shortcut and starts it, as a double click would.

use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::null;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::convert_ui::file_dialog;
use crate::menu::*;
use crate::paint::*;
use crate::settings::*;
use crate::win::*;

/// Where installers put shortcuts: Start menus and desktops, of this user
/// first.
fn places() -> Vec<PathBuf> {
    let dir = |var: &str, rest: &str| std::env::var_os(var).filter(|v| !v.is_empty()).map(|v| Path::new(&v).join(rest));
    [
        dir("APPDATA", r"Microsoft\Windows\Start Menu"),
        dir("USERPROFILE", "Desktop"),
        dir("OneDrive", "Desktop"),
        dir("OneDrive", "바탕 화면"),
        dir("ProgramData", r"Microsoft\Windows\Start Menu"),
        dir("PUBLIC", "Desktop"),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Is this file name a shortcut to HIWARE, and not to its uninstaller or
/// manual?
fn is_shortcut(name: &str) -> bool {
    let name = name.to_lowercase();
    let other = ["uninstall", "remove", "manual", "help", "제거", "삭제", "설명서", "도움말", "매뉴얼"];
    let opens = [".lnk", ".url", ".appref-ms"].iter().any(|e| name.ends_with(e));
    opens && (name.contains("hiware") || name.contains("하이웨어")) && !other.iter().any(|o| name.contains(o))
}

/// Shortcuts in `dir` and the folders in it.
fn shortcuts(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() && depth > 0 {
            shortcuts(&e.path(), depth - 1, out);
        } else if kind.is_file() && is_shortcut(&e.file_name().to_string_lossy()) {
            out.push(e.path());
        }
    }
}

/// The shortcut with the shortest name: "HIWARE" rather than "HIWARE Agent".
fn find_in(places: &[PathBuf]) -> Option<PathBuf> {
    let mut found = Vec::new();
    for (i, p) in places.iter().enumerate() {
        // a desktop can hold whole projects; look only at what is on it
        let depth = if p.ends_with("Start Menu") { 4 } else { 0 };
        let mut here = Vec::new();
        shortcuts(p, depth, &mut here);
        found.extend(here.into_iter().map(|f| (f.file_name().map_or(0, |n| n.len()), i, f)));
    }
    found.into_iter().min().map(|(_, _, f)| f)
}

/// Look for HIWARE; what the user chose comes first while it is there.
pub(crate) fn look() {
    let a = app();
    let picked = PathBuf::from(&a.hiware_pick);
    a.hiware = if picked.is_file() { Some(picked) } else { find_in(&places()) };
}

pub(crate) fn open() {
    look(); // it may have been installed, moved or removed since the start
    refresh();
    match app().hiware.clone() {
        Some(file) => start(&file),
        None => {
            let ask = "이 PC에서 HIWARE를 찾지 못했어요.\nHIWARE 바로 가기나 실행 파일을 직접 고를까요?";
            if unsafe { MessageBoxW(app().main, wide(ask).as_ptr(), wide("bashtab").as_ptr(), MB_OKCANCEL | MB_ICONINFORMATION) } == IDOK {
                pick();
            }
        }
    }
}

fn start(file: &Path) {
    let dir = file.parent().map(|d| wide(&d.to_string_lossy()));
    let (code, error) = unsafe {
        let dir = dir.as_ref().map_or(null(), |d| d.as_ptr());
        let code = ShellExecuteW(app().main, wide("open").as_ptr(), wide(&file.to_string_lossy()).as_ptr(), null(), dir, SW_SHOWNORMAL);
        (code as isize, GetLastError())
    };
    // cancelled: the user said no to the administrator prompt
    if code <= 32 && error != ERROR_CANCELLED {
        message_box(&format!("HIWARE를 열지 못했어요 (코드 {code}).\n{}\n\n버튼을 우클릭하면 다른 파일을 고를 수 있어요.", file.display()));
    }
}

/// Choose the shortcut or program by hand, remember it and open it.
fn pick() {
    let a = app();
    let mut buf = [0u16; 1024];
    let filter = wide("바로 가기, 프로그램\0*.lnk;*.exe;*.url;*.appref-ms\0");
    let title = wide("HIWARE 바로 가기나 실행 파일을 고르세요");
    let mut ofn: OPENFILENAMEW = unsafe { zeroed() };
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = a.main;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    // the shortcut itself, as it may carry arguments
    ofn.Flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_HIDEREADONLY | OFN_NODEREFERENCELINKS;
    if !file_dialog(&mut ofn, false) {
        return;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    a.hiware_pick = String::from_utf16_lossy(&buf[..end]);
    save_settings();
    look();
    refresh();
    start(Path::new(&a.hiware_pick));
}

/// Right-click menu on the button.
pub(crate) fn menu() {
    let items = [(MENU_HIWARE, "HIWARE 열기".to_string()), (MENU_HIWARE_PICK, "다른 파일로 바꾸기…".to_string())];
    let cmd = unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        popup(&items, pt)
    };
    match cmd {
        MENU_HIWARE => open(),
        MENU_HIWARE_PICK => pick(),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_shortcut_by_its_name() {
        for name in ["HIWARE.lnk", "HIWARE Client.LNK", "hiware.url", "하이웨어.lnk", "NetAnd HIWARE.appref-ms"] {
            assert!(is_shortcut(name), "{name}");
        }
        for name in ["HIWARE.txt", "HIWARE", "Uninstall HIWARE.lnk", "HIWARE 제거.lnk", "HIWARE Manual.lnk", "Hardware.lnk"] {
            assert!(!is_shortcut(name), "{name}");
        }
    }

    #[test]
    fn finds_the_plainest_shortcut() {
        let root = std::env::temp_dir().join(format!("bashtab-hiware-{}", std::process::id()));
        let (menu, desktop) = (root.join("Start Menu"), root.join("Desktop"));
        let places = [menu.clone(), desktop.clone(), root.join("missing")];
        std::fs::create_dir_all(menu.join(r"Programs\NetAnd")).unwrap();
        std::fs::create_dir_all(desktop.join("work")).unwrap();
        std::fs::write(desktop.join("work").join("HIWARE.lnk"), "").unwrap();
        std::fs::write(menu.join("Uninstall HIWARE.lnk"), "").unwrap();
        assert_eq!(find_in(&places), None);
        std::fs::write(menu.join(r"Programs\NetAnd\HIWARE Agent.lnk"), "").unwrap();
        std::fs::write(desktop.join("HIWARE.lnk"), "").unwrap();
        assert_eq!(find_in(&places), Some(desktop.join("HIWARE.lnk")));
        let same = menu.join(r"Programs\NetAnd\HIWARE.lnk");
        std::fs::write(&same, "").unwrap();
        assert_eq!(find_in(&places), Some(same), "the Start menu goes first");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
