//! Asks GitHub for the user's repositories through the GitHub CLI (`gh`).
//!
//! gh keeps the sign-in; bashtab never sees or stores a token. Everything
//! that starts gh runs on a worker thread.

use std::collections::HashMap;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::repos::Repo;

/// How long gh may take; it gets 100 repositories per request.
const TIMEOUT: Duration = Duration::from_secs(60);
/// gh's exit code for "sign in first".
const EXIT_AUTH: i32 = 4;

pub type Env = Vec<(String, String)>;

#[derive(Clone, Debug, PartialEq)]
pub struct Remote {
    pub full: String, // "owner/name"
    pub private: bool,
    pub fork: bool,
    pub archived: bool,
    pub kb: u64,
    pub pushed: String, // "2026-12-24", empty if nothing was ever pushed
}

impl Remote {
    pub fn owner(&self) -> &str {
        self.full.split('/').next().unwrap_or("")
    }
    pub fn name(&self) -> &str {
        self.full.rsplit('/').next().unwrap_or("")
    }
    pub fn key(&self) -> String {
        self.full.to_lowercase()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    NoGh,
    Login,
    Other(String),
}

/// gh.exe on the PATH in `env`.
pub fn find_gh(env: &Env) -> Option<PathBuf> {
    let (_, path) = env.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH"))?;
    std::env::split_paths(path)
        .filter(|d| d.is_absolute()) // never a gh.exe in the current directory
        .map(|d| d.join("gh.exe"))
        .find(|p| p.is_file())
}

/// Every repository the signed-in user owns or works on, arranged.
pub fn list(gh: &Path, env: &Env) -> Result<Vec<Remote>, Fail> {
    let out = api(gh, env, &[
        "--paginate",
        "user/repos?per_page=100&affiliation=owner,collaborator,organization_member",
        "--jq",
        ".[]|[.full_name,.private,.fork,.archived,.size,.pushed_at]|@tsv",
    ])?;
    let mut list = parse(&out);
    arrange(&mut list);
    Ok(list)
}

/// What the repository `full` is called now: GitHub answers for the old name
/// of a renamed one too. None if there is none.
pub fn current_name(gh: &Path, env: &Env, full: &str) -> Option<String> {
    let out = api(gh, env, &[&format!("repos/{full}"), "--jq", ".full_name"]).ok()?;
    Some(out.trim().to_lowercase()).filter(|n| is_full_name(n))
}

fn api(gh: &Path, env: &Env, args: &[&str]) -> Result<String, Fail> {
    let other = |s: &str| Fail::Other(s.to_string());
    let mut child = Command::new(gh)
        .args(["api", "--hostname", "github.com"])
        .args(args)
        .env_clear()
        .envs(env.iter().map(|(k, v)| (k, v)))
        .envs([("GH_PROMPT_DISABLED", "1"), ("GH_NO_UPDATE_NOTIFIER", "1"), ("NO_COLOR", "1")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|_| other("gh를 실행하지 못했어요"))?;
    // read while it runs: it stops when a pipe is full
    let reader = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let out = reader(child.stdout.take().map(|p| Box::new(p) as _));
    let err = reader(child.stderr.take().map(|p| Box::new(p) as _));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() < TIMEOUT => std::thread::sleep(Duration::from_millis(30)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(other("GitHub의 응답이 너무 늦어요"));
            }
        }
    };
    if status.success() {
        return Ok(out.join().unwrap_or_default());
    }
    Err(failure(status.code(), &err.join().unwrap_or_default()))
}

fn failure(code: Option<i32>, err: &str) -> Fail {
    if code == Some(EXIT_AUTH) || err.contains("HTTP 401") {
        return Fail::Login;
    }
    let line = err.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("gh가 오류로 끝났어요");
    Fail::Other(line.chars().filter(|c| !c.is_control()).take(200).collect())
}

