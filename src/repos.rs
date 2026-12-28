//! Finds the git repositories on this PC for the home tab's list.
//!
//! No git.exe is started: the owner and branch come from the files in `.git`,
//! so a scan of a whole drive stays a matter of listing folders. Everything
//! here runs on a worker thread except reading and writing the cache.

use std::cmp::Ordering;
use std::fs;
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};

use crate::pdf::natural_cmp;

/// How many folders deep a drive is searched.
const MAX_DEPTH: usize = 8;
/// Folders in a drive's root that hold no projects.
const SKIP_IN_ROOT: [&str; 7] =
    ["windows", "program files", "program files (x86)", "programdata", "recovery", "perflogs", "system volume information"];
/// Folders skipped anywhere: large, and what is in them belongs to tools.
const SKIP: [&str; 4] = ["appdata", "node_modules", "__pycache__", "$recycle.bin"];
const DRIVE_FIXED: u32 = 3;
/// Opening such a file (OneDrive, iCloud "online only") would download it:
/// OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS.
const CLOUD_ONLY: u32 = 0x1000 | 0x4_0000 | 0x40_0000;

#[derive(Clone, Debug, PartialEq)]
pub struct Repo {
    pub path: String,
    /// Who the remote belongs to ("Geol2", "gitlab.com/team"); empty when the
    /// repository has no remote. Never the URL: that can hold a token.
    pub owner: String,
    /// Checked-out branch, or a short commit id when detached.
    pub branch: String,
    /// "owner/name" in lower case when the remote is on github.com, else empty.
    pub github: String,
}

/// Every repository on the fixed drives, arranged for the list.
pub fn scan(home: &Path) -> Vec<Repo> {
    let mut found = Vec::new();
    for root in fixed_drives() {
        walk(&root, 0, home, &mut found);
    }
    arrange(&mut found);
    found
}

fn fixed_drives() -> Vec<PathBuf> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| format!("{}:\\", (b'A' + i) as char))
        .filter(|d| {
            let w: Vec<u16> = d.encode_utf16().chain([0]).collect();
            unsafe { GetDriveTypeW(w.as_ptr()) == DRIVE_FIXED }
        })
        .map(PathBuf::from)
        .collect()
}

fn walk(dir: &Path, depth: usize, home: &Path, found: &mut Vec<Repo>) {
    if let Some(repo) = read_repo(dir) {
        found.push(repo);
        // What lies inside a repository is its submodules and vendored code.
        // The user's own folder (dotfiles kept in git) is the exception.
        if !home.starts_with(dir) {
            return;
        }
    }
    if depth == MAX_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        // is_dir() is false for symlinks and junctions, so there are no loops
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_lowercase();
        if SKIP.contains(&name.as_str()) || (depth == 0 && SKIP_IN_ROOT.contains(&name.as_str())) {
            continue;
        }
        if name.starts_with('.') {
            // Tools keep clones and worktrees in dot folders (.cargo, .rig):
            // take the folder if it is a repository itself (~/.claude), but
            // don't look inside.
            if name != ".git" {
                found.extend(read_repo(&e.path()));
            }
            continue;
        }
        walk(&e.path(), depth + 1, home, found);
    }
}

/// Is `path` on a drive of this PC, not a network or USB drive?
pub fn on_fixed_drive(path: &str) -> bool {
    let b = path.as_bytes();
    let root = [b.first().copied().unwrap_or(0) as u16, b':' as u16, b'\\' as u16, 0];
    b.len() > 1 && b[0].is_ascii_alphabetic() && b[1] == b':' && unsafe { GetDriveTypeW(root.as_ptr()) } == DRIVE_FIXED
}

/// The branch of the repository that `dir` is in, if it is in one.
pub fn branch_at(dir: &Path) -> Option<String> {
    let git = dir.ancestors().find_map(git_dir)?;
    let branch = one_line(&branch_of(&small_file(&git.join("HEAD"))?));
    (!branch.is_empty()).then_some(branch)
}

/// Where the data of the repository checked out in `dir` is.
fn git_dir(dir: &Path) -> Option<PathBuf> {
    let dot = dir.join(".git");
    let meta = fs::metadata(&dot).ok()?;
    // a linked worktree or submodule has a file that says where the data is
    let git = if meta.is_dir() { dot } else { dir.join(small_file(&dot)?.trim().strip_prefix("gitdir:")?.trim()) };
    fs::metadata(git.join("HEAD")).ok()?; // a leftover, empty .git is not a repository
    Some(git)
}

