//! PCs to reach with Remote Desktop: a text file with a line `[name] address`
//! for each. Windows' own client connects, and Windows keeps the passwords.

use std::fs;
use std::io::Write;
use std::path::Path;

use crate::server_groups;

#[derive(Clone, Debug, PartialEq)]
pub struct Desktop {
    pub name: String,
    pub address: String, // "host" or "host:port"
    pub folder: String,  // empty when it is in none
}

impl Desktop {
    /// The address without the port and the brackets of IPv6.
    pub fn host(&self) -> &str {
        match self.address.strip_prefix('[').and_then(|r| r.split_once(']')) {
            Some((ip, _)) => ip,
            None => self.address.split(':').next().unwrap_or_default(),
        }
    }
}

/// How the client's window opens.
#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Last, // as it was left the last time
    Full,
    Window(i32, i32), // width and height of the remote screen
    Admin,            // the server's administrative (console) session
}

/// Arguments for mstsc.exe.
pub fn client_args(address: &str, mode: Mode) -> Vec<String> {
    let mut args = vec![format!("/v:{address}")];
    match mode {
        Mode::Last => {}
        Mode::Full => args.push("/f".into()),
        Mode::Window(w, h) => args.extend([format!("/w:{w}"), format!("/h:{h}")]),
        Mode::Admin => args.push("/admin".into()),
    }
    args
}

const HEAD: &str = "\
# bashtab 원격 데스크톱 목록: 한 줄에 하나씩 [이름] 주소 또는 [이름] 주소:포트
# 저장하고 bashtab으로 돌아오면 바로 반영돼요.
# 폴더로 묶으려면 그 위에 한 줄을 넣어요 (예: # 폴더: 회사/ERP). 다음 폴더 줄까지 그 폴더에 들어가요.
";

pub fn load(file: &Path) -> Vec<Desktop> {
    parse(&String::from_utf8_lossy(&fs::read(file).unwrap_or_default()))
}

/// Lines that aren't an address are left out, so what is passed to the
/// client is always one.
fn parse(text: &str) -> Vec<Desktop> {
    let mut folder = String::new();
    let line = |l: &str| {
        if let Some(f) = server_groups::heading(l) {
            folder = f;
            return None;
        }
        let l = l.trim();
        let (name, address) = match l.strip_prefix('[').and_then(|r| r.split_once(']')) {
            // "[::1]:3389" is an address without a name
            Some((name, rest)) if !rest.is_empty() && !rest.starts_with(':') => (name.trim(), rest.trim()),
            _ => (l, l),
        };
        let name = if name.is_empty() { address } else { name };
        is_address(address).then(|| Desktop { name: name.into(), address: address.into(), folder: folder.clone() })
    };
    server_groups::arrange(text.trim_start_matches('\u{feff}').lines().filter_map(line).collect(), |d| &d.folder)
}

/// host, host:port, [IPv6] or [IPv6]:port.
fn is_address(s: &str) -> bool {
    let (host_ok, port) = match s.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((ip, rest)) => (ip.parse::<std::net::Ipv6Addr>().is_ok(), if rest.is_empty() { None } else { Some(rest.strip_prefix(':').unwrap_or("")) }),
        None => {
            let (host, port) = s.split_once(':').map_or((s, None), |(h, p)| (h, Some(p)));
            // PC names can be Korean
            let plain = host.chars().all(|c| c.is_alphanumeric() || "._-".contains(c));
            (!host.is_empty() && !host.starts_with('-') && plain, port)
        }
    };
    host_ok && port.is_none_or(is_port)
}

fn is_port(p: &str) -> bool {
    p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n > 0)
}