/// "owner/name" and nothing else: it ends up in a shell script's word list.
pub fn is_full_name(s: &str) -> bool {
    let part = |p: &str| {
        !p.is_empty()
            && !p.starts_with('-')
            && !matches!(p, "." | "..")
            && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    s.split_once('/').is_some_and(|(o, n)| part(o) && part(n))
}

fn parse(tsv: &str) -> Vec<Remote> {
    let line = |l: &str| {
        let f: Vec<&str> = l.trim_end().split('\t').collect();
        let full = f.first().filter(|n| is_full_name(n))?.to_string();
        let yes = |i: usize| f.get(i) == Some(&"true");
        Some(Remote {
            full,
            private: yes(1),
            fork: yes(2),
            archived: yes(3),
            kb: f.get(4).and_then(|s| s.parse().ok()).unwrap_or(0),
            pushed: f.get(5).map(|d| d.chars().take(10).collect()).unwrap_or_default(),
        })
    };
    tsv.lines().filter_map(line).collect()
}

/// Group by owner, the one with the most repositories first; the most
/// recently pushed first within a group.
fn arrange(list: &mut [Remote]) {
    let mut count = HashMap::new();
    for r in list.iter() {
        *count.entry(r.owner().to_lowercase()).or_insert(0usize) += 1;
    }
    list.sort_by(|a, b| {
        let (x, y) = (a.owner().to_lowercase(), b.owner().to_lowercase());
        count[&y].cmp(&count[&x]).then_with(|| x.cmp(&y)).then_with(|| b.pushed.cmp(&a.pushed)).then_with(|| a.key().cmp(&b.key()))
    });
}

/// The arranged list cut into its groups.
pub fn groups(list: &[Remote]) -> impl Iterator<Item = &[Remote]> {
    list.chunk_by(|a, b| a.owner().eq_ignore_ascii_case(b.owner()))
}

pub fn size_text(kb: u64) -> String {
    match kb {
        0..1024 => "1MB 미만".into(),
        1024..1_048_576 => format!("{}MB", kb / 1024),
        _ => format!("{:.1}GB", kb as f64 / 1_048_576.0),
    }
}

/// Local repositories by the GitHub name they have now, as indexes into
/// `repos`. `renamed` maps old names to new ones.
pub fn on_this_pc(repos: &[Repo], renamed: &HashMap<String, String>) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    for (i, r) in repos.iter().enumerate().filter(|(_, r)| !r.github.is_empty()) {
        map.entry(renamed.get(&r.github).unwrap_or(&r.github).clone()).or_insert(i);
    }
    map
}

/// Names of local repositories that belong to an owner in `list` but are not
/// in it: renamed or deleted since they were cloned.
pub fn unknown_names(repos: &[Repo], list: &[Remote], renamed: &HashMap<String, String>) -> Vec<String> {
    let keys: Vec<String> = list.iter().map(Remote::key).collect();
    let mut names: Vec<String> = Vec::new();
    for g in repos.iter().map(|r| &r.github).filter(|g| is_full_name(g)) {
        let owner = g.split('/').next().unwrap_or("");
        let ours = list.iter().any(|r| r.owner().eq_ignore_ascii_case(owner));
        if ours && !keys.contains(g) && !renamed.contains_key(g) && !names.contains(g) {
            names.push(g.clone());
        }
    }
    names
}

