//! What changed in a git or svn folder since its last commit, and what each
//! commit changed, put side by side. Only reads: nothing here changes the
//! repository. This file has what both share and git; svn.rs has svn.
//! Everything that starts them runs on a worker thread.

use std::io::Read;
use std::ops::Range;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_ACP};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::repos;
use crate::svn;

pub type Env = Vec<(String, String)>;

const TIMEOUT: Duration = Duration::from_secs(60);
/// More than this from git, or from new files together, is not shown.
pub(crate) const MAX_BYTES: usize = 8 << 20;
const MAX_NEW_FILE: u64 = 1 << 20;
pub(crate) const MAX_FILES: usize = 2000;
const MAX_LINE: usize = 2000; // characters
const TAB: usize = 4;
const TOO_BIG: &str = "너무 커서 여기에는 보여 드리지 않아요";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Vcs {
    Git,
    Svn,
}

/// A commit, or a revision of svn.
#[derive(Clone, Debug, PartialEq)]
pub struct Commit {
    pub id: String,
    pub author: String,
    pub date: String, // "2026-12-31 09:05", local time
    pub message: String,
}

impl Commit {
    pub fn title(&self) -> &str {
        self.message.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("(메시지 없음)")
    }
    /// The number people use: "r123" or the first letters of git's.
    pub fn short(&self, vcs: Vcs) -> String {
        match vcs {
            Vcs::Git => self.id.chars().take(7).collect(),
            Vcs::Svn => format!("r{}", self.id),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Changed,
    New,
    Deleted,
    Renamed,
    Conflict,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Side {
    pub no: u32,
    pub text: String,
    pub mark: Range<usize>, // bytes that differ from the line beside it
}

#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Skip, // lines that are the same are left out here
    Same(Side, Side),
    Changed(Option<Side>, Option<Side>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub kind: Kind,
    pub path: String, // from the top of the repository, with '/'
    pub old: String,  // differs from `path` when renamed
    pub added: usize,
    pub removed: usize,
    pub rows: Vec<Row>,
    pub note: String, // why there are no rows, or what they don't show
    pub(crate) seen: bool, // had a part of its own in the output
}

impl File {
    pub(crate) fn new(kind: Kind, path: &str, old: &str) -> File {
        File { kind, path: path.into(), old: old.into(), added: 0, removed: 0, rows: Vec::new(), note: String::new(), seen: false }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Diff {
    pub root: String,
    pub branch: String,
    pub files: Vec<File>,
    pub more: usize, // files left out
}

/// What keeps the versions of `dir`, and the top folder of each: the nearest
/// first, and git before svn when both have the same one.
pub fn roots(dir: &Path) -> Vec<(Vcs, PathBuf)> {
    let mut found: Vec<(Vcs, PathBuf)> = Vec::new();
    for d in dir.ancestors() {
        for (vcs, here) in [(Vcs::Git, d.join(".git").exists()), (Vcs::Svn, d.join(".svn").is_dir())] {
            if here && found.iter().all(|f| f.0 != vcs) {
                found.push((vcs, d.to_path_buf()));
            }
        }
    }
    found
}

/// What reads a folder: the programs are looked up in `env`.
pub struct Reader {
    pub mintty: String,
    pub env: Env,
    pub dir: String,
    pub svn: Option<PathBuf>, // top folder of svn; None = read git
}

impl Reader {
    fn git(&self) -> Result<PathBuf, String> {
        find_git(&self.mintty, &self.env).ok_or_else(|| "git을 찾지 못했어요".into())
    }

    fn svn(&self) -> Result<Option<(PathBuf, &Path)>, String> {
        // git also knows folders without a .git, and says what is wrong
        self.svn.as_ref().map(|root| Ok((svn::find(&self.env)?, root.as_path()))).transpose()
    }

    /// Changes not committed yet.
    pub fn now(&self) -> Result<Diff, String> {
        match self.svn()? {
            Some((exe, root)) => svn::read(&exe, &self.env, root),
            None => read(&self.git()?, &self.env, &self.dir),
        }
    }

    /// The last `limit` commits, the newest first.
    pub fn log(&self, limit: usize) -> Result<Vec<Commit>, String> {
        match self.svn()? {
            Some((exe, root)) => svn::log(&exe, &self.env, root, limit),
            None => log(&self.git()?, &self.env, &self.dir, limit),
        }
    }

    /// What one commit changed.
    pub fn commit(&self, id: &str) -> Result<Diff, String> {
        match self.svn()? {
            Some((exe, root)) => svn::commit(&exe, &self.env, root, id),
            None => commit(&self.git()?, &self.env, &self.dir, id),
        }
    }
}

/// The git that comes with this mintty, or else one on the PATH in `env`.
pub fn find_git(mintty: &str, env: &Env) -> Option<PathBuf> {
    let root = Path::new(mintty).ancestors().nth(3)?;
    let path = env.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH")).map_or("", |(_, v)| v);
    [r"cmd\git.exe", r"mingw64\bin\git.exe", r"clangarm64\bin\git.exe", r"bin\git.exe"]
        .iter()
        .map(|p| root.join(p))
        // never a git.exe in the current directory
        .chain(std::env::split_paths(path).filter(|d| d.is_absolute()).map(|d| d.join("git.exe")))
        .find(|p| p.is_file())
}

/// No programs named in the repository's settings; -z: names as they are.
const DIFF: [&str; 13] = [
    "diff", "--raw", "-p", "-z", "-M", "-U5", "--no-color", "--no-ext-diff", "--no-textconv", "--no-relative",
    "--submodule=short", "--src-prefix=a/", "--dst-prefix=b/",
];

/// The commits that lead to the one checked out.
fn log(git: &Path, env: &Env, dir: &str, limit: usize) -> Result<Vec<Commit>, String> {
    let git = |args: &[&str]| run(git, env, dir, args);
    git(&["rev-parse", "--show-toplevel"])?;
    if git(&["rev-parse", "--quiet", "--verify", "HEAD"]).is_err() {
        return Ok(Vec::new());
    }
    let format = "--format=%H%x1f%an%x1f%ad%x1f%B";
    let (out, _) = git(&["log", "-z", "-n", &limit.to_string(), "--no-show-signature", "--no-color", "--date=format-local:%Y-%m-%d %H:%M", format])?;
    let one = |c: &[u8]| {
        let c = decode(c);
        let mut f = c.splitn(4, '\x1f').map(|s| s.trim().to_string());
        Some(Commit { id: f.next()?, author: f.next()?, date: f.next()?, message: f.next()? })
    };
    Ok(out.split(|&b| b == 0).filter_map(one).collect())
}

/// What a commit changed; for a merge, what it brought into the branch.
fn commit(git: &Path, env: &Env, dir: &str, id: &str) -> Result<Diff, String> {
    let git = |args: &[&str]| run(git, env, dir, args);
    let parent = format!("{id}^1");
    let base = if git(&["rev-parse", "--quiet", "--verify", &parent]).is_ok() {
        parent
    } else {
        String::from_utf8_lossy(&git(&["hash-object", "-t", "tree", "--stdin"])?.0).trim().to_string()
    };
    let (out, cut) = git(&[&DIFF[..], &[&base, id, "--"]].concat())?;
    let mut files = parse(&out, cut);
    let more = files.len().saturating_sub(MAX_FILES);
    files.truncate(MAX_FILES);
    Ok(Diff { root: dir.into(), branch: String::new(), files, more })
}

/// Everything that is different from the last commit in the repository `dir`
/// is in: staged or not, and files git doesn't know yet.
pub fn read(git: &Path, env: &Env, dir: &str) -> Result<Diff, String> {
    let git = |dir: &str, args: &[&str]| run(git, env, dir, args);
    let top = git(dir, &["rev-parse", "--show-toplevel"])?.0;
    let root = String::from_utf8_lossy(&top).trim_end().replace('/', "\\");
    // before the first commit, everything is new
    let base = if git(&root, &["rev-parse", "--quiet", "--verify", "HEAD"]).is_ok() {
        "HEAD".to_string()
    } else {
        String::from_utf8_lossy(&git(&root, &["hash-object", "-t", "tree", "--stdin"])?.0).trim().to_string()
    };
    let (out, cut) = git(&root, &[&DIFF[..], &[&base, "--"]].concat())?;
    let mut files = parse(&out, cut);
    let (names, _) = git(&root, &["ls-files", "--others", "--exclude-standard", "--exclude=.svn", "-z"])?;
    let mut budget = MAX_BYTES;
    let names: Vec<_> = names.split(|&b| b == 0).filter(|n| !n.is_empty()).collect();
    let more = (files.len() + names.len()).saturating_sub(MAX_FILES);
    files.truncate(MAX_FILES);
    let room = MAX_FILES - files.len();
    files.extend(names.into_iter().take(room).map(|n| new_file(&root, &String::from_utf8_lossy(n), &mut budget)));
    files.sort_by_cached_key(|f| f.path.to_lowercase());
    let branch = repos::branch_at(Path::new(&root)).unwrap_or_default();
    Ok(Diff { root, branch, files, more })
}

/// Output of git, and whether it was cut short.
fn run(git: &Path, env: &Env, dir: &str, args: &[&str]) -> Result<(Vec<u8>, bool), String> {
    let first = ["--no-pager", "--no-optional-locks", "-c", "core.fsmonitor=false", "-c", "core.quotepath=false"];
    start(git, env, Path::new(dir), &[&first, args].concat()).map_err(|e| failure(&e))
}

/// Run git or svn. An error is what it printed, or a sentence of ours.
pub(crate) fn start(exe: &Path, env: &Env, dir: &Path, args: &[&str]) -> Result<(Vec<u8>, bool), String> {
    let mut child = Command::new(exe)
        .args(args)
        .current_dir(dir)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .envs([("GIT_TERMINAL_PROMPT", "0"), ("LC_ALL", "C")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|_| "프로그램을 실행하지 못했어요".to_string())?;
    // read both while it runs: it stops when a pipe is full
    let (send, receive) = mpsc::channel();
    let out = child.stdout.take();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = out {
            let _ = p.take(MAX_BYTES as u64 + 1).read_to_end(&mut buf);
        }
        let _ = send.send(buf);
    });
    let err = child.stderr.take();
    let err = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = err {
            let _ = p.read_to_end(&mut buf);
        }
        decode(&buf)
    });
    let out = receive.recv_timeout(TIMEOUT);
    let cut = out.as_ref().is_ok_and(|o| o.len() > MAX_BYTES);
    if out.is_err() || cut {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let out = out.map_err(|_| "응답이 너무 늦어요".to_string())?;
    if cut || status.success() {
        return Ok((out, cut));
    }
    Err(err.join().unwrap_or_default())
}

fn failure(err: &str) -> String {
    if err.contains("not a git repository") {
        return "이 폴더는 git이나 svn으로 관리하는 폴더가 아니에요".into();
    }
    if err.contains("dubious ownership") {
        return "폴더의 주인이 달라서 git이 열지 않았어요. 터미널에서 git status를 실행하면 푸는 방법이 나와요".into();
    }
    other_failure(err)
}

pub(crate) fn other_failure(err: &str) -> String {
    let line = err.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("알 수 없는 오류");
    format!("변경 내용을 읽지 못했어요: {}", line.chars().filter(|c| !c.is_control()).take(200).collect::<String>())
}

/// Older Korean files are in the system's code page instead of UTF-8.
pub(crate) fn decode(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let mut wide = vec![0u16; bytes.len()];
    let n = unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), bytes.len() as i32, wide.as_mut_ptr(), wide.len() as i32) };
    String::from_utf16_lossy(&wide[..n.max(0) as usize])
}

