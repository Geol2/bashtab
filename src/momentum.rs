//! Signing in to Momentum (momentum.geol2.com), which is optional: every
//! other feature works without it.
//!
//! The password is typed into Momentum's own page in the browser. That page
//! sends a one-time code to a port this process listens on, on this PC only
//! (RFC 8252, with PKCE), and the code is exchanged for a token that can do
//! nothing but name the account and sign out. The token is kept encrypted for
//! this Windows user. No server, folder or command is sent; the PC's name is,
//! so the user can tell its entry in Momentum's list of devices.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Cryptography::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::http::{self, Request};
use crate::menu::*;
use crate::paint::refresh;
use crate::update::digest;
use crate::win::*;

const SITE: &str = "https://momentum.geol2.com";
/// How long the browser page may take.
const PATIENCE: Duration = Duration::from_secs(600);
const MAX_BYTES: usize = 1 << 20;

/// Posted by a worker thread that put something in MAIL.
pub(crate) const WM_MOMENTUM_DONE: u32 = WM_APP + 6;
enum Mail {
    SignedIn(Result<Account, String>),
    Checked(Result<Account, Fail>),
    SignedOut(Result<(), Fail>),
}
/// With the `turn` each piece of work began in.
static MAIL: Mutex<Vec<(u32, Mail)>> = Mutex::new(Vec::new());

#[derive(Clone, Debug, Default, PartialEq)]
struct Account {
    token: String,
    name: String,
    email: String,
}

#[derive(Debug, PartialEq)]
enum Fail {
    Refused, // the token is no longer good
    Other(String),
}

#[derive(Default)]
enum State {
    #[default]
    Out,
    Waiting { url: String, cancel: Arc<AtomicBool> },
    In(Account),
}

#[derive(Default)]
pub(crate) struct Momentum {
    state: State,
    turn: u32, // counts changes of `state`, so late answers are recognized
}

impl Momentum {
    fn set(&mut self, state: State) -> u32 {
        self.state = state;
        self.turn += 1;
        self.turn
    }
}

fn work(turn: u32, job: impl FnOnce() -> Mail + Send + 'static) {
    let main = app().main as usize;
    std::thread::spawn(move || {
        let mail = job();
        MAIL.lock().unwrap().push((turn, mail));
        unsafe { PostMessageW(main as HWND, WM_MOMENTUM_DONE, 0, 0) };
    });
}

/// At startup: sign in with the saved token. The saved name shows at once;
/// Momentum is asked whether the token is still good.
pub(crate) fn load() {
    let Some(account) = std::fs::read(file()).ok().and_then(|b| crypt(&b, false)).and_then(|b| from_bytes(&b)) else { return };
    let token = account.token.clone();
    let turn = app().momentum.set(State::In(account));
    work(turn, move || Mail::Checked(who(&token)));
}

pub(crate) fn done() {
    let mail = std::mem::take(&mut *MAIL.lock().unwrap());
    let m = &mut app().momentum;
    let mut say = None;
    for (turn, mail) in mail {
        let current = turn == m.turn;
        match mail {
            Mail::SignedIn(Ok(account)) if current => {
                if !save(&account) {
                    say = Some("로그인했지만 이 PC에 저장하지 못했어요. bashtab을 다시 켜면 다시 로그인해야 해요.".to_string());
                }
                m.set(State::In(account));
                unsafe { SetForegroundWindow(app().main) };
            }
            // cancelled just as it finished
            Mail::SignedIn(Ok(account)) => {
                std::thread::spawn(move || sign_out(&account.token));
            }
            Mail::SignedIn(Err(e)) if current => {
                m.set(State::Out);
                say = Some(format!("모멘텀에 로그인하지 못했어요.\n{e}"));
            }
            Mail::Checked(Ok(account)) if current => {
                if !matches!(&m.state, State::In(old) if *old == account) {
                    save(&account);
                    m.set(State::In(account));
                }
            }
            // disconnected on Momentum's side
            Mail::Checked(Err(Fail::Refused)) if current => {
                let _ = std::fs::remove_file(file());
                m.set(State::Out);
            }
            Mail::SignedOut(Err(Fail::Other(e))) => {
                say = Some(format!("이 PC에서는 로그아웃했지만 모멘텀에 알리지 못했어요.\n{e}\n\n모멘텀의 '기기 연결'에서 이 PC의 bashtab을 끊어 주세요."));
            }
            _ => {}
        }
    }
    refresh();
    if let Some(s) = say {
        message_box(&s);
    }
}