/// The repository checked out in `dir`, if there is one.
fn read_repo(dir: &Path) -> Option<Repo> {
    let git = git_dir(dir)?;
    let common = small_file(&git.join("commondir")).map_or(git.clone(), |c| git.join(c.trim()));
    let url = small_file(&common.join("config")).and_then(|c| remote_url(&c));
    let owner = url.as_deref().map(owner_of).unwrap_or_default();
    Some(Repo {
        path: dir.to_string_lossy().into_owned(),
        owner: one_line(&owner),
        github: url.as_deref().and_then(github_name).unwrap_or_default(),
        branch: one_line(&small_file(&git.join("HEAD")).map(|h| branch_of(&h)).unwrap_or_default()),
    })
}

/// Text of a small file; None if it can't be read or isn't on this disk.
fn small_file(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.file_attributes() & CLOUD_ONLY != 0 {
        return None;
    }
    let mut buf = Vec::new();
    fs::File::open(path).ok()?.take(256 * 1024).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Tabs and line breaks would break the cache's format.
fn one_line(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

fn branch_of(head: &str) -> String {
    let head = head.trim();
    match head.strip_prefix("ref:") {
        Some(r) => r.trim().trim_start_matches("refs/heads/").to_string(),
        None => head.chars().take(7).collect(),
    }
}

/// URL of `origin` in a git config, or else of the first remote.
fn remote_url(config: &str) -> Option<String> {
    let mut remote: Option<&str> = None;
    let mut first = None;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            remote = line.strip_prefix("[remote \"").and_then(|l| l.split('"').next());
        } else if let (Some(name), Some((key, value))) = (remote, line.split_once('=')) {
            if key.trim().eq_ignore_ascii_case("url") {
                let url = value.trim().trim_matches('"').to_string();
                if name == "origin" {
                    return Some(url);
                }
                first.get_or_insert(url);
            }
        }
    }
    first
}

/// "owner/name" in lower case for a repository on github.com.
fn github_name(url: &str) -> Option<String> {
    let (_, path) = host_and_path(url).filter(|(h, _)| h == "github.com")?;
    let path = path.trim_matches('/').to_lowercase();
    let name = path.strip_suffix(".git").unwrap_or(&path);
    crate::github::is_full_name(name).then(|| name.to_string())
}

/// Host (lower case, without user or port) and path of a remote URL; None
/// for a folder.
fn host_and_path(url: &str) -> Option<(String, &str)> {
    let b = url.as_bytes();
    let (authority, path) = if let Some((scheme, rest)) = url.split_once("://") {
        if scheme.eq_ignore_ascii_case("file") {
            return None;
        }
        rest.split_once('/').unwrap_or((rest, ""))
    } else if url.starts_with(['/', '\\', '.']) || (b.len() > 1 && b[1] == b':') {
        return None;
    } else {
        url.split_once(':')? // git@host:owner/repo.git
    };
    let host = authority.rsplit('@').next().unwrap_or("").split(':').next().unwrap_or("").to_lowercase();
    Some((host, path))
}

/// "Geol2" for GitHub, "host/owner" elsewhere. Leaves out user names,
/// passwords and tokens, which a URL can carry before the '@'.
fn owner_of(url: &str) -> String {
    let Some((host, path)) = host_and_path(url) else { return "이 PC의 다른 폴더".into() };
    let owner = path.trim_matches('/').rsplit_once('/').map_or("", |(o, _)| o);
    match (host.as_str(), owner) {
        ("github.com", o) if !o.is_empty() => o.to_string(),
        (h, "") => h.to_string(),
        (h, o) => format!("{h}/{o}"),
    }
}

/// Folder name shown for a repository.
pub fn name(path: &str) -> &str {
    path.rsplit('\\').find(|s| !s.is_empty()).unwrap_or(path)
}

/// Group by owner, the one with the most repositories first and those without
/// a remote last; by name within a group.
fn arrange(repos: &mut [Repo]) {
    let mut count = std::collections::HashMap::new();
    for r in repos.iter() {
        *count.entry(r.owner.to_lowercase()).or_insert(0usize) += 1;
    }
    repos.sort_by(|a, b| {
        let (x, y) = (a.owner.to_lowercase(), b.owner.to_lowercase());
        x.is_empty()
            .cmp(&y.is_empty())
            .then_with(|| count[&y].cmp(&count[&x]))
            .then_with(|| x.cmp(&y))
            .then_with(|| match natural_cmp(name(&a.path), name(&b.path)) {
                Ordering::Equal => a.path.cmp(&b.path),
                o => o,
            })
    });
}