/// A line as it is shown: tabs as blanks, other control characters visible.
fn line(bytes: &[u8]) -> String {
    let s = decode(bytes.strip_suffix(b"\r").unwrap_or(bytes));
    let mut out = String::with_capacity(s.len());
    let mut col = 0;
    for c in s.chars() {
        if col >= MAX_LINE {
            out.push('…');
            break;
        }
        if c == '\t' {
            let n = TAB - col % TAB;
            out.extend(std::iter::repeat_n(' ', n));
            col += n;
        } else {
            out.push(if c.is_control() || c == '\u{feff}' { '·' } else { c });
            col += 1;
        }
    }
    out
}

/// The parts of two lines that differ, when enough of them is the same to
/// make that worth pointing out.
fn marks(a: &str, b: &str) -> (Range<usize>, Range<usize>) {
    let same = |x: &mut dyn Iterator<Item = (char, char)>| x.take_while(|(p, q)| p == q).map(|(p, _)| p.len_utf8()).sum::<usize>();
    let head = same(&mut a.chars().zip(b.chars()));
    let tail = same(&mut a[head..].chars().rev().zip(b[head..].chars().rev()));
    let (x, y) = (head..a.len() - tail, head..b.len() - tail);
    let kept = a[..head].trim().len() + a[a.len() - tail..].trim().len();
    if a == b || kept * 3 < a.trim().len().max(b.trim().len()) {
        return (0..0, 0..0);
    }
    (x, y)
}