/// The entry in the menu on the left.
pub(crate) fn label() -> String {
    match &app().momentum.state {
        State::Out => "모멘텀 로그인".into(),
        State::Waiting { .. } => "로그인 기다리는 중…".into(),
        State::In(a) if a.name.trim().is_empty() => a.email.clone(),
        State::In(a) => a.name.clone(),
    }
}

pub(crate) fn signed_in() -> bool {
    matches!(app().momentum.state, State::In(_))
}

pub(crate) fn click() {
    let items = match &app().momentum.state {
        State::Out => return sign_in(),
        State::Waiting { .. } => vec![(MENU_MOMENTUM_OPEN, "로그인 화면 다시 열기".to_string()), (MENU_MOMENTUM_OUT, "취소".to_string())],
        // & marks a shortcut key in a menu
        State::In(a) => vec![
            (MENU_MOMENTUM_OPEN, format!("모멘텀 열기\t{}", a.email.replace('&', "&&"))),
            (0, String::new()),
            (MENU_MOMENTUM_OUT, "로그아웃".to_string()),
        ],
    };
    let cmd = unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        popup(&items, pt)
    };
    // the state may have changed while the menu was open
    let m = &mut app().momentum;
    match (cmd, &m.state) {
        (MENU_MOMENTUM_OPEN, State::Waiting { url, .. }) => open_url(url),
        (MENU_MOMENTUM_OPEN, _) => open_url(SITE),
        (MENU_MOMENTUM_OUT, State::Waiting { cancel, .. }) => {
            cancel.store(true, Ordering::Relaxed);
            m.set(State::Out);
        }
        (MENU_MOMENTUM_OUT, State::In(a)) => {
            let token = a.token.clone();
            let _ = std::fs::remove_file(file());
            let turn = m.set(State::Out);
            work(turn, move || Mail::SignedOut(sign_out(&token)));
        }
        _ => {}
    }
    refresh();
}

fn sign_in() {
    let start = || -> Option<(TcpListener, u16, String, String)> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
        listener.set_nonblocking(true).ok()?;
        let port = listener.local_addr().ok()?.port();
        Some((listener, port, random()?, random()?))
    };
    let Some((listener, port, verifier, state)) = start() else {
        message_box("로그인을 시작하지 못했어요. 잠시 뒤에 다시 해 보세요.");
        return;
    };
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let query = form(&[
        ("response_type", "code"),
        ("client_id", "bashtab"),
        ("redirect_uri", &redirect),
        ("code_challenge", &base64url(&digest(verifier.as_bytes()))),
        ("code_challenge_method", "S256"),
        ("state", &state),
    ]);
    let url = format!("{}/oauth/authorize?{query}", api().url());
    let cancel = Arc::new(AtomicBool::new(false));
    let turn = app().momentum.set(State::Waiting { url: url.clone(), cancel: cancel.clone() });
    work(turn, move || {
        Mail::SignedIn(wait(&listener, &state, &cancel, PATIENCE, |code| {
            let account = exchange(code, &redirect, &verifier)?;
            who(&account).map_err(|f| match f {
                Fail::Refused => "모멘텀이 로그인을 받아 주지 않았어요.".into(),
                Fail::Other(e) => e,
            })
        }))
    });
    open_url(&url);
    refresh();
}

