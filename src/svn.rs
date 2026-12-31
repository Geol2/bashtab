//! Changes and commits of a Subversion working copy, read with svn.exe.

use std::path::{Path, PathBuf};

use crate::diff::*;
use crate::folders::folder_name;

/// A new folder with more files than this is one entry.
const MAX_IN_FOLDER: usize = 200;

/// svn.exe on the PATH in `env`, or where the usual installers put it.
pub(crate) fn find(env: &Env) -> Result<PathBuf, String> {
    let get = |name: &str| env.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map_or("", |(_, v)| v);
    let programs = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"].map(get);
    let usual = programs.into_iter().filter(|p| !p.is_empty()).flat_map(|p| {
        [r"TortoiseSVN\bin", r"SlikSvn\bin", r"VisualSVN\bin", r"VisualSVN Server\bin"].map(|d| Path::new(p).join(d))
    });
    std::env::split_paths(get("PATH"))
        .chain(usual)
        .filter(|d| d.is_absolute()) // never one in the current directory
        .map(|d| d.join("svn.exe"))
        .find(|p| p.is_file())
        .ok_or_else(|| {
            "svn 프로그램(svn.exe)을 찾지 못했어요.\nTortoiseSVN 설치 파일을 다시 실행해 Modify를 누르고 \
             'command line client tools'를 켜면 쓸 수 있어요"
                .into()
        })
}

fn run(svn: &Path, env: &Env, root: &Path, args: &[&str]) -> Result<(Vec<u8>, bool), String> {
    start(svn, env, root, &[&["--non-interactive"], args].concat()).map_err(|e| failure(&e))
}

/// svn's messages are translated; its error numbers are not.
fn failure(err: &str) -> String {
    let has = |codes: &[&str]| codes.iter().any(|c| err.contains(c));
    if has(&["E155036"]) {
        "이 폴더는 옛날 svn으로 받은 폴더라서 먼저 svn upgrade가 필요해요".into()
    } else if has(&["E155021"]) {
        "이 폴더는 더 새로운 svn으로 받은 폴더예요. svn 프로그램을 업데이트해 주세요".into()
    } else if has(&["E170001", "E215004"]) {
        "svn 서버에 로그인해야 볼 수 있어요. 터미널에서 svn log -l 1을 실행해 로그인한 뒤 '새로 고침'을 눌러 주세요".into()
    } else if has(&["E230001"]) {
        "svn 서버의 인증서를 확인하지 못했어요. 터미널에서 svn log -l 1을 실행해 확인한 뒤 '새로 고침'을 눌러 주세요".into()
    } else if has(&["E170013", "E731001", "E730060", "E730061", "E000111"]) {
        "svn 서버에 연결하지 못했어요. 회사 밖이라면 VPN이 켜져 있는지 확인해 주세요".into()
    } else {
        other_failure(err)
    }
}

/// Everything not committed yet. Doesn't ask the server.
pub(crate) fn read(svn: &Path, env: &Env, root: &Path) -> Result<Diff, String> {
    let svn = |args: &[&str]| run(svn, env, root, args);
    let status = String::from_utf8_lossy(&svn(&["status", "--xml", "--ignore-externals"])?.0).into_owned();
    // --internal-diff: no program named in the user's settings
    let (out, cut) = svn(&["diff", "--internal-diff"])?;
    let root_name = root.to_string_lossy();
    let (listed, new) = changes(&status, root);
    let mut files = files(&out, cut, listed);
    let mut budget = MAX_BYTES;
    for name in new {
        add_new(root, &name, &mut budget, &mut files);
    }
    files.sort_by_cached_key(|f| f.path.to_lowercase());
    let more = files.len().saturating_sub(MAX_FILES);
    files.truncate(MAX_FILES);
    let info = svn(&["info", "--xml"]).map(|i| String::from_utf8_lossy(&i.0).into_owned()).unwrap_or_default();
    let branch = inside(&info, "relative-url").map(|u| unescape_url(u.trim_start_matches("^/"))).unwrap_or_default();
    Ok(Diff { root: root_name.into(), branch, files, more })
}

/// The last commits on the server, also those not received yet.
pub(crate) fn log(svn: &Path, env: &Env, root: &Path, limit: usize) -> Result<Vec<Commit>, String> {
    let (out, _) = run(svn, env, root, &["log", "--xml", "-r", "HEAD:1", "-l", &limit.to_string()])?;
    Ok(commits(&String::from_utf8_lossy(&out)))
}