/// Collects the lines of one file.
struct Builder {
    old_no: u32,
    new_no: u32,
    old: Vec<Side>,
    new: Vec<Side>,
}

impl Builder {
    fn new() -> Builder {
        Builder { old_no: 1, new_no: 1, old: Vec::new(), new: Vec::new() }
    }

    fn side(no: &mut u32, bytes: &[u8]) -> Side {
        *no += 1;
        Side { no: *no - 1, text: line(bytes), mark: 0..0 }
    }

    /// Put the lines taken out beside the ones that came in their place.
    fn flush(&mut self, f: &mut File) {
        f.removed += self.old.len();
        f.added += self.new.len();
        let (mut old, mut new) = (self.old.drain(..), self.new.drain(..));
        loop {
            let (mut a, mut b) = (old.next(), new.next());
            if let (Some(a), Some(b)) = (&mut a, &mut b) {
                (a.mark, b.mark) = marks(&a.text, &b.text);
            }
            if a.is_none() && b.is_none() {
                break;
            }
            f.rows.push(Row::Changed(a, b));
        }
    }
}

/// "@@ -3,7 +3,8 @@ …" as (3, 7, 3, 8).
fn hunk(l: &[u8]) -> Option<(u32, u32, u32, u32)> {
    let l = String::from_utf8_lossy(l);
    let mut w = l.strip_prefix("@@ ")?.split(' ');
    let mut range = |sign| {
        let r = w.next()?.strip_prefix(sign)?;
        let (from, n) = r.split_once(',').unwrap_or((r, "1"));
        Some((from.parse().ok()?, n.parse().ok()?))
    };
    let ((a, b), (c, d)) = (range('-')?, range('+')?);
    Some((a, b, c, d))
}