/// Wait for the browser to come back with a code, let `finish` use it, and
/// tell the browser how that went. Anything else that connects is turned away.
fn wait<T>(
    listener: &TcpListener,
    state: &str,
    cancel: &AtomicBool,
    patience: Duration,
    finish: impl FnOnce(&str) -> Result<T, String>,
) -> Result<T, String> {
    let start = Instant::now();
    while !cancel.load(Ordering::Relaxed) {
        if start.elapsed() > patience {
            return Err("로그인을 기다리다가 시간이 지났어요. 다시 로그인해 주세요.".into());
        }
        let Ok((mut browser, _)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        let Some(code) = read_request(&mut browser).and_then(|r| code_in(&r, state)) else {
            answer(&mut browser, "404 Not Found", "잘못된 요청이에요.");
            continue;
        };
        let result = finish(&code);
        match &result {
            Ok(_) => answer(&mut browser, "200 OK", "bashtab에 로그인했어요. 이 창을 닫고 bashtab으로 돌아가세요."),
            Err(_) => answer(&mut browser, "200 OK", "로그인하지 못했어요. bashtab에서 이유를 확인해 주세요."),
        }
        return result;
    }
    Err("취소했어요.".into())
}

/// The first line of the request. The rest is read too: closing a connection
/// with unread data would lose the answer.
fn read_request(s: &mut TcpStream) -> Option<String> {
    s.set_nonblocking(false).ok()?; // it may have this from the listener
    s.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    let start = Instant::now();
    let (mut all, mut buf) = (Vec::new(), [0u8; 4096]);
    while !all.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = s.read(&mut buf).ok().filter(|n| *n > 0)?;
        all.extend_from_slice(&buf[..n]);
        if all.len() > 64 << 10 || start.elapsed() > Duration::from_secs(3) {
            return None;
        }
    }
    String::from_utf8_lossy(&all).lines().next().map(str::to_string)
}

/// The code in "GET /callback?code=…&state=… HTTP/1.1", if the state is ours.
fn code_in(line: &str, state: &str) -> Option<String> {
    let query = line.strip_prefix("GET /callback?")?.split(' ').next()?;
    let field = |name: &str| query.split('&').find_map(|p| p.strip_prefix(name)?.strip_prefix('='));
    // a code is a JWT: nothing in it needs decoding
    let plain = |c: &str| !c.is_empty() && c.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    (field("state")? == state).then(|| field("code")).flatten().filter(|c| plain(c)).map(str::to_string)
}

