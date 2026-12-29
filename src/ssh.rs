//! Servers in ~/.ssh/config: reading them for the list, and adding one.
//!
//! bashtab keeps no server list of its own and never sees a password: ssh
//! reads the same file and asks for passwords in the terminal.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::server_groups;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Host {
    pub alias: String,
    pub host: String, // HostName; empty when the alias is the address
    pub user: String,
    pub port: String,
    pub folder: String, // empty when it is in none
}

impl Host {
    pub fn host(&self) -> &str {
        if self.host.is_empty() { &self.alias } else { &self.host }
    }

    /// "user@address:port", leaving out what the config doesn't say.
    pub fn address(&self) -> String {
        let host = self.host();
        let user = if self.user.is_empty() { String::new() } else { format!("{}@", self.user) };
        let port = if self.port.is_empty() || self.port == "22" { String::new() } else { format!(":{}", self.port) };
        format!("{user}{host}{port}")
    }
}

/// Servers named in `dir`/config and the files it includes, in file order
/// within each folder.
pub fn load(dir: &Path) -> Vec<Host> {
    let mut out = Vec::new();
    read_file(&dir.join("config"), dir, 0, &mut out);
    server_groups::arrange(out, |h| &h.folder)
}

fn read_file(file: &Path, dir: &Path, depth: usize, out: &mut Vec<Host>) {
    let Ok(bytes) = fs::read(file) else { return };
    let mut current: Vec<usize> = Vec::new(); // hosts the lines apply to
    let mut folder = String::new();
    for line in String::from_utf8_lossy(&bytes).lines() {
        if let Some(f) = server_groups::heading(line) {
            folder = f;
            continue;
        }
        let Some((key, args)) = directive(line) else { continue };
        match key.as_str() {
            "host" => {
                current.clear();
                for alias in args.into_iter().filter(|a| is_name(a)) {
                    let known = out.iter().position(|h| h.alias == alias);
                    current.push(known.unwrap_or_else(|| {
                        out.push(Host { alias, folder: folder.clone(), ..Default::default() });
                        out.len() - 1
                    }));
                }
            }
            "match" => current.clear(),
            "include" if depth < 8 => {
                for f in args.iter().flat_map(|a| included(a, dir)) {
                    read_file(&f, dir, depth + 1, out);
                }
            }
            "hostname" | "user" | "port" => {
                let Some(value) = args.into_iter().next() else { continue };
                for &i in &current {
                    let h = &mut out[i];
                    let field = match key.as_str() {
                        "hostname" => &mut h.host,
                        "user" => &mut h.user,
                        _ => &mut h.port,
                    };
                    if field.is_empty() {
                        field.clone_from(&value); // like ssh, the first one counts
                    }
                }
            }
            _ => {}
        }
    }
}

/// A server's name, as opposed to a pattern ("*", "!old") or an ssh option.
fn is_name(alias: &str) -> bool {
    !alias.is_empty() && !alias.starts_with(['-', '!']) && !alias.contains(['*', '?']) && !alias.contains(char::is_control)
}

/// Keyword (lower case) and arguments of a config line: `Key a "b c"` or
/// `Key=a`. None for comments and blank lines.
fn directive(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.trim_start_matches('\u{feff}').trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(line.len());
    let rest = line[end..].trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest);
    let (mut args, mut arg, mut quoted, mut started) = (Vec::new(), String::new(), false, false);
    for c in rest.chars() {
        match c {
            '"' => (quoted, started) = (!quoted, true),
            '#' if !quoted && !started => break, // comment after the value
            c if c.is_whitespace() && !quoted => {
                if started {
                    args.push(std::mem::take(&mut arg));
                    started = false;
                }
            }
            c => {
                arg.push(c);
                started = true;
            }
        }
    }
    if started {
        args.push(arg);
    }
    Some((line[..end].to_ascii_lowercase(), args))
}