/// Output of `git diff --raw -p -z`: the list of files, then their lines.
fn parse(out: &[u8], cut: bool) -> Vec<File> {
    let mut files: Vec<File> = Vec::new();
    let mut rest = out;
    let mut field = || {
        let end = rest.iter().position(|&b| b == 0)?;
        let (f, r) = rest.split_at(end);
        rest = &r[1..];
        Some(String::from_utf8_lossy(f).into_owned())
    };
    while let Some(head) = field().filter(|h| h.starts_with(':')) {
        let Some(old) = field() else { break };
        let status = head.rsplit(' ').next().unwrap_or("").chars().next();
        let kind = match status {
            Some('A') => Kind::New,
            Some('D') => Kind::Deleted,
            Some('R' | 'C') => Kind::Renamed,
            Some('U') => Kind::Conflict,
            _ => Kind::Changed,
        };
        let path = if kind == Kind::Renamed { field().unwrap_or_default() } else { old.clone() };
        // a conflict is listed once as such and once with its lines
        if let Some(f) = files.iter_mut().find(|f| f.path == path) {
            if kind == Kind::Conflict {
                f.kind = kind;
            }
            continue;
        }
        files.push(File::new(kind, &path, &old));
    }

    patch(rest, cut, &mut files, |l, at, files| {
        l.starts_with(b"diff --git ").then(|| {
            let l = String::from_utf8_lossy(l);
            let named = |f: &File| l == format!("diff --git a/{} b/{}", f.old, f.path);
            let next = at.map_or(0, |i| i + 1);
            files.iter().position(named).or((next < files.len()).then_some(next))
        })
    });
    // git leaves out files that turn out to be the same
    files.retain(|f| f.seen || cut || f.kind != Kind::Changed);
    for f in &mut files {
        explain(f, cut);
    }
    files
}