fn answer(s: &mut TcpStream, status: &str, say: &str) {
    let page = format!(
        "<!doctype html><html lang=\"ko\"><meta charset=\"utf-8\"><title>bashtab</title>\
         <body style=\"background:#0b0d12;color:#e8e8ea;font:16px system-ui,sans-serif;text-align:center;padding-top:30vh\">{say}"
    );
    let _ = s.set_write_timeout(Some(Duration::from_secs(3)));
    let _ = write!(
        s,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
}

struct Api {
    host: String,
    port: u16,
    secure: bool,
}

impl Api {
    fn url(&self) -> String {
        if self.secure { format!("https://{}", self.host) } else { format!("http://{}:{}", self.host, self.port) }
    }
}

/// Momentum's server; a debug build can use one on this PC instead.
fn api() -> Api {
    if cfg!(debug_assertions) {
        if let Some(port) = std::env::var("BASHTAB_MOMENTUM_PORT").ok().and_then(|p| p.parse().ok()) {
            return Api { host: "127.0.0.1".into(), port, secure: false };
        }
    }
    Api { host: "api.geol2.com".into(), port: 443, secure: true }
}

fn call(method: &str, path: &str, headers: &str, body: &str) -> Result<(u32, String), String> {
    let Api { host, port, secure } = api();
    let r = Request { method, host: &host, port, secure, path, headers, body: body.as_bytes(), redirects: false, max_bytes: MAX_BYTES };
    http::send(&r).map(|(status, body)| (status, String::from_utf8_lossy(&body).into_owned()))
}

fn exchange(code: &str, redirect: &str, verifier: &str) -> Result<String, String> {
    let pc = std::env::var("COMPUTERNAME").unwrap_or_default();
    let body = form(&[
        ("grant_type", "authorization_code"),
        ("client_id", "bashtab"),
        ("code", code),
        ("redirect_uri", redirect),
        ("code_verifier", verifier),
        ("device_name", &pc),
    ]);
    let (status, json) = call("POST", "/oauth/token", "Content-Type: application/x-www-form-urlencoded", &body)?;
    match json_string(&json, "access_token").filter(|t| is_token(t)) {
        Some(token) if status == 200 => Ok(token),
        _ => Err(json_string(&json, "error_description").unwrap_or_else(|| unexpected(status))),
    }
}

/// Whose token it is.
fn who(token: &str) -> Result<Account, Fail> {
    let (status, json) = call("GET", "/api/auth/me", &format!("Authorization: Bearer {token}"), "").map_err(Fail::Other)?;
    match (status, json_string(&json, "email"), json_string(&json, "name")) {
        (200, Some(email), Some(name)) => Ok(Account { token: token.into(), name: one_line(&name), email: one_line(&email) }),
        (401, ..) => Err(Fail::Refused),
        _ => Err(Fail::Other(unexpected(status))),
    }
}

fn sign_out(token: &str) -> Result<(), Fail> {
    match call("DELETE", "/api/devices/current", &format!("Authorization: Bearer {token}"), "") {
        Ok((204 | 401, _)) => Ok(()), // 401: it was disconnected already
        Ok((status, _)) => Err(Fail::Other(unexpected(status))),
        Err(e) => Err(Fail::Other(e)),
    }
}

fn unexpected(status: u32) -> String {
    format!("모멘텀 서버가 요청을 처리하지 못했어요 (HTTP {status}).")
}

/// It goes into a header, so nothing else may be in it.
fn is_token(t: &str) -> bool {
    !t.is_empty() && t.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn one_line(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

/// The first string called `name` in the JSON, unescaped.
fn json_string(json: &str, name: &str) -> Option<String> {
    let key = format!("\"{name}\"");
    let rest = json.match_indices(&key).find_map(|(i, _)| {
        json[i + key.len()..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')
    })?;
    let mut units: Vec<u16> = Vec::new();
    let mut chars = rest.chars();
    loop {
        let c = match chars.next()? {
            '"' => return Some(String::from_utf16_lossy(&units)),
            '\\' => match chars.next()? {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'b' | 'f' => ' ',
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    units.push(u16::from_str_radix(&hex, 16).ok()?);
                    continue;
                }
                other => other,
            },
            c => c,
        };
        units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
    }
}

fn form(fields: &[(&str, &str)]) -> String {
    let encode = |s: &str| -> String {
        s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
    };
    fields.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect::<Vec<_>>().join("&")
}

/// 43 characters nobody can guess.
fn random() -> Option<String> {
    let mut b = [0u8; 32];
    let status = unsafe { BCryptGenRandom(null_mut(), b.as_mut_ptr(), b.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    (status == 0).then(|| base64url(&b))
}

fn base64url(data: &[u8]) -> String {
    const CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for part in data.chunks(3) {
        let n = part.iter().fold(0u32, |n, b| n << 8 | *b as u32) << (8 * (3 - part.len()));
        for i in 0..=part.len() {
            out.push(CHARS[(n >> (18 - 6 * i)) as usize & 63] as char);
        }
    }
    out
}

fn file() -> PathBuf {
    app().data_dir.join("momentum.dat")
}

fn save(a: &Account) -> bool {
    crypt(format!("{}\n{}\n{}", a.token, a.name, a.email).as_bytes(), true).is_some_and(|b| std::fs::write(file(), b).is_ok())
}

fn from_bytes(b: &[u8]) -> Option<Account> {
    let text = std::str::from_utf8(b).ok()?;
    let mut lines = text.split('\n').map(str::to_string);
    let a = Account { token: lines.next()?, name: lines.next()?, email: lines.next()? };
    is_token(&a.token).then_some(a)
}

/// Encrypt or decrypt with the key Windows keeps for this user.
fn crypt(data: &[u8], encrypt: bool) -> Option<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
    unsafe {
        let ok = if encrypt {
            CryptProtectData(&input, null(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&input, null_mut(), null(), null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        if ok == 0 || out.pbData.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_like_rfc_7636() {
        assert_eq!(base64url(&digest(b"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!([base64url(b"a"), base64url(b"ab"), base64url(b"abc"), base64url(&[255, 255])], ["YQ", "YWI", "YWJj", "__8"]);
        let (a, b) = (random().unwrap(), random().unwrap());
        assert!(a.len() == 43 && a != b);
    }

    #[test]
    fn takes_the_code_only_with_our_state() {
        assert_eq!(code_in("GET /callback?code=a.b-c_d&state=s1 HTTP/1.1", "s1"), Some("a.b-c_d".into()));
        for bad in ["GET /callback?code=a&state=s2 HTTP/1.1", "GET /callback?code=a HTTP/1.1", "GET /callback?state=s1 HTTP/1.1", "GET /callback?code=&state=s1 HTTP/1.1",
            "GET /callback?code=a%0D%0A&state=s1 HTTP/1.1", "GET /favicon.ico HTTP/1.1", "POST /callback?code=a&state=s1 HTTP/1.1", ""] {
            assert_eq!(code_in(bad, "s1"), None, "{bad}");
        }
    }

    #[test]
    fn reads_strings_from_json() {
        let json = r#"{"id":1,"email" : "a@b.kr","name":"인걸 \"email\": \\ \uD83D\uDE00\u0041"}"#;
        assert_eq!(json_string(json, "email").unwrap(), "a@b.kr");
        assert_eq!(json_string(json, "name").unwrap(), "인걸 \"email\": \\ 😀A");
        for bad in ["", "<html>", r#"{"name":null}"#, r#"{"name":"cut"#, r#"{"name":"\uZZZZ"}"#] {
            assert_eq!(json_string(bad, "name"), None, "{bad}");
        }
        assert_eq!(form(&[("a", "b c&한"), ("d", "x-._~")]), "a=b%20c%26%ED%95%9C&d=x-._~");
    }

    #[test]
    fn keeps_the_account_encrypted() {
        let text = b"tok.en\n\xEC\x9D\xB8 name\na@b.kr";
        let hidden = crypt(text, true).unwrap();
        assert!(!hidden.windows(6).any(|w| w == b"tok.en"));
        let a = from_bytes(&crypt(&hidden, false).unwrap()).unwrap();
        assert_eq!((a.token.as_str(), a.name.as_str(), a.email.as_str()), ("tok.en", "인 name", "a@b.kr"));
        assert_eq!(crypt(b"not encrypted", false), None);
        assert_eq!(from_bytes(b"to ken\nn\ne"), None);
        assert_eq!(from_bytes(b"token"), None);
    }

    #[test]
    fn waits_for_the_browser() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let ask = move |path: &str| {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        };
        let browser = std::thread::spawn(move || {
            let silent = TcpStream::connect(("127.0.0.1", port)).unwrap(); // browsers open spare connections
            let answers = [ask("/favicon.ico"), ask("/callback?code=evil&state=guess"), ask("/callback?code=good&state=s1")];
            drop(silent);
            answers
        });
        let go = AtomicBool::new(false);
        let got = wait(&listener, "s1", &go, Duration::from_secs(20), |c| Ok(c.to_string()));
        assert_eq!(got, Ok("good".into()));
        let answers = browser.join().unwrap();
        assert!(answers[0].starts_with("HTTP/1.1 404") && answers[1].starts_with("HTTP/1.1 404"));
        assert!(answers[2].starts_with("HTTP/1.1 200") && answers[2].contains("로그인했어요"));

        assert!(wait(&listener, "s1", &go, Duration::ZERO, |_| Ok(())).unwrap_err().contains("시간"));
        assert!(wait(&listener, "s1", &AtomicBool::new(true), PATIENCE, |_| Ok(())).is_err());
    }
}