/// Add a PC at the end of the list. The error is in words for the user.
pub fn add(file: &Path, name: &str, host: &str, port: &str, folder: &str) -> Result<(), String> {
    if name.is_empty() || name.contains(['[', ']']) || name.contains(char::is_control) {
        return Err("이름을 적어 주세요 ([ ]는 쓸 수 없어요)".into());
    }
    if load(file).iter().any(|d| d.name.to_lowercase() == name.to_lowercase()) {
        return Err(format!("'{name}'은(는) 이미 있는 이름이에요"));
    }
    if !is_address(host) {
        return Err("주소를 확인해 주세요 (예: 192.168.0.10, 사무실PC)".into());
    }
    if !port.is_empty() && !is_port(port) {
        return Err("포트는 1~65535 사이 숫자예요 (비우면 3389)".into());
    }
    server_groups::check(folder)?;
    let address = if port.is_empty() { host.to_string() } else { format!("{host}:{port}") };
    if !is_address(&address) {
        return Err("포트를 주소와 포트 칸에 모두 적었어요".into());
    }
    let failed = |e: std::io::Error| format!("목록 파일에 쓰지 못했어요: {e}");
    let old = match fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(failed(e)),
    };
    let start = if old.is_empty() { HEAD } else if old.ends_with(b"\n") { "" } else { "\n" };
    let lead = server_groups::lead(&String::from_utf8_lossy(&old), folder);
    let mut f = fs::OpenOptions::new().create(true).append(true).open(file).map_err(failed)?;
    f.write_all(format!("{start}{lead}[{name}] {address}\n").as_bytes()).map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_lines_with_an_address() {
        let text = "\u{feff}# note\r\n[사무실 PC] 192.168.0.10\r\n\r\n[집] home.example.com:3390\r\n백-PC\r\n[] 10.0.0.1\r\n[::1]:3389\r\n[v6] [fe80::1]\r\n\
                    [bad] a b\r\n[bad] x /admin\r\n[bad] host:0\r\n[bad] host:\r\n[bad]\r\n[bad] /v:x\r\n[bad] -x\r\n[bad] \"x\r\n";
        let got: Vec<(String, String)> = parse(text).into_iter().map(|d| (d.name, d.address)).collect();
        let want = [("사무실 PC", "192.168.0.10"), ("집", "home.example.com:3390"), ("백-PC", "백-PC"), ("10.0.0.1", "10.0.0.1"), ("[::1]:3389", "[::1]:3389"), ("v6", "[fe80::1]")];
        assert_eq!(got, want.map(|(a, b)| (a.to_string(), b.to_string())));
    }

    #[test]
    fn a_new_list_starts_outside_any_folder() {
        assert!(HEAD.lines().all(|l| server_groups::heading(l).is_none()));
        assert!(parse(HEAD).is_empty());
    }

    #[test]
    fn knows_the_host_and_the_client_arguments() {
        for (address, host) in [("pc", "pc"), ("pc:3390", "pc"), ("[::1]", "::1"), ("[::1]:3390", "::1")] {
            let d = Desktop { name: "x".into(), address: address.into(), folder: String::new() };
            assert_eq!(d.host(), host);
        }
        assert_eq!(client_args("pc:3390", Mode::Last), ["/v:pc:3390"]);
        assert_eq!(client_args("pc", Mode::Full), ["/v:pc", "/f"]);
        assert_eq!(client_args("pc", Mode::Window(1600, 900)), ["/v:pc", "/w:1600", "/h:900"]);
        assert_eq!(client_args("pc", Mode::Admin), ["/v:pc", "/admin"]);
    }

    #[test]
    fn adds_to_the_list_and_keeps_the_rest() {
        let file = std::env::temp_dir().join(format!("bashtab-rdp-{}.txt", std::process::id()));
        let _ = fs::remove_file(&file);
        add(&file, "사무실", "192.168.0.10", "", "").unwrap();
        assert!(fs::read_to_string(&file).unwrap().starts_with("# bashtab"));
        fs::write(&file, "# mine\n[A] a").unwrap();
        add(&file, "B", "b.kr", "3390", "").unwrap();
        add(&file, "C", "[::1]", "3390", "").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "# mine\n[A] a\n[B] b.kr:3390\n[C] [::1]:3390\n");
        assert_eq!(load(&file).len(), 3);
        for (name, host, port) in [
            ("", "x", ""), ("a", "x", ""), ("n]", "x", ""), ("n\n[m] y", "x", ""), ("n", "", ""), ("n", "x y", ""), ("n", "x\n[m] y", ""),
            ("n", "::1", ""), ("n", "x", "0"), ("n", "x", "+1"), ("n", "x", "70000"), ("n", "x:1", "2"),
        ] {
            assert!(add(&file, name, host, port, "").is_err(), "{name:?} {host:?} {port:?}");
        }
        assert_eq!(load(&file).len(), 3, "nothing is written for a refused one");

        add(&file, "D", "d", "", "회사/ERP").unwrap();
        add(&file, "E", "e", "", "회사/ERP").unwrap();
        add(&file, "F", "f", "", "").unwrap();
        assert!(fs::read_to_string(&file).unwrap().ends_with("3390\n# 폴더: 회사/ERP\n[D] d\n[E] e\n# 폴더:\n[F] f\n"));
        let got: Vec<(String, String)> = load(&file).into_iter().map(|d| (d.name, d.folder)).collect();
        let want = [("D", "회사/ERP"), ("E", "회사/ERP"), ("A", ""), ("B", ""), ("C", ""), ("F", "")];
        assert_eq!(got, want.map(|(a, b)| (a.to_string(), b.to_string())));
        assert!(add(&file, "G", "g", "", "x\n[H] h").is_err());
        fs::remove_file(&file).unwrap();
    }
}