/// Read the lines of a patch into `files`. `head` gets each line between the
/// parts and the file so far; for a line that starts a file it returns which.
pub(crate) fn patch(out: &[u8], cut: bool, files: &mut Vec<File>, head: impl Fn(&[u8], Option<usize>, &mut Vec<File>) -> Option<Option<usize>>) {
    let mut at: Option<usize> = None;
    let mut b = Builder::new();
    let (mut left, mut right) = (0, 0); // lines to come in this part
    let mut lines = out.split(|&b| b == b'\n').peekable();
    while let Some(l) = lines.next() {
        if cut && lines.peek().is_none() {
            break; // half a line
        }
        if left > 0 || right > 0 {
            let Some(f) = at.map(|i| &mut files[i]) else { continue };
            match l.first() {
                Some(b'-') => {
                    b.old.push(Builder::side(&mut b.old_no, &l[1..]));
                    left -= 1.min(left);
                }
                Some(b'+') => {
                    b.new.push(Builder::side(&mut b.new_no, &l[1..]));
                    right -= 1.min(right);
                }
                Some(b'\\') => {} // no line break at the end
                _ => {
                    b.flush(f);
                    let l = l.get(1..).unwrap_or(b"");
                    f.rows.push(Row::Same(Builder::side(&mut b.old_no, l), Builder::side(&mut b.new_no, l)));
                    left -= 1.min(left);
                    right -= 1.min(right);
                }
            }
            if left == 0 && right == 0 {
                b.flush(f);
            }
        } else if let Some(i) = head(l, at, files) {
            at = i;
            if let Some(i) = at {
                files[i].seen = true;
            }
        } else if let (Some((from, n, to, m)), Some(i)) = (hunk(l), at) {
            let f = &mut files[i];
            // the first part of a file that starts at its first line hides nothing
            if !f.rows.is_empty() || from > 1 || to > 1 {
                f.rows.push(Row::Skip);
            }
            (b.old_no, b.new_no, left, right) = (from, to, n, m);
        } else if l.starts_with(b"Binary files ") || l.starts_with(b"Cannot display: ") {
            if let Some(i) = at {
                files[i].note = BINARY.into();
            }
        }
    }
    if let Some(i) = at {
        b.flush(&mut files[i]);
        if cut {
            files[i].note = "너무 커서 앞부분만 보여 드려요".into();
        }
    }
}

pub(crate) const BINARY: &str = "글자로 된 파일이 아니라서 내용을 비교할 수 없어요";

/// Say what happened to a file when its lines don't.
pub(crate) fn explain(f: &mut File, cut: bool) {
    if !f.note.is_empty() {
        return;
    }
    let same = |r: &Row| match r {
        Row::Changed(a, b) => matches!((a, b), (Some(a), Some(b)) if a.text == b.text),
        _ => true,
    };
    if f.rows.is_empty() {
        f.note = match f.kind {
            _ if cut => TOO_BIG.into(),
            Kind::Renamed => "이름만 바뀌고 내용은 그대로예요".into(),
            Kind::New | Kind::Deleted => "빈 파일이에요".into(),
            Kind::Conflict => "양쪽에서 서로 다르게 바뀌어 충돌이 났어요".into(),
            Kind::Changed => "내용은 그대로이고 파일 속성만 바뀌었어요".into(),
        };
    } else if f.rows.iter().all(same) {
        f.note = "글자는 같고 줄바꿈 방식(CRLF/LF)만 바뀌었어요".into();
    }
}

