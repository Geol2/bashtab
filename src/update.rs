//! Finds a newer bashtab and installs it when the user clicks the button on
//! the home page.
//!
//! The release workflow writes the version and the exe's SHA-256 to the Scoop
//! manifest on main, so that small file says what is newest. A plain exe is
//! replaced in place; one installed by Scoop is updated by Scoop, which would
//! otherwise lose track of its version.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::Security::Cryptography::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::paint::refresh;
use crate::win::*;

const REPO: &str = "https://github.com/Geol2/bashtab";
const MANIFEST_HOST: &str = "raw.githubusercontent.com";
const MANIFEST_PATH: &str = "/Geol2/bashtab/main/bucket/bashtab.json";
/// Look again this often, and when the user comes back to the window unless
/// that was just done. GitHub serves the file from a cache for 5 minutes.
const EVERY: Duration = Duration::from_secs(600);
const ON_RETURN: Duration = Duration::from_secs(60);
/// The exe is about 1 MB; anything near this is not it.
const MAX_BYTES: usize = 50 << 20;

/// Posted by a worker thread that put something in MAIL.
pub(crate) const WM_UPDATE_DONE: u32 = WM_APP + 4;
enum Mail {
    Checked(Result<Release, String>),
    Installed(Result<(), String>),
}
static MAIL: Mutex<Vec<Mail>> = Mutex::new(Vec::new());

#[derive(Clone, Debug, PartialEq)]
struct Release {
    version: String, // "0.9.1"
    hash: String,    // SHA-256 of the exe, lower case
}

#[derive(Default)]
enum State {
    #[default]
    UpToDate,
    Available(Release),
    Installing(Release),
    Installed(Release), // on the disk; this process is still the old one
}

/// What to do once every tab is closed.
enum After {
    Restart,
    Scoop(Scoop, Release),
}

#[derive(Default)]
pub(crate) struct Update {
    state: State,
    checking: bool,
    checked: Option<Instant>, // when the last check began
    after: Option<After>,
}

fn post(main: usize, mail: Mail) {
    MAIL.lock().unwrap().push(mail);
    unsafe { PostMessageW(main as HWND, WM_UPDATE_DONE, 0, 0) };
}

/// Called by the poll timer: look for a new version when it is time.
pub(crate) fn tick() {
    let a = app();
    let u = &mut a.update;
    let busy = u.checking || matches!(u.state, State::Installing(_) | State::Installed(_));
    if !a.update_check || busy || u.checked.is_some_and(|t| t.elapsed() < EVERY) {
        return;
    }
    u.checking = true;
    u.checked = Some(Instant::now());
    let main = a.main as usize;
    std::thread::spawn(move || {
        let found = download(MANIFEST_HOST, MANIFEST_PATH)
            .and_then(|b| parse(&String::from_utf8_lossy(&b)).ok_or_else(|| "unexpected manifest".into()));
        post(main, Mail::Checked(found));
    });
}

/// The window became active: tick() looks again if the last time is a while ago.
pub(crate) fn returned() {
    let u = &mut app().update;
    if u.checked.is_some_and(|t| t.elapsed() >= ON_RETURN) {
        u.checked = None;
    }
}

pub(crate) fn done() {
    let mail = std::mem::take(&mut *MAIL.lock().unwrap());
    let u = &mut app().update;
    let mut failed = None;
    for m in mail {
        match m {
            Mail::Checked(found) => {
                u.checking = false;
                dlog(&format!("update check: {found:?}"));
                match found {
                    // the button may have been clicked during the check
                    Ok(r) if matches!(u.state, State::UpToDate | State::Available(_)) => {
                        let newer = is_newer(&r.version, env!("CARGO_PKG_VERSION"));
                        u.state = if newer { State::Available(r) } else { State::UpToDate };
                    }
                    _ => {}
                }
            }
            Mail::Installed(result) => {
                if let State::Installing(r) = std::mem::take(&mut u.state) {
                    u.state = match result {
                        Ok(()) => State::Installed(r),
                        Err(e) => {
                            failed = Some((e, r.version.clone()));
                            State::Available(r)
                        }
                    };
                }
            }
        }
    }
    refresh();
    if let Some((why, version)) = failed {
        offer_page(&why, &version);
    }
}

/// Say why it didn't work and offer to open the download page.
fn offer_page(why: &str, version: &str) {
    if ask(&format!("업데이트하지 못했어요.\n{why}\n\n다운로드 페이지를 열까요?"), MB_ICONWARNING) {
        open_url(&format!("{REPO}/releases/tag/v{version}"));
    }
}

fn ask(text: &str, icon: u32) -> bool {
    unsafe { MessageBoxW(app().main, wide(text).as_ptr(), wide("bashtab").as_ptr(), MB_YESNO | icon) == IDYES }
}

