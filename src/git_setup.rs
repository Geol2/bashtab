//! Finds Git for Windows, or offers to install it.

use std::mem::{size_of, zeroed};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::win::*;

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
pub(crate) fn find_winget() -> Option<PathBuf> {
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
pub(crate) fn run_winget(exe: &Path, args: &[&str]) -> Option<u32> {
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