/// Files an Include names: relative to ~/.ssh, wildcards in the last part.
fn included(arg: &str, dir: &Path) -> Vec<PathBuf> {
    let path = match arg.strip_prefix("~/") {
        Some(rest) => dir.parent().unwrap_or(dir).join(rest),
        None => dir.join(arg),
    };
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !name.contains(['*', '?']) {
        return vec![path];
    }
    let entries = path.parent().and_then(|p| fs::read_dir(p).ok());
    let mut files: Vec<PathBuf> = entries
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| glob(&name, &e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .collect();
    files.sort();
    files
}

fn glob(pattern: &str, name: &str) -> bool {
    match pattern.chars().next() {
        None => name.is_empty(),
        Some('*') => name.char_indices().map(|(i, _)| i).chain([name.len()]).any(|i| glob(&pattern[1..], &name[i..])),
        Some(p) => name.chars().next().is_some_and(|n| (p == '?' || p == n) && glob(&pattern[p.len_utf8()..], &name[n.len_utf8()..])),
    }
}

/// What the "서버 추가" window asks for.
#[derive(Clone, Default)]
pub struct NewHost {
    pub alias: String,
    pub host: String,
    pub user: String,
    pub port: String,
    pub key: String,
    pub folder: String,
}

impl NewHost {
    /// The first problem, in words for the user. Only plain characters are
    /// let through, so no field can add a line or an option to the config.
    fn check(&self, known: &[Host]) -> Result<(), String> {
        let ok = |s: &str, extra: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(c));
        let alias_char = |c: char| c.is_alphanumeric() || "._-".contains(c);
        if self.alias.is_empty() || !self.alias.chars().all(alias_char) || self.alias.starts_with('-') {
            return Err("이름은 글자, 숫자, . _ - 만 쓸 수 있어요 (빈칸 없이)".into());
        }
        if known.iter().any(|h| h.alias.eq_ignore_ascii_case(&self.alias)) {
            return Err(format!("'{}'은(는) 이미 있는 이름이에요", self.alias));
        }
        if self.host.is_empty() || !ok(&self.host, ".-_:") || self.host.starts_with('-') {
            return Err("주소를 확인해 주세요 (예: 192.168.0.10, server.example.com)".into());
        }
        if !ok(&self.user, "._-@+") || self.user.starts_with('-') {
            return Err("사용자 이름에 쓸 수 없는 글자가 있어요".into());
        }
        if !self.port.is_empty() && !(ok(&self.port, "") && self.port.parse::<u16>().is_ok_and(|p| p > 0)) {
            return Err("포트는 1~65535 사이 숫자예요 (비우면 22)".into());
        }
        server_groups::check(&self.folder)?;
        if !self.key.is_empty() {
            if self.key.contains(['"', '$']) || self.key.contains(char::is_control) {
                return Err("키 파일 경로에 쓸 수 없는 글자가 있어요".into());
            }
            let Ok(text) = fs::read(&self.key) else { return Err("키 파일을 열 수 없어요".into()) };
            if text.starts_with(b"PuTTY-User-Key-File") {
                return Err("PuTTY 키(.ppk)는 쓸 수 없어요. PuTTYgen에서 OpenSSH 형식으로 내보내 주세요".into());
            }
            if text.starts_with(b"ssh-") || text.starts_with(b"ecdsa-") {
                return Err("공개 키(.pub)예요. 확장자가 없는 개인 키를 골라 주세요".into());
            }
        }
        Ok(())
    }

    fn block(&self) -> String {
        let mut s = format!("Host {}\n    HostName {}\n", self.alias, self.host);
        if !self.user.is_empty() {
            s += &format!("    User {}\n", self.user);
        }
        if !self.port.is_empty() {
            s += &format!("    Port {}\n", self.port);
        }
        if !self.key.is_empty() {
            // ssh expands % in this value
            s += &format!("    IdentityFile \"{}\"\n", self.key.replace('\\', "/").replace('%', "%%"));
        }
        s
    }
}