/// The button on the home page: its text, and whether it can be clicked.
pub(crate) fn button() -> Option<(String, bool)> {
    match &app().update.state {
        State::UpToDate => None,
        State::Available(r) => Some((format!("v{}로 업데이트", r.version), true)),
        State::Installing(_) => Some(("업데이트 받는 중…".into(), false)),
        State::Installed(r) => Some((format!("다시 시작해서 v{} 적용", r.version), true)),
    }
}

pub(crate) fn click() {
    let a = app();
    match std::mem::take(&mut a.update.state) {
        State::Available(r) => {
            let exe = std::env::current_exe().unwrap_or_default();
            if made_by_scoop(&exe) {
                a.update.state = State::Available(r.clone());
                update_with_scoop(&exe, r);
                return;
            }
            a.update.state = State::Installing(r.clone());
            let main = a.main as usize;
            std::thread::spawn(move || {
                let path = format!("/Geol2/bashtab/releases/download/v{}/bashtab.exe", r.version);
                post(main, Mail::Installed(install(&exe, &r.hash, || download("github.com", &path))));
            });
            refresh();
        }
        State::Installed(r) => {
            a.update.state = State::Installed(r);
            if confirm_close("bashtab을 다시 시작할까요?") {
                close_then(After::Restart);
            }
        }
        other => a.update.state = other,
    }
}

fn confirm_close(what: &str) -> bool {
    let n: usize = app().tabs.iter().map(|t| t.panes.len()).sum();
    n == 0 || ask(&format!("{what}\n열려 있는 터미널 {n}개가 닫혀요."), MB_ICONQUESTION)
}

fn close_then(after: After) {
    let a = app();
    a.update.after = Some(after);
    unsafe { PostMessageW(a.main, WM_CLOSE, 0, 0) };
}

/// The user chose not to close after all.
pub(crate) fn stay() {
    app().update.after = None;
}

/// After the window is gone: start the new version, or let Scoop fetch it.
pub(crate) fn finish() {
    let Ok(exe) = std::env::current_exe() else { return };
    match app().update.after.take() {
        None => {}
        Some(After::Restart) => {
            let _ = Command::new(exe).spawn();
        }
        Some(After::Scoop(s, r)) => {
            // Handed over in the environment, so no path needs quoting. The
            // window is opened through the shell: see git_setup::run_winget.
            std::env::set_var("BASHTAB_SCOOP", &s.command);
            std::env::set_var("BASHTAB_EXE", &s.exe);
            std::env::set_var("BASHTAB_HASH", &r.hash);
            let args = format!("-NoProfile -Command {}", scoop_script(std::process::id()));
            unsafe {
                ShellExecuteW(null_mut(), wide("open").as_ptr(), wide("powershell.exe").as_ptr(), wide(&args).as_ptr(), null(), SW_SHOWNORMAL)
            };
        }
    }
}