/// The folder most of the local clones are in: the likely place for more.
pub fn usual_folder(repos: &[Repo]) -> Option<PathBuf> {
    let mut count: Vec<(&Path, usize)> = Vec::new();
    for dir in repos.iter().filter(|r| !r.owner.is_empty()).filter_map(|r| Path::new(&r.path).parent()) {
        match count.iter_mut().find(|(d, _)| *d == dir) {
            Some((_, n)) => *n += 1,
            None => count.push((dir, 1)),
        }
    }
    count.iter().rev().max_by_key(|(_, n)| *n).map(|(d, _)| d.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(path: &str, github: &str) -> Repo {
        Repo { path: path.into(), owner: "o".into(), branch: "main".into(), github: github.into() }
    }

    #[test]
    fn reads_and_arranges_ghs_list() {
        let tsv = "team/a\ttrue\tfalse\tfalse\t2048\t2020-01-01T00:00:00Z\r\n\
                   Me/old\tfalse\ttrue\ttrue\t10\t2021-05-06T07:08:09Z\n\
                   Me/empty\tfalse\tfalse\tfalse\t0\t\n\
                   Me/.new\tfalse\tfalse\tfalse\t5\t2026-12-24T00:00:00Z\n\
                   not a repository\n\nx/$(calc)\tfalse\n";
        let mut v = parse(tsv);
        arrange(&mut v);
        let g: Vec<Vec<&str>> = groups(&v).map(|g| g.iter().map(|r| r.name()).collect()).collect();
        assert_eq!(g, [vec![".new", "old", "empty"], vec!["a"]]);
        let old = &v[1];
        assert!(!old.private && old.fork && old.archived);
        assert_eq!((old.kb, old.pushed.as_str(), old.owner()), (10, "2021-05-06", "Me"));
        assert!(v[3].private && !v[3].fork);
    }

    #[test]
    fn takes_only_plain_names() {
        for ok in ["Geol2/.claude", "a/b", "my-org/x_y.z-1"] {
            assert!(is_full_name(ok), "{ok}");
        }
        for bad in ["", "a", "a/", "/b", "a/b/c", "-a/b", "a/-b", "a/..", "a/b c", "a/$x", "a/`x`", "a/*", "a/b;c", "a/한글"] {
            assert!(!is_full_name(bad), "{bad}");
        }
    }

    #[test]
    fn tells_a_missing_sign_in_from_other_errors() {
        assert_eq!(failure(Some(4), "To get started…"), Fail::Login);
        assert_eq!(failure(Some(1), "gh: Bad credentials (HTTP 401)"), Fail::Login);
        assert_eq!(failure(Some(1), "\n dial tcp: refused\nmore"), Fail::Other("dial tcp: refused".into()));
        assert_eq!(failure(None, ""), Fail::Other("gh가 오류로 끝났어요".into()));
    }

    #[test]
    fn matches_local_folders_also_after_a_rename() {
        let repos = [repo(r"D:\w\one", "me/one"), repo(r"D:\w\copy", "me/one"), repo(r"D:\w\was", "me/was"), repo(r"D:\x", "other/x"), repo(r"D:\y", "")];
        let list = parse("Me/One\nMe/Now\n");
        let mut renamed = HashMap::new();
        assert_eq!(unknown_names(&repos, &list, &renamed), ["me/was"], "other owners are not asked about");
        renamed.insert("me/was".into(), "me/now".into());
        assert!(unknown_names(&repos, &list, &renamed).is_empty());
        let here = on_this_pc(&repos, &renamed);
        assert_eq!((here.get("me/one"), here.get("me/now"), here.get("me/was")), (Some(&0), Some(&2), None));
    }

    #[test]
    fn suggests_the_folder_with_most_clones() {
        let v = [repo(r"C:\a\1", ""), repo(r"D:\w\1", ""), repo(r"D:\w\2", ""), repo(r"C:\a\b\1", "")];
        assert_eq!(usual_folder(&v), Some(PathBuf::from(r"D:\w")));
        assert_eq!(usual_folder(&[]), None);
    }

    #[test]
    fn writes_sizes() {
        assert_eq!([size_text(0), size_text(1024), size_text(300_000), size_text(1_600_000)], ["1MB 미만", "1MB", "292MB", "1.5GB"]);
    }

    #[test]
    fn finds_gh_only_on_absolute_path_entries() {
        assert_eq!(find_gh(&vec![("Path".into(), r".;relative;Z:\nowhere".into())]), None);
        assert_eq!(find_gh(&vec![]), None);
    }
}
