//! The "유튜브 음원" page: asks for a link and a folder, and lets yt-dlp
//! (audio.rs) work on it.

use std::mem::{size_of, zeroed};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::Mutex;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::audio::{self, Format, Tools};
use crate::diff::{decode, Env};
use crate::folders::*;
use crate::git_setup::*;
use crate::list_page::*;
use crate::paint::*;
use crate::server_form::{self, Kind};
use crate::tabs::*;
use crate::win::*;

pub(crate) const WM_AUDIO: u32 = WM_APP + 7;

const YT_DLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/wiki/Installation";

#[derive(Default)]
pub(crate) struct Audio {
    pub(crate) running: Option<Format>,
    installing: bool,
    percent: Option<u32>,
    folder: Option<PathBuf>, // where the last one went
}

impl Audio {
    pub(crate) fn busy(&self) -> bool {
        self.installing || self.running.is_some()
    }
}

/// What the worker thread reports with WM_AUDIO.
enum Mail {
    Percent(u32),
    Done(Result<Option<PathBuf>, String>),
    Installed(Format, Option<u32>),
}

static MAIL: Mutex<Vec<Mail>> = Mutex::new(Vec::new());

/// yt-dlp and the ffmpeg it starts, to end them together.
struct Running {
    job: isize, // 0 = none
    stopped: bool,
}

static RUNNING: Mutex<Running> = Mutex::new(Running { job: 0, stopped: false });

fn post(main: isize, mail: Mail) {
    MAIL.lock().unwrap().push(mail);
    unsafe { PostMessageW(main as HWND, WM_AUDIO, 0, 0) };
}

fn ask(msg: &str, flags: MESSAGEBOX_STYLE) -> i32 {
    unsafe { MessageBoxW(app().main, wide(msg).as_ptr(), wide("유튜브 음원").as_ptr(), flags) }
}

pub(crate) fn open() {
    show(Some(Page::Audio));
}

/// A card: ask for the link, or first for the programs this needs.
pub(crate) fn pick(format: Format) {
    if app().audio.busy() {
        ask("아직 작업 중이에요. 끝난 다음 다시 해 주세요.", MB_ICONINFORMATION);
        return;
    }
    match audio::tools(&current_env()) {
        Ok(_) => {
            let link = clipboard().filter(|l| audio::video_id(l).is_ok()).unwrap_or_default();
            server_form::show(Kind::Audio(format), &[link.trim()]);
        }
        Err(package) => install(format, package),
    }
}

/// The text on the clipboard.
fn clipboard() -> Option<String> {
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        if OpenClipboard(app().main) == 0 {
            return None;
        }
        let data = GetClipboardData(CF_UNICODETEXT);
        let p = if data.is_null() { null() } else { GlobalLock(data) as *const u16 };
        let text = (!p.is_null()).then(|| {
            let most = GlobalSize(data) / 2;
            let n = (0..most).take_while(|&i| *p.add(i) != 0).count();
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            GlobalUnlock(data);
            text
        });
        CloseClipboard();
        text
    }
}

/// Offer to install `package` with winget, in a console window the user can
/// watch and answer.
fn install(format: Format, package: &'static str) {
    let what = if package == "yt-dlp.yt-dlp" { "yt-dlp와 ffmpeg" } else { "ffmpeg" };
    let need = format!("음원을 뽑으려면 {what}가 필요해요. 이 PC에는 아직 없어요.");
    let a = app();
    a.audio.installing = true;
    refresh();
    let winget = find_winget();
    let yes = match &winget {
        Some(_) => ask(&format!("{need}\n\n지금 winget으로 설치할까요?\n설치 창이 열리고, 몇 분 걸릴 수 있어요."), MB_YESNO | MB_ICONQUESTION) == IDYES,
        None => ask(&format!("{need}\n\n설치 안내 페이지를 열까요?"), MB_YESNO | MB_ICONINFORMATION) == IDYES,
    };
    let Some(winget) = winget.filter(|_| yes) else {
        a.audio.installing = false;
        refresh();
        if yes {
            open_url(YT_DLP_URL);
        }
        return;
    };
    let main = a.main as isize;
    std::thread::spawn(move || {
        let code = run_winget(&winget, &["install", "--id", package, "-e", "--source", "winget"]);
        dlog(&format!("winget install {package}: {code:?}"));
        post(main, Mail::Installed(format, code));
    });
}

/// The link is in: ask for the folder and begin.
pub(crate) fn start(format: Format, id: String) {
    let a = app();
    if a.audio.busy() {
        return;
    }
    let env = current_env();
    let Ok(tools) = audio::tools(&env) else { return };
    let music = Path::new(&a.home).join("Music");
    let from = a.audio.folder.clone().unwrap_or(music);
    let Some(out) = browse_folder("음원을 저장할 폴더를 고르세요", Some(&from)).map(PathBuf::from) else { return };
    a.audio.folder = Some(out.clone());
    a.audio.running = Some(format);
    a.audio.percent = None;
    *RUNNING.lock().unwrap() = Running { job: 0, stopped: false };
    refresh();
    let main = a.main as isize;
    dlog(&format!("audio {format:?}: {id} -> {}", out.display()));
    std::thread::spawn(move || {
        let temp = std::env::temp_dir().join(format!("bashtab-audio-{}", std::process::id()));
        let result = run(&tools, &env, format, &out, &temp, &id, |p| post(main, Mail::Percent(p)));
        let _ = std::fs::remove_dir_all(&temp);
        post(main, Mail::Done(result));
    });
}