/// Versions are three numbers; anything else is never newer.
fn is_newer(version: &str, than: &str) -> bool {
    match (numbers(version), numbers(than)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

fn numbers(v: &str) -> Option<[u32; 3]> {
    let part = |p: &str| p.bytes().all(|b| b.is_ascii_digit()).then(|| p.parse().ok())?;
    let all: Vec<u32> = v.split('.').map(part).collect::<Option<_>>()?;
    all.try_into().ok()
}

/// Version and hash from the Scoop manifest. Both are checked strictly: the
/// version becomes part of a URL.
fn parse(json: &str) -> Option<Release> {
    let field = |name: &str| {
        let rest = json.split_once(&format!("\"{name}\""))?.1.trim_start().strip_prefix(':')?;
        Some(rest.trim_start().strip_prefix('"')?.split_once('"')?.0.to_string())
    };
    let version = field("version").filter(|v| numbers(v).is_some())?;
    let hash = field("hash").filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    Some(Release { version, hash: hash.to_lowercase() })
}

/// Put the exe with this hash in the place of `exe`, which may be running:
/// Windows lets a running program be renamed but not overwritten.
fn install(exe: &Path, hash: &str, fetch: impl FnOnce() -> Result<Vec<u8>, String>) -> Result<(), String> {
    if std::fs::read(exe).is_ok_and(|b| sha256(&b) == hash) {
        return Ok(()); // another bashtab window did it already
    }
    let bytes = fetch()?;
    if sha256(&bytes) != hash {
        return Err("받은 파일이 릴리스의 파일과 달라서 설치하지 않았어요. 잠시 뒤에 다시 해 보세요.".into());
    }
    let new = beside(exe, "new");
    let old = beside(exe, "old");
    let failed = |e: std::io::Error| {
        let _ = std::fs::remove_file(&new);
        format!("파일을 바꾸지 못했어요: {e}\n{}", exe.display())
    };
    std::fs::write(&new, &bytes).map_err(failed)?;
    std::fs::rename(exe, &old).map_err(failed)?;
    if let Err(e) = std::fs::rename(&new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(failed(e));
    }
    Ok(())
}

/// "bashtab.exe.old-1234" next to bashtab.exe.
fn beside(exe: &Path, what: &str) -> PathBuf {
    let name = exe.file_name().unwrap_or_default().to_string_lossy();
    exe.with_file_name(format!("{name}.{what}-{}", std::process::id()))
}

/// Delete the versions earlier updates replaced. One that still runs stays
/// until next time.
pub(crate) fn clean_up() {
    if let Ok(exe) = std::env::current_exe() {
        remove_old(&exe);
    }
}

fn remove_old(exe: &Path) {
    let prefix = format!("{}.old-", exe.file_name().unwrap_or_default().to_string_lossy());
    let Some(files) = exe.parent().and_then(|d| std::fs::read_dir(d).ok()) else { return };
    for f in files.flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if name.strip_prefix(&prefix).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

struct Scoop {
    command: PathBuf, // scoop.cmd
    exe: PathBuf,     // through the "current" link, so the new version after the update
}

/// Scoop leaves its notes next to the exe.
fn made_by_scoop(exe: &Path) -> bool {
    exe.with_file_name("install.json").is_file() && exe.with_file_name("manifest.json").is_file()
}

/// `<root>\apps\bashtab\<version or current>\bashtab.exe` leads to
/// `<root>\shims\scoop.cmd`. None for an install for all users: that one
/// needs an administrator.
fn find_scoop(exe: &Path) -> Option<Scoop> {
    let app_dir = exe.parent()?.parent()?;
    let command = app_dir.parent()?.parent()?.join(r"shims\scoop.cmd");
    command.is_file().then(|| Scoop { command, exe: app_dir.join("current").join("bashtab.exe") })
}

/// Scoop refuses to update a running program, so bashtab closes first.
fn update_with_scoop(exe: &Path, r: Release) {
    let Some(s) = find_scoop(exe) else {
        offer_page("Scoop으로 설치한 bashtab인데 scoop 명령을 찾지 못했어요. 터미널에서 scoop update bashtab을 실행해 주세요.", &r.version);
        return;
    };
    if ask("Scoop으로 설치한 bashtab이라, 닫은 뒤에 Scoop이 업데이트하고 다시 열어요.\n열려 있는 터미널은 모두 닫혀요. 업데이트할까요?", MB_ICONQUESTION) {
        close_then(After::Scoop(s, r));
    }
}

/// PowerShell that waits for this process, updates, and starts bashtab again.
/// The window stays open if the exe is not the expected one afterwards.
fn scoop_script(pid: u32) -> String {
    format!(
        "Wait-Process -Id {pid} -ErrorAction SilentlyContinue; \
         & $env:BASHTAB_SCOOP update; & $env:BASHTAB_SCOOP update bashtab; \
         $ok = (Get-FileHash -LiteralPath $env:BASHTAB_EXE).Hash -eq $env:BASHTAB_HASH; \
         Start-Process -FilePath $env:BASHTAB_EXE; \
         if (-not $ok) {{ Read-Host '업데이트하지 못했어요. 위의 메시지를 확인하고 Enter를 누르세요' }}"
    )
}

fn sha256(data: &[u8]) -> String {
    let mut out = [0u8; 32];
    let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, null(), 0, data.as_ptr(), data.len() as u32, out.as_mut_ptr(), 32) };
    if status != 0 {
        return String::new(); // matches no hash
    }
    out.iter().map(|b| format!("{b:02x}")).collect()
}

/// A WinHTTP handle, closed when dropped.
struct Http(*mut c_void);

impl Http {
    fn new(h: *mut c_void) -> Result<Http, String> {
        if h.is_null() { Err(http_error()) } else { Ok(Http(h)) }
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn http_error() -> String {
    format!("인터넷에서 받지 못했어요 (오류 {}).", unsafe { GetLastError() })
}

/// GET https://host/path, following redirects (WinHTTP never leaves https).
fn download(host: &str, path: &str) -> Result<Vec<u8>, String> {
    unsafe {
        let session = Http::new(WinHttpOpen(wide("bashtab").as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 10_000, 30_000);
        let server = Http::new(WinHttpConnect(session.0, wide(host).as_ptr(), 443, 0))?;
        let request = Http::new(WinHttpOpenRequest(
            server.0, wide("GET").as_ptr(), wide(path).as_ptr(), null(), null(), null(), WINHTTP_FLAG_SECURE,
        ))?;
        if WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0 || WinHttpReceiveResponse(request.0, null_mut()) == 0 {
            return Err(http_error());
        }
        let (mut status, mut len) = (0u32, 4u32);
        let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
        if WinHttpQueryHeaders(request.0, what, null(), &mut status as *mut u32 as _, &mut len, null_mut()) == 0 {
            return Err(http_error());
        }
        if status != 200 {
            return Err(format!("GitHub이 파일을 주지 않았어요 (HTTP {status})."));
        }
        let mut out = Vec::new();
        let mut buf = vec![0u8; 64 << 10];
        loop {
            let mut n = 0u32;
            if WinHttpReadData(request.0, buf.as_mut_ptr() as _, buf.len() as u32, &mut n) == 0 {
                return Err(http_error());
            }
            if n == 0 {
                return Ok(out);
            }
            out.extend_from_slice(&buf[..n as usize]);
            if out.len() > MAX_BYTES {
                return Err("받은 파일이 너무 커요.".into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bashtab-update-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(d).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn compares_versions_as_numbers() {
        for (a, b, yes) in [
            ("0.10.0", "0.9.1", true), ("1.0.0", "0.99.99", true), ("0.9.1", "0.9.1", false), ("0.9.0", "0.9.1", false),
            ("0.9", "0.8.0", false), ("9.9.9-beta", "0.1.0", false), ("+9.0.0", "0.1.0", false), ("9..0", "0.1.0", false), ("", "0.1.0", false),
        ] {
            assert_eq!(is_newer(a, b), yes, "{a} > {b}");
        }
    }

    #[test]
    fn reads_the_manifest_in_this_repository() {
        let r = parse(include_str!("../bucket/bashtab.json")).unwrap();
        assert!(numbers(&r.version).is_some() && r.hash.len() == 64);
    }

    #[test]
    fn refuses_a_strange_manifest() {
        let make = |v: &str, h: &str| format!("{{\"version\": \"{v}\", \"hash\" : \"{h}\"}}");
        let hash = "AB".repeat(32);
        assert_eq!(parse(&make("1.2.3", &hash)), Some(Release { version: "1.2.3".into(), hash: hash.to_lowercase() }));
        for bad in [make("1.2.3/../x", &hash), make("1.2.3", "abc"), make("1.2.3", &"zz".repeat(32)), "404: Not Found".into(), String::new(), "{\"version\": 1}".into()] {
            assert_eq!(parse(&bad), None, "{bad}");
        }
    }

    #[test]
    fn hashes_like_sha256sum() {
        assert_eq!(sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn replaces_the_exe_and_clears_the_old_one_later() {
        let d = scratch("replace");
        let exe = d.join("bashtab.exe");
        fs::write(&exe, "old").unwrap();
        fs::write(d.join("bashtab.exe.old-mine"), "the user's").unwrap();
        install(&exe, &sha256(b"new"), || Ok(b"new".to_vec())).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new");
        assert_eq!(names(&d).len(), 3, "the old one is kept while it runs");
        install(&exe, &sha256(b"new"), || panic!("already there")).unwrap();
        remove_old(&exe);
        assert_eq!(names(&d), ["bashtab.exe", "bashtab.exe.old-mine"]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn leaves_everything_alone_when_the_download_is_wrong() {
        let d = scratch("wrong");
        let exe = d.join("bashtab.exe");
        fs::write(&exe, "old").unwrap();
        assert!(install(&exe, &sha256(b"new"), || Ok(b"other".to_vec())).unwrap_err().contains("달라서"));
        assert_eq!(install(&exe, &sha256(b"new"), || Err("offline".into())), Err("offline".into()));
        assert_eq!((names(&d), fs::read(&exe).unwrap()), (vec!["bashtab.exe".to_string()], b"old".to_vec()));
        // nothing to rename: the new file must not stay behind
        fs::remove_file(&exe).unwrap();
        assert!(install(&exe, &sha256(b"new"), || Ok(b"new".to_vec())).is_err());
        assert!(names(&d).is_empty());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn knows_an_install_by_scoop() {
        let d = scratch("scoop");
        let dir = d.join(r"apps\bashtab\0.9.1");
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("bashtab.exe");
        assert!(!made_by_scoop(&exe));
        fs::write(dir.join("install.json"), "").unwrap();
        fs::write(dir.join("manifest.json"), "").unwrap();
        assert!(made_by_scoop(&exe));
        assert!(find_scoop(&exe).is_none(), "no scoop.cmd there");
        fs::create_dir_all(d.join("shims")).unwrap();
        fs::write(d.join(r"shims\scoop.cmd"), "").unwrap();
        let s = find_scoop(&exe).unwrap();
        assert_eq!(s.exe, d.join(r"apps\bashtab\current\bashtab.exe"));
        assert!(!scoop_script(1).contains('"'), "it is passed on a command line");
        fs::remove_dir_all(&d).unwrap();
    }
}