/// The arranged list cut into its groups.
pub fn groups(repos: &[Repo]) -> impl Iterator<Item = &[Repo]> {
    repos.chunk_by(|a, b| a.owner.to_lowercase() == b.owner.to_lowercase())
}

// ---- cache: one "path <tab> owner <tab> branch <tab> github" per line ---

pub fn load(file: &Path) -> Vec<Repo> {
    parse(&fs::read_to_string(file).unwrap_or_default())
}

pub fn save(file: &Path, repos: &[Repo]) {
    let _ = fs::write(file, format(repos));
}

fn format(repos: &[Repo]) -> String {
    repos.iter().map(|r| format!("{}\t{}\t{}\t{}\n", r.path, r.owner, r.branch, r.github)).collect()
}

fn parse(text: &str) -> Vec<Repo> {
    let mut repos: Vec<Repo> = text
        .lines()
        .filter_map(|l| {
            let mut f = l.split('\t').map(String::from);
            Some(Repo {
                path: f.next().filter(|p| !p.is_empty())?,
                owner: f.next()?,
                branch: f.next()?,
                github: f.next().unwrap_or_default(), // not in files before 0.9.0
            })
        })
        .collect();
    arrange(&mut repos);
    repos
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch folder, removed again when the test passes.
    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bashtab-repos-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(path: PathBuf, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn repo(dir: &Path, url: &str) {
        put(dir.join(".git/HEAD"), "ref: refs/heads/main\n");
        put(dir.join(".git/config"), &format!("[core]\n\tbare = false\n[remote \"origin\"]\n\turl = {url}\n"));
    }

    fn found(root: &Path, home: &Path) -> Vec<String> {
        let mut v = Vec::new();
        walk(root, 1, home, &mut v);
        let mut p: Vec<String> =
            v.iter().map(|r| Path::new(&r.path).strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")).collect();
        p.sort();
        p
    }

    #[test]
    fn tells_the_branch_of_a_folder_inside() {
        let d = scratch("branch");
        repo(&d.join("app"), "git@github.com:Geol2/app.git");
        put(d.join("app/src/deep/x.txt"), "");
        put(d.join("linked/.git"), "gitdir: ../app/.git/worktrees/linked\n");
        put(d.join("app/.git/worktrees/linked/HEAD"), "ref: refs/heads/feature/login\n");
        assert_eq!(branch_at(&d.join("app")).as_deref(), Some("main"));
        assert_eq!(branch_at(&d.join("app/src/deep")).as_deref(), Some("main"));
        assert_eq!(branch_at(&d.join("linked")).as_deref(), Some("feature/login"));
        put(d.join("app/.git/HEAD"), "0123456789abcdef\n");
        assert_eq!(branch_at(&d.join("app")).as_deref(), Some("0123456"), "no branch, a commit");
        assert!(!on_fixed_drive(r"\\server\share\app") && !on_fixed_drive(""));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn names_the_owner_and_never_the_credentials() {
        for (url, owner) in [
            ("git@github.com:Geol2/bashtab.git", "Geol2"),
            ("https://github.com/Geol2/bashtab", "Geol2"),
            ("https://GitHub.com/Geol2/bashtab.git/", "Geol2"),
            // Made up, and split so that secret scanners do not take it for a real one.
            (concat!("https://me:", "ghp_secret", "@github.com/Geol2/x.git"), "Geol2"),
            ("https://ghp_secret@gitlab.com/team/sub/x.git", "gitlab.com/team/sub"),
            ("ssh://git@git.corp.kr:2222/dev/x.git", "git.corp.kr/dev"),
            ("https://user:p@ss@host.kr/x.git", "host.kr"),
            (r"D:\repos\x.git", "이 PC의 다른 폴더"),
            ("../x", "이 PC의 다른 폴더"),
            ("file:///D:/repos/x", "이 PC의 다른 폴더"),
        ] {
            assert_eq!(owner_of(url), owner, "{url}");
        }
    }

    #[test]
    fn names_the_repository_on_github() {
        for (url, name) in [
            ("git@github.com:Geol2/Bash.tab.git", Some("geol2/bash.tab")),
            ("https://github.com/Geol2/.claude/", Some("geol2/.claude")),
            ("https://someone@GitHub.com/a/b.git", Some("a/b")),
            ("ssh://git@github.com:22/a/b", Some("a/b")),
            ("https://gitlab.com/a/b.git", None),
            ("https://github.com/a", None),
            ("https://github.com/a/b/c", None),
            (r"D:\repos\x.git", None),
        ] {
            assert_eq!(github_name(url).as_deref(), name, "{url}");
        }
    }

    #[test]
    fn prefers_origin_and_falls_back_to_the_first_remote() {
        let c = "[remote \"up\"]\n\turl = a:b/c\n[remote \"origin\"]\n\tfetch = +x:y\n\tURL = \"d:e/f\"\n[branch \"main\"]\n\turl = no\n";
        assert_eq!(remote_url(c).as_deref(), Some("d:e/f"));
        assert_eq!(remote_url("[remote \"prigin\"]\nurl=a:b/c\n[remote \"z\"]\nurl=q\n").as_deref(), Some("a:b/c"));
        assert_eq!(remote_url("[core]\n\turl = x\n"), None);
    }

    #[test]
    fn reads_the_branch() {
        assert_eq!(branch_of("ref: refs/heads/feature/x\n"), "feature/x");
        assert_eq!(branch_of("0123456789abcdef\n"), "0123456");
        assert_eq!(branch_of(""), "");
    }

    #[test]
    fn finds_projects_but_not_what_tools_keep() {
        let d = scratch("walk");
        let url = "git@github.com:me/x.git";
        for p in ["a", "work/b", ".dotfiles"] {
            repo(&d.join(p), url);
        }
        // inside a repository, a dot folder or a skipped folder
        for p in ["a/vendor/sub", ".tools/clone", "node_modules/pkg", "work/AppData/y"] {
            repo(&d.join(p), url);
        }
        fs::create_dir_all(d.join("leftover/.git")).unwrap();
        repo(&d.join("leftover/inner"), url);
        assert_eq!(found(&d, Path::new(r"Z:\me")), [".dotfiles", "a", "leftover/inner", "work/b"]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn looks_inside_a_home_folder_kept_in_git() {
        let d = scratch("home");
        repo(&d, "git@github.com:me/dotfiles.git");
        repo(&d.join("work/a"), "git@github.com:me/a.git");
        assert_eq!(found(&d, &d), ["", "work/a"]);
        assert_eq!(found(&d, Path::new(r"Z:\me")), [""]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn follows_a_worktree_to_its_repository() {
        let d = scratch("worktree");
        repo(&d.join("main"), "git@github.com:me/x.git");
        let data = d.join("main/.git/worktrees/w");
        put(data.join("HEAD"), "ref: refs/heads/topic\n");
        put(data.join("commondir"), "../..\n");
        put(d.join("w/.git"), &format!("gitdir: {}\n", data.display()));
        let r = read_repo(&d.join("w")).unwrap();
        assert_eq!((r.owner.as_str(), r.branch.as_str()), ("me", "topic"));
        put(d.join("odd/.git"), "nonsense");
        assert_eq!(read_repo(&d.join("odd")), None);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn groups_by_owner_and_survives_the_cache() {
        let r = |path: &str, owner: &str| Repo { path: path.into(), owner: owner.into(), branch: "main".into(), github: "me/x".into() };
        let mut v = vec![r(r"D:\z", ""), r(r"D:\y", ""), r(r"D:\x", ""), r(r"D:\p10", "me"), r(r"D:\q", "Acme"), r(r"D:\p2", "Me")];
        arrange(&mut v);
        let names: Vec<Vec<&str>> = groups(&v).map(|g| g.iter().map(|r| name(&r.path)).collect()).collect();
        assert_eq!(names, [vec!["p2", "p10"], vec!["q"], vec!["x", "y", "z"]], "no remote comes last, however many");
        assert_eq!(parse(&format(&v)), v);
        assert_eq!(parse("D:\\a\tme\tmain\n")[0].github, "", "a file from an older version");
        assert_eq!(parse("\n\tx\ty\nonly-a-path\n"), [], "damaged lines are dropped");
    }

    #[test]
    #[ignore = "scans this PC; run by hand to time it"]
    fn scans_this_pc() {
        let t = std::time::Instant::now();
        let v = scan(Path::new(&std::env::var("USERPROFILE").unwrap()));
        println!("{} repositories in {:?}", v.len(), t.elapsed());
        for g in groups(&v) {
            println!("[{}] {}", g[0].owner, g.len());
            g.iter().for_each(|r| println!("   {} ({})", r.path, r.branch));
        }
    }
}