/// A job that ends what is in it once its handle is closed, so also when
/// bashtab goes away.
fn job_of(child: &Child) -> HANDLE {
    unsafe {
        let job = CreateJobObjectW(null(), null());
        if job.is_null() {
            return job;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as _, size);
        if AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) == 0 {
            CloseHandle(job);
            return null_mut();
        }
        job
    }
}

/// Run yt-dlp to its end. Ok(None): it found nothing to take, or was stopped.
fn run(tools: &Tools, env: &Env, format: Format, out: &Path, temp: &Path, id: &str, percent: impl FnMut(u32)) -> Result<Option<PathBuf>, String> {
    std::fs::create_dir_all(temp).map_err(|e| e.to_string())?;
    let mut child = Command::new(&tools.yt_dlp)
        .args(audio::args(format, &tools.ffmpeg, out, temp, id))
        .current_dir(temp)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED) // until it is in its job
        .spawn()
        .map_err(|e| format!("yt-dlp를 실행하지 못했어요: {e}"))?;
    let job = job_of(&child);
    {
        let mut r = RUNNING.lock().unwrap();
        r.job = job as isize;
        if r.stopped {
            let _ = child.kill(); // stopped before it began
        }
    }
    resume_process(child.id());
    let stderr = child.stderr.take();
    let errors = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = stderr {
            let _ = std::io::Read::read_to_end(&mut p, &mut buf);
        }
        decode(&buf)
    });
    let file = child.stdout.take().and_then(|o| audio::follow(o, percent));
    let status = child.wait();
    let stopped = {
        let mut r = RUNNING.lock().unwrap();
        r.job = 0;
        r.stopped
    };
    if !job.is_null() {
        unsafe { CloseHandle(job) }; // ends what it may have left behind
    }
    let errors = errors.join().unwrap_or_default();
    match status {
        _ if stopped => Ok(None),
        Ok(s) if s.success() => Ok(file),
        Ok(_) => {
            dlog(&format!("yt-dlp: {errors}"));
            Err(audio::failure(&errors))
        }
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn stop() {
    let mut r = RUNNING.lock().unwrap();
    r.stopped = true;
    if r.job != 0 {
        unsafe { TerminateJobObject(r.job as HANDLE, 1) };
    }
}

/// WM_AUDIO: take in what the worker thread reported.
pub(crate) fn news() {
    let mail = std::mem::take(&mut *MAIL.lock().unwrap());
    for m in mail {
        let s = &mut app().audio;
        match m {
            Mail::Percent(p) => {
                s.percent = Some(p);
                refresh();
            }
            Mail::Done(result) => {
                s.running = None;
                refresh();
                finished(result);
            }
            Mail::Installed(format, code) => {
                s.installing = false;
                refresh();
                match audio::tools(&current_env()) {
                    Ok(_) => pick(format),
                    Err(_) => {
                        let why = code.map_or("winget을 실행하지 못했어요.".into(), |c| format!("winget이 끝났는데 프로그램을 찾지 못했어요 (코드 {c:#010X})."));
                        if ask(&format!("{why}\n\n설치 안내 페이지를 열까요?"), MB_YESNO | MB_ICONWARNING) == IDYES {
                            open_url(YT_DLP_URL);
                        }
                    }
                }
            }
        }
    }
}

fn finished(result: Result<Option<PathBuf>, String>) {
    match result {
        Ok(Some(file)) => {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            if ask(&format!("음원을 저장했어요.\n{name}\n\n폴더를 열까요?"), MB_YESNO | MB_ICONINFORMATION) == IDYES {
                let dir = wide(&file.parent().unwrap_or(&file).to_string_lossy());
                unsafe { ShellExecuteW(app().main, wide("open").as_ptr(), dir.as_ptr(), null(), null(), SW_SHOWNORMAL) };
            }
        }
        Ok(None) if RUNNING.lock().unwrap().stopped => {}
        Ok(None) => {
            ask("뽑을 음원이 없어요. 실시간 방송은 끝난 다음에 뽑을 수 있어요.", MB_ICONINFORMATION);
        }
        Err(e) => {
            ask(&format!("음원을 뽑지 못했어요.\n{e}"), MB_ICONERROR);
        }
    }
}

pub(crate) unsafe fn paint(dc: HDC, body: &RECT) {
    let s = &app().audio;
    let hint = "내 영상이나 내려받기가 허용된 영상에만 쓰세요";
    let stop = [("그만두기", Some(HomeItem::AudioStop))];
    let f = paint_frame(dc, body, "유튜브 음원", hint, if s.running.is_some() { &stop } else { &[] });
    f.paint_list(dc, rows_h(Format::ALL.len()) + scale(14), |y| {
        for (i, format) in Format::ALL.into_iter().enumerate() {
            let line = match format {
                Format::Mp3 => "어디서나 재생되는 MP3로",
                Format::M4a => "다시 압축하지 않고 M4A 그대로",
            };
            let note = match (s.running, s.percent) {
                _ if s.installing => if i == 0 { "설치 중…".into() } else { String::new() },
                (Some(r), _) if r != format => String::new(),
                (None, _) => String::new(),
                (_, None) => "준비 중…".into(),
                (_, Some(100)) => "만드는 중…".into(),
                (_, Some(p)) => format!("받는 중 {p}%"),
            };
            f.paint_card(dc, y, i, &format!("{}로 뽑기", format.name()), &note, line, HomeItem::Audio(format));
        }
    });
}