/// A file not under version control yet: all of it is new.
pub(crate) fn new_file(root: &str, name: &str, budget: &mut usize) -> File {
    let mut f = File::new(Kind::New, name, name);
    if name.ends_with('/') {
        f.note = "안에 다른 저장소가 있는 폴더예요".into();
        return f;
    }
    let path = Path::new(root).join(name.replace('/', "\\"));
    // not through a link: it can lead anywhere
    let Some(meta) = std::fs::symlink_metadata(&path).ok().filter(|m| m.is_file()) else {
        f.note = "내용을 읽을 수 없는 파일이에요".into();
        return f;
    };
    if meta.len() > MAX_NEW_FILE || meta.len() as usize > *budget {
        f.note = TOO_BIG.into();
        return f;
    }
    let Ok(bytes) = std::fs::read(&path) else {
        f.note = "파일을 읽지 못했어요. 다른 프로그램이 쓰고 있을 수 있어요".into();
        return f;
    };
    *budget = budget.saturating_sub(bytes.len());
    if bytes.iter().take(8000).any(|&b| b == 0) {
        f.note = "글자로 된 파일이 아니라서 내용을 보여 드릴 수 없어요".into();
        return f;
    }
    let mut b = Builder::new();
    let text = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
    if !bytes.is_empty() {
        b.new = text.split(|&c| c == b'\n').map(|l| Builder::side(&mut b.new_no, l)).collect();
    }
    b.flush(&mut f);
    explain(&mut f, false);
    f
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn show(f: &File) -> Vec<String> {
        let side = |s: &Option<Side>| s.as_ref().map_or("-".into(), |s| format!("{}:{}", s.no, s.text));
        let row = |r: &Row| match r {
            Row::Skip => "~".into(),
            Row::Same(a, b) => format!("{}={} {}", a.no, b.no, b.text),
            Row::Changed(a, b) => format!("{} > {}", side(a), side(b)),
        };
        f.rows.iter().map(row).collect()
    }

    #[test]
    fn puts_lines_side_by_side() {
        let out = b":100644 100644 1 2 M\0a b.txt\0:100644 000000 1 0 D\0gone\0:100644 100644 1 1 R100\0old\0new\0\0\
            diff --git a/a b.txt b/a b.txt\nindex 1..2 100644\n--- a/a b.txt\t\n+++ b/a b.txt\t\n\
            @@ -3,4 +3,5 @@ fn x\n same\n-one\n-- two\n+ONE\n+++ two\n+three\n end\n@@ -20 +21 @@\n-x\r\n+y\r\n\\ No newline at end of file\n\
            diff --git a/gone b/gone\ndeleted file mode 100644\n--- a/gone\n+++ /dev/null\n@@ -1 +0,0 @@\n-diff --git a/new b/new\n\
            diff --git a/old b/new\nsimilarity index 100%\n";
        let v = parse(out, false);
        assert_eq!(show(&v[0]), ["~", "3=3 same", "4:one > 4:ONE", "5:- two > 5:++ two", "- > 6:three", "6=7 end", "~", "20:x > 21:y"]);
        assert_eq!((v[0].kind, v[0].added, v[0].removed), (Kind::Changed, 4, 3));
        assert_eq!((v[1].kind, show(&v[1])), (Kind::Deleted, vec!["1:diff --git a/new b/new > -".to_string()]));
        assert_eq!((v[2].kind, v[2].old.as_str(), v[2].path.as_str()), (Kind::Renamed, "old", "new"));
        assert!(v[2].rows.is_empty() && !v[2].note.is_empty());
        assert_eq!(v.len(), 3);
    }

    #[test]
    fn lists_a_conflict_once_and_skips_what_is_the_same() {
        let out = b":000000 000000 0 0 U\0f\0:100644 100644 1 0 M\0f\0:100644 100644 1 0 M\0touched\0\0\
            * Unmerged path f\ndiff --git a/f b/f\n@@ -1 +1 @@\n-a\n+<<<<<<<\n";
        let v = parse(out, false);
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].kind, show(&v[0])), (Kind::Conflict, vec!["1:a > 1:<<<<<<<".to_string()]));
        assert_eq!(parse(b"", false), []);
    }

    #[test]
    fn says_so_when_cut_short() {
        let out = b":100644 100644 1 2 M\0a\0:100644 100644 1 2 M\0b\0\0diff --git a/a b/a\n@@ -1,9 +1,9 @@\n-x\n-hal";
        let v = parse(out, true);
        assert_eq!(show(&v[0]), ["1:x > -"]);
        assert!(v.iter().all(|f| !f.note.is_empty()));
    }

    #[test]
    fn marks_what_differs_in_a_line() {
        let cut = |a: &str, b: &str| {
            let (x, y) = marks(a, b);
            (a[x].to_string(), b[y].to_string())
        };
        assert_eq!(cut("let 이름 = 1;", "let 이름 = 20;"), ("1".into(), "20".into()));
        assert_eq!(cut("aaa", "aaaa"), ("".into(), "a".into()));
        assert_eq!(cut("가나다라", "가나마라"), ("다".into(), "마".into()));
        assert_eq!(cut("same", "same"), ("".into(), "".into()));
        assert_eq!(cut("completely;", "different;"), ("".into(), "".into()), "nearly nothing in common");
    }

    #[test]
    fn shows_tabs_and_control_characters() {
        assert_eq!(line(b"\ta\tb\x1b[0m\r"), "    a   b·[0m");
        assert_eq!(line("한글".as_bytes()), "한글");
        assert_eq!(line(&vec![b'x'; MAX_LINE + 5]).chars().count(), MAX_LINE + 1);
    }

    #[test]
    fn notices_when_only_line_breaks_changed() {
        let v = parse(b":100644 100644 1 2 M\0a\0\0diff --git a/a b/a\n@@ -1 +1 @@\n-x\r\n+x\n", false);
        assert!(v[0].note.contains("줄바꿈"));
    }

    #[test]
    fn finds_git_and_svn() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
        let top = std::env::temp_dir().join(format!("bashtab-roots-{}", now.as_nanos()));
        let (both, inner) = (top.join("both"), top.join(r"both\inner"));
        std::fs::create_dir_all(both.join(".svn")).unwrap();
        std::fs::create_dir_all(both.join(".git")).unwrap();
        std::fs::create_dir_all(inner.join(".svn")).unwrap();
        assert_eq!(roots(&both), [(Vcs::Git, both.clone()), (Vcs::Svn, both.clone())]);
        assert_eq!(roots(&inner), [(Vcs::Svn, inner.clone()), (Vcs::Git, both.clone())]);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// With a real git: BASHTAB_TEST_GIT=…\git.exe
    #[test]
    fn reads_a_repository() {
        let Some(git) = std::env::var_os("BASHTAB_TEST_GIT").map(PathBuf::from) else { return };
        let env: Env = std::env::vars().collect();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
        let dir = std::env::temp_dir().join(format!("bashtab-diff-{}", now.as_nanos()));
        std::fs::create_dir_all(dir.join("안쪽")).unwrap();
        let d = dir.to_string_lossy().into_owned();
        assert!(read(&git, &env, &d).unwrap_err().contains("관리하는 폴더가 아니"));
        let g = |args: &[&str]| run(&git, &env, &d, args).unwrap();
        g(&["init", "-q"]);
        for (k, v) in [("user.name", "t"), ("user.email", "t@example.com"), ("core.autocrlf", "false")] {
            g(&["config", k, v]);
        }
        let put = |name: &str, text: &[u8]| std::fs::write(dir.join(name), text).unwrap();
        put("한 글.txt", b"1\n2\n3\n");
        put("gone", b"x\n");
        put("same", b"x\n");
        g(&["add", "gone"]);
        let names = |d: &Diff| d.files.iter().map(|f| (f.path.clone(), f.kind)).collect::<Vec<_>>();
        let first = read(&git, &env, &d).unwrap();
        assert!(first.files.len() == 3 && first.files.iter().all(|f| f.kind == Kind::New && f.added > 0));
        g(&["add", "."]);
        g(&["commit", "-qm", "a"]);
        let inside = dir.join("안쪽").to_string_lossy().into_owned();
        assert_eq!(names(&read(&git, &env, &inside).unwrap()), []);
        put("한 글.txt", b"1\ntwo\n3\n");
        put("안쪽\\new.txt", "새것\n".as_bytes());
        put("staged", b"s\n");
        std::fs::create_dir_all(dir.join(".svn")).unwrap();
        put(r".svn\wc.db", b"x"); // the folder is one of svn too
        put("bin", b"\0\x01");
        g(&["add", "staged"]);
        std::fs::remove_file(dir.join("gone")).unwrap();
        let now = read(&git, &env, &inside).unwrap();
        let want = [("bin", Kind::New), ("gone", Kind::Deleted), ("staged", Kind::New), ("안쪽/new.txt", Kind::New), ("한 글.txt", Kind::Changed)];
        assert_eq!(names(&now), want.map(|(n, k)| (n.to_string(), k)));
        assert_eq!(show(&now.files[4]), ["1=1 1", "2:2 > 2:two", "3=3 3"]);
        std::fs::remove_dir_all(dir.join(".svn")).unwrap();
        g(&["add", "."]);
        g(&["commit", "-qm", "둘째 커밋\n\n자세한 설명"]);
        let commits = log(&git, &env, &inside, 10).unwrap();
        assert_eq!(commits.iter().map(Commit::title).collect::<Vec<_>>(), ["둘째 커밋", "a"]);
        assert!(commits[0].message.ends_with("자세한 설명") && commits[0].author == "t" && commits[0].date.len() == 16);
        let old = commit(&git, &env, &inside, &commits[0].id).unwrap();
        assert_eq!((old.files.len(), show(old.files.iter().find(|f| f.path == "한 글.txt").unwrap())), (5, show(&now.files[4])));
        assert_eq!(names(&commit(&git, &env, &d, &commits[1].id).unwrap()).len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