pub(crate) fn commit(svn: &Path, env: &Env, root: &Path, id: &str) -> Result<Diff, String> {
    let (out, cut) = run(svn, env, root, &["diff", "--internal-diff", "-c", id])?;
    let mut files = files(&out, cut, Vec::new());
    let more = files.len().saturating_sub(MAX_FILES);
    files.truncate(MAX_FILES);
    Ok(Diff { root: root.to_string_lossy().into(), branch: String::new(), files, more })
}

/// "&lt;" and the like back into letters.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.find(';').unwrap_or(0);
        let c = match rest.get(1..end).unwrap_or("") {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            n => match n.strip_prefix("#x") {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => n.strip_prefix('#').and_then(|n| n.parse().ok()),
            }
            .and_then(char::from_u32),
        };
        out.push(c.unwrap_or('&'));
        rest = &rest[if c.is_some() { end + 1 } else { 1 }..];
    }
    out + rest
}

fn unescape_url(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Text between <tag …> and </tag>.
fn inside(xml: &str, tag: &str) -> Option<String> {
    let from = xml.find(&format!("<{tag}>"))? + tag.len() + 2;
    let to = from + xml[from..].find(&format!("</{tag}>"))?;
    Some(unescape(&xml[from..to]))
}

/// Value of `name="…"` in what follows "<tag".
fn attribute(xml: &str, tag: &str, name: &str) -> Option<String> {
    let from = xml.find(&format!("<{tag}"))?;
    let tag = &xml[from..from + xml[from..].find('>')?];
    let from = tag.find(&format!("{name}=\"")).filter(|&i| tag[..i].ends_with(char::is_whitespace))? + name.len() + 2;
    Some(unescape(&tag[from..from + tag[from..].find('"')?]))
}

fn parts<'a>(xml: &'a str, tag: &str) -> impl Iterator<Item = &'a str> {
    let end = format!("</{tag}>");
    let open = format!("<{tag}");
    xml.split(&end).collect::<Vec<_>>().into_iter().filter_map(move |p| p.rfind(&open).map(|i| &p[i..]))
}

/// Output of `svn status --xml`: what svn knows is changed, and the names of
/// what it doesn't know.
fn changes(xml: &str, root: &Path) -> (Vec<File>, Vec<String>) {
    let (mut known, mut new) = (Vec::new(), Vec::new());
    for e in parts(xml, "entry") {
        let Some(path) = attribute(e, "entry", "path").map(|p| p.replace('\\', "/")) else { continue };
        let of = |name| attribute(e, "wc-status", name).unwrap_or_default();
        let props = matches!(of("props").as_str(), "modified" | "conflicted");
        let kind = match of("item").as_str() {
            "unversioned" => {
                if folder_name(&path) != ".git" {
                    new.push(path);
                }
                continue;
            }
            _ if of("tree-conflicted") == "true" => Kind::Conflict,
            "conflicted" => Kind::Conflict,
            "added" if !of("moved-from").is_empty() => Kind::Renamed,
            // git has no new folders, only files in them
            "added" if root.join(&path).is_dir() && !props => continue,
            "added" => Kind::New,
            "deleted" if !of("moved-to").is_empty() => continue,
            "deleted" | "missing" => Kind::Deleted,
            "modified" | "replaced" => Kind::Changed,
            "normal" if props => Kind::Changed,
            _ => continue,
        };
        let old = Some(of("moved-from")).filter(|m| !m.is_empty()).map_or(path.clone(), |m| m.replace('\\', "/"));
        let mut f = File::new(kind, &path, &old);
        if of("item") == "missing" {
            f.note = "폴더에서 지워졌지만 svn에는 아직 지운다고 알리지 않았어요 (svn delete)".into();
        } else if root.join(&path).is_dir() {
            f.note = "폴더의 svn 속성이 바뀌었어요".into();
        }
        known.push(f);
    }
    (known, new)
}