/// Add a server at the end of `dir`/config. What is there stays as it is.
pub fn add(dir: &Path, new: &NewHost) -> Result<(), String> {
    new.check(&load(dir))?;
    let failed = |e: std::io::Error| format!("설정 파일에 쓰지 못했어요: {e}");
    fs::create_dir_all(dir).map_err(failed)?;
    let file = dir.join("config");
    let old = match fs::read(&file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(failed(e)),
    };
    let gap = if old.is_empty() { "" } else if old.ends_with(b"\n") { "\n" } else { "\n\n" };
    let lead = server_groups::lead(&String::from_utf8_lossy(&old), &new.folder);
    let mut text = format!("{gap}{lead}{}", new.block());
    if old.windows(2).any(|w| w == b"\r\n") {
        text = text.replace('\n', "\r\n");
    }
    let mut f = fs::OpenOptions::new().create(true).append(true).open(&file).map_err(failed)?;
    f.write_all(text.as_bytes()).map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bashtab-ssh-{name}-{}", std::process::id())).join(".ssh");
        let _ = fs::remove_dir_all(d.parent().unwrap());
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn clean(dir: &Path) {
        fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    fn new(alias: &str, host: &str) -> NewHost {
        NewHost { alias: alias.into(), host: host.into(), ..Default::default() }
    }

    #[test]
    fn reads_the_servers_but_not_the_patterns() {
        let d = scratch("read");
        let text = "\u{feff}# mine\r\nUser everyone\r\nHost web  \"db 1\" *.corp !old -oProxyCommand=x\r\n  hostname = 10.0.0.1 # here\r\n\tPORT 2222\r\n  User me\r\n  User later\r\n\
                    Match host x\r\n  User nobody\r\nHost *\r\n  User any\r\nHost web\r\n  User again\r\nHost bare\r\n";
        fs::write(d.join("config"), text).unwrap();
        let h = load(&d);
        assert_eq!(h.iter().map(|h| h.alias.as_str()).collect::<Vec<_>>(), ["web", "db 1", "bare"]);
        assert_eq!(h[0].address(), "me@10.0.0.1:2222");
        assert_eq!(h[2].address(), "bare");
        clean(&d);
    }

    #[test]
    fn keeps_servers_in_folders() {
        let d = scratch("folder");
        fs::write(d.join("config"), "Host a\n# 폴더: 회사\nInclude more\nHost b\n  Port 1\n").unwrap();
        fs::write(d.join("more"), "Host m\n").unwrap();
        add(&d, &NewHost { folder: "회사".into(), ..new("c", "c.kr") }).unwrap();
        add(&d, &NewHost { folder: "집".into(), ..new("h", "h.kr") }).unwrap();
        add(&d, &new("z", "z.kr")).unwrap();
        let text = fs::read_to_string(d.join("config")).unwrap();
        assert!(text.ends_with("Port 1\n\nHost c\n    HostName c.kr\n\n# 폴더: 집\nHost h\n    HostName h.kr\n\n# 폴더:\nHost z\n    HostName z.kr\n"), "{text}");
        let got: Vec<(String, String)> = load(&d).into_iter().map(|h| (h.alias, h.folder)).collect();
        let want = [("b", "회사"), ("c", "회사"), ("h", "집"), ("a", ""), ("m", ""), ("z", "")];
        assert_eq!(got, want.map(|(a, b)| (a.to_string(), b.to_string())));
        assert!(add(&d, &NewHost { folder: "x\nHost y".into(), ..new("y", "y") }).is_err());
        clean(&d);
    }

    #[test]
    fn follows_includes_without_looping() {
        let d = scratch("include");
        fs::create_dir_all(d.join("conf.d")).unwrap();
        fs::write(d.join("config"), "Include conf.d/*.conf ~/.ssh/more\nHost last\n").unwrap();
        fs::write(d.join("conf.d/a.conf"), "Host a\nInclude config\n").unwrap();
        fs::write(d.join("conf.d/b.txt"), "Host skipped\n").unwrap();
        fs::write(d.join("more"), "Host more\n Port 22\n").unwrap();
        let names: Vec<String> = load(&d).into_iter().map(|h| h.address()).collect();
        for n in ["a", "more", "last"] {
            assert_eq!(names.iter().filter(|x| *x == n).count(), 1, "{names:?}");
        }
        assert!(!names.contains(&"skipped".to_string()));
        clean(&d);
    }

    #[test]
    fn matches_wildcards() {
        for (p, n, yes) in [("*", "x", true), ("*.conf", "a.conf", true), ("*.conf", "a.conf~", false), ("한?", "한글", true), ("a*b*c", "aXbYc", true), ("?", "", false)] {
            assert_eq!(glob(p, n), yes, "{p} {n}");
        }
    }

    #[test]
    fn adds_a_server_and_keeps_the_rest() {
        let d = scratch("add");
        add(&d, &new("first", "10.0.0.1")).unwrap();
        assert_eq!(fs::read_to_string(d.join("config")).unwrap(), "Host first\n    HostName 10.0.0.1\n");
        fs::write(d.join("config"), "Host old\r\n  Port 1").unwrap();
        fs::write(d.join("key 100%"), "-----BEGIN OPENSSH PRIVATE KEY-----").unwrap();
        let key = d.join("key 100%").to_string_lossy().into_owned();
        add(&d, &NewHost { user: "me".into(), port: "2200".into(), key: key.clone(), ..new("운영-1", "web.kr") }).unwrap();
        let text = fs::read_to_string(d.join("config")).unwrap();
        assert!(text.starts_with("Host old\r\n  Port 1\r\n\r\nHost 운영-1\r\n    HostName web.kr\r\n"), "{text}");
        assert!(text.contains(&format!("IdentityFile \"{}%\"\r\n", key.replace('\\', "/"))), "{text}");
        assert_eq!(load(&d)[1].address(), "me@web.kr:2200");
        assert!(add(&d, &new("OLD", "x")).unwrap_err().contains("이미"));
        clean(&d);
    }

    #[test]
    fn refuses_values_that_could_add_options() {
        let d = scratch("refuse");
        let base = new("a", "b");
        let bad = [
            new("", "b"),
            new("a b", "b"),
            new("a\nProxyCommand x", "b"),
            new("-a", "b"),
            new("*", "b"),
            new("a", ""),
            new("a", "b c"),
            new("a", "-oProxyCommand=x"),
            NewHost { user: "me\nProxyCommand x".into(), ..base.clone() },
            NewHost { user: "a b".into(), ..base.clone() },
            NewHost { port: "0".into(), ..base.clone() },
            NewHost { port: "+22".into(), ..base.clone() },
            NewHost { port: "70000".into(), ..base.clone() },
            NewHost { key: "C:/no/such/key".into(), ..base.clone() },
            NewHost { key: "a\"\nProxyCommand x".into(), ..base.clone() },
        ];
        for (i, b) in bad.iter().enumerate() {
            assert!(add(&d, b).is_err(), "case {i}");
        }
        for (name, text) in [("k.ppk", "PuTTY-User-Key-File-3: x"), ("k.pub", "ssh-ed25519 AAAA")] {
            fs::write(d.join(name), text).unwrap();
            assert!(add(&d, &NewHost { key: d.join(name).to_string_lossy().into_owned(), ..base.clone() }).is_err());
        }
        assert!(!d.join("config").exists(), "nothing is written for a refused server");
        clean(&d);
    }
}