/// Fill `files` from the output of `svn diff`, and add those only it names.
fn files(out: &[u8], cut: bool, mut files: Vec<File>) -> Vec<File> {
    let known = files.len();
    // the old places of moved files are shown with the new ones
    let moved: Vec<String> = files.iter().filter(|f| f.kind == Kind::Renamed).map(|f| f.old.clone()).collect();
    patch(out, cut, &mut files, |l, _, files| {
        let name = decode(l.strip_prefix(b"Index: ")?.trim_ascii_end());
        if let Some(i) = files.iter().position(|f| f.path == name) {
            return Some(Some(i));
        }
        if moved.iter().any(|m| name == *m || name.strip_prefix(m.as_str()).is_some_and(|r| r.starts_with('/'))) {
            return Some(None);
        }
        files.push(File::new(Kind::Changed, &name, &name));
        Some(Some(files.len() - 1))
    });
    for (i, f) in files.iter_mut().enumerate() {
        let all = |new: bool| !f.rows.is_empty() && f.rows.iter().all(|r| matches!(r, Row::Changed(a, b) if if new { a.is_none() } else { b.is_none() }));
        if i >= known {
            f.kind = if all(true) { Kind::New } else if all(false) { Kind::Deleted } else { Kind::Changed };
        }
        explain(f, cut);
    }
    // a deleted folder is listed too, but only its files are in the output
    files.retain(|f| f.seen || cut || f.kind != Kind::Deleted || !f.note.starts_with("빈 파일"));
    files
}

/// A file svn doesn't know, or every file in a folder it doesn't know.
fn add_new(root: &Path, name: &str, budget: &mut usize, files: &mut Vec<File>) {
    if !root.join(name).is_dir() {
        files.push(new_file(&root.to_string_lossy(), name, budget));
        return;
    }
    let mut found = Vec::new();
    if walk(root, name, &mut found) {
        files.extend(found.iter().map(|n| new_file(&root.to_string_lossy(), n, budget)));
    } else {
        let mut f = File::new(Kind::New, name, name);
        f.note = format!("파일이 {MAX_IN_FOLDER}개가 넘는 새 폴더라서 줄여서 보여 드려요");
        files.push(f);
    }
}

/// The files in `name`; false if there are too many.
fn walk(root: &Path, name: &str, found: &mut Vec<String>) -> bool {
    let Ok(dir) = std::fs::read_dir(root.join(name)) else { return true };
    for e in dir.flatten() {
        let name = format!("{name}/{}", e.file_name().to_string_lossy());
        if folder_name(&name) == ".git" {
            continue;
        }
        // a link to a folder is not one here: it could lead back up
        match e.file_type() {
            Ok(t) if t.is_dir() && (root.join(&name).join(".svn").exists() || root.join(&name).join(".git").exists()) => found.push(name + "/"),
            Ok(t) if t.is_dir() => {
                if !walk(root, &name, found) {
                    return false;
                }
            }
            _ => found.push(name),
        }
        if found.len() > MAX_IN_FOLDER {
            return false;
        }
    }
    true
}

/// Output of `svn log --xml`.
fn commits(xml: &str) -> Vec<Commit> {
    let one = |e: &str| {
        Some(Commit {
            id: attribute(e, "logentry", "revision")?,
            author: inside(e, "author").unwrap_or_default(),
            date: inside(e, "date").map(|d| local_time(&d)).unwrap_or_default(),
            message: inside(e, "msg").unwrap_or_default().trim().to_string(),
        })
    };
    parts(xml, "logentry").filter_map(one).collect()
}

/// "2026-12-31T02:13:50.886987Z" as "2026-12-31 11:13" where the user is.
fn local_time(utc: &str) -> String {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
    let Some(minutes) = to_minutes(utc) else { return utc.to_string() };
    const EPOCH: i64 = 134_774 * 24 * 60; // from 1601, where Windows starts, to 1970
    let ticks = (minutes + EPOCH) as u64 * 600_000_000;
    let from = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut to = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    if unsafe { FileTimeToLocalFileTime(&from, &mut to) } == 0 {
        return utc.to_string();
    }
    let ticks = (to.dwHighDateTime as u64) << 32 | to.dwLowDateTime as u64;
    from_minutes((ticks / 600_000_000) as i64 - EPOCH)
}

/// Minutes since 1970.
fn to_minutes(utc: &str) -> Option<i64> {
    let n = |from: usize, to: usize| utc.get(from..to)?.parse::<i64>().ok();
    let (y, m, d, h, min) = (n(0, 4)?, n(5, 7)?, n(8, 10)?, n(11, 13)?, n(14, 16)?);
    if y < 1970 {
        return None;
    }
    // years that start in March, so the leap day comes last
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (m * 153 + 2) / 5 + d - 1 - 719_468;
    Some((days * 24 + h) * 60 + min)
}

fn from_minutes(minutes: i64) -> String {
    let (days, rest) = (minutes.div_euclid(1440) + 719_468, minutes.rem_euclid(1440));
    let era = days.div_euclid(146_097);
    let day = days.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let m = (5 * day + 2) / 153;
    let d = day - (153 * m + 2) / 5 + 1;
    let (y, m) = if m < 10 { (era * 400 + year, m + 3) } else { (era * 400 + year + 1, m - 9) };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", rest / 60, rest % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::tests::show;

    #[test]
    fn reads_the_list_of_changes() {
        let xml = "<status><target path=\".\">\n<entry\n   path=\"a &amp; b\\가.txt\">\n<wc-status\n   props=\"none\"\n   item=\"modified\">\n<commit revision=\"1\"></commit></wc-status>\n</entry>\n\
            <entry path=\"old\"><wc-status item=\"deleted\" moved-to=\"new\" props=\"none\"></wc-status></entry>\
            <entry path=\"new\"><wc-status moved-from=\"old\" item=\"added\" props=\"none\"></wc-status></entry>\
            <entry path=\"p\"><wc-status item=\"normal\" props=\"modified\"></wc-status></entry>\
            <entry path=\"x\"><wc-status item=\"external\" props=\"none\"></wc-status></entry>\
            </target><changelist name=\"c\"><entry path=\"?\"><wc-status item=\"unversioned\" props=\"none\"></wc-status></entry></changelist></status>";
        let (known, new) = changes(xml, Path::new(r"Z:\nowhere"));
        let got: Vec<_> = known.iter().map(|f| (f.path.as_str(), f.old.as_str(), f.kind)).collect();
        assert_eq!(got, [("a & b/가.txt", "a & b/가.txt", Kind::Changed), ("new", "old", Kind::Renamed), ("p", "p", Kind::Changed)]);
        assert_eq!(new, ["?"]);
    }

    #[test]
    fn puts_the_lines_with_their_files() {
        let known = vec![File::new(Kind::Changed, "가 나", "가 나"), File::new(Kind::Deleted, "dir", "dir"), File::new(Kind::Renamed, "to", "from")];
        let out = "Index: dir/z\r\n=====\r\n--- dir/z\t(revision 1)\r\n+++ dir/z\t(nonexistent)\r\n@@ -1 +0,0 @@\r\n-Index: q\n\
            Index: from\r\n=====\r\n@@ -1 +0,0 @@\r\n-moved\nIndex: to\r\n=====\r\n\
            Index: 가 나\r\n=====\r\n@@ -1,2 +1,2 @@\r\n a\r\n-b\r\n+c\r\n\r\nProperty changes on: 가 나\r\n____\r\nAdded: x\r\n## -0,0 +1 ##\r\n+v\r\n\
            Index: pic\r\n=====\r\nCannot display: file marked as a binary type.\r\n";
        let v = files(out.as_bytes(), false, known);
        let got: Vec<_> = v.iter().map(|f| (f.path.as_str(), f.kind, show(f))).collect();
        let want: Vec<(&str, Kind, Vec<String>)> = vec![
            ("가 나", Kind::Changed, vec!["1=1 a".into(), "2:b > 2:c".into()]),
            ("to", Kind::Renamed, vec![]),
            ("dir/z", Kind::Deleted, vec!["1:Index: q > -".into()]),
            ("pic", Kind::Changed, vec![]),
        ];
        assert_eq!(got, want);
        assert_eq!(v[3].note, BINARY);
    }

    #[test]
    fn reads_commits() {
        let xml = "<log>\n<logentry\n   revision=\"12\">\n<author>kim</author>\n<date>2026-12-31T02:13:50.886987Z</date>\n<msg>a &lt;b&gt; &amp;amp;\n둘째 줄</msg>\n</logentry>\n\
            <logentry revision=\"3\"><msg></msg></logentry></log>";
        let v = commits(xml);
        assert_eq!((v[0].id.as_str(), v[0].author.as_str(), v[0].title(), v[0].short(Vcs::Svn)), ("12", "kim", "a <b> &amp;", "r12".into()));
        assert_eq!((v[1].id.as_str(), v[1].title()), ("3", "(메시지 없음)"));
        assert_eq!(v[0].date.len(), 16);
    }

    #[test]
    fn keeps_time() {
        for t in ["1970-01-01 00:00", "2000-02-29 23:59", "2026-12-31 02:13", "2027-01-01 00:00", "2100-03-01 12:00"] {
            assert_eq!(from_minutes(to_minutes(t).unwrap()), t);
        }
        assert_eq!(to_minutes("2026-12-31T02:13:50Z"), Some(29_978_053));
        assert_eq!(local_time("nonsense"), "nonsense");
    }

    #[test]
    fn unescapes() {
        assert_eq!(unescape("a&#13;&#x41;&lt;&none;&"), "a\rA<&none;&");
        assert_eq!(unescape_url("trunk/%EA%B0%80%20b%"), "trunk/가 b%");
    }

    #[test]
    fn explains_what_to_do() {
        assert!(failure("svn: E170013: Unable to connect").contains("VPN"));
        assert!(failure("svn: E215004: …").contains("로그인"));
        assert!(failure("svn: E999999: what").contains("what"));
    }

    /// With a real svn: BASHTAB_TEST_SVN=folder with svn.exe and svnadmin.exe
    #[test]
    fn reads_a_working_copy() {
        let Some(bin) = std::env::var_os("BASHTAB_TEST_SVN").map(PathBuf::from) else { return };
        let env: Env = std::env::vars().collect();
        let svn = bin.join("svn.exe");
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
        let dir = std::env::temp_dir().join(format!("bashtab-svn-{}", now.as_nanos()));
        let wc = dir.join("wc");
        std::fs::create_dir_all(&dir).unwrap();
        start(&bin.join("svnadmin.exe"), &env, &dir, &["create", "repo"]).unwrap();
        let url = format!("file:///{}/repo", dir.to_string_lossy().replace('\\', "/"));
        let s = |at: &Path, args: &[&str]| run(&svn, &env, at, args).unwrap();
        s(&dir, &["checkout", "-q", &url, "wc"]);
        let put = |name: &str, text: &str| std::fs::write(wc.join(name), text).unwrap();
        std::fs::create_dir_all(wc.join("sub")).unwrap();
        put("code.txt", "1\n2\n3\n");
        put("gone", "x\n");
        put("missing", "x\n");
        put("from", "m\n");
        put(r"sub\z", "z\n");
        s(&wc, &["add", "-q", "--force", "."]);
        s(&wc, &["commit", "-q", "-m", "first <1>"]);
        s(&wc, &["update", "-q"]);
        put("code.txt", "1\ntwo\n3\n");
        put("added", "a\n");
        s(&wc, &["add", "-q", "added"]);
        s(&wc, &["rm", "-q", "gone", "sub"]);
        s(&wc, &["mv", "-q", "from", "to"]);
        std::fs::remove_file(wc.join("missing")).unwrap();
        std::fs::create_dir_all(wc.join("새 폴더")).unwrap();
        put(r"새 폴더\n.txt", "새것\n");
        std::fs::create_dir_all(wc.join(".git")).unwrap();
        put(r".git\HEAD", "x\n"); // the folder is one of git too
        let names = |d: &Diff| d.files.iter().map(|f| (f.path.clone(), f.kind)).collect::<Vec<_>>();
        let now = read(&svn, &env, &wc).unwrap();
        let want = [("added", Kind::New), ("code.txt", Kind::Changed), ("gone", Kind::Deleted), ("missing", Kind::Deleted), ("sub/z", Kind::Deleted), ("to", Kind::Renamed), ("새 폴더/n.txt", Kind::New)];
        assert_eq!(names(&now), want.map(|(n, k)| (n.to_string(), k)));
        assert_eq!(show(&now.files[1]), ["1=1 1", "2:2 > 2:two", "3=3 3"]);
        s(&wc, &["commit", "-q", "-m", "second", "code.txt"]);
        let log = log(&svn, &env, &wc, 10).unwrap();
        assert_eq!(log.iter().map(|c| (c.id.as_str(), c.title())).collect::<Vec<_>>(), [("2", "second"), ("1", "first <1>")]);
        let old = commit(&svn, &env, &wc, "2").unwrap();
        assert_eq!((names(&old), show(&old.files[0])), (vec![("code.txt".into(), Kind::Changed)], show(&now.files[1])));
        assert_eq!(commit(&svn, &env, &wc, "1").unwrap().files.len(), 5);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
