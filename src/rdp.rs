//! PCs to reach with Remote Desktop: a text file with a line `[name] address`
//! for each. Windows' own client connects, and Windows keeps the passwords.

use std::fs;
use std::io::Write;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct Desktop {
    pub name: String,
    pub address: String, // "host" or "host:port"
}

const HEAD: &str = "\
# bashtab 원격 데스크톱 목록: 한 줄에 하나씩 [이름] 주소 또는 [이름] 주소:포트
# 저장하고 bashtab으로 돌아오면 바로 반영돼요.
";

pub fn load(file: &Path) -> Vec<Desktop> {
    parse(&String::from_utf8_lossy(&fs::read(file).unwrap_or_default()))
}

/// Lines that aren't an address are left out, so what is passed to the
/// client is always one.
fn parse(text: &str) -> Vec<Desktop> {
    let line = |l: &str| {
        let l = l.trim();
        let (name, address) = match l.strip_prefix('[').and_then(|r| r.split_once(']')) {
            // "[::1]:3389" is an address without a name
            Some((name, rest)) if !rest.is_empty() && !rest.starts_with(':') => (name.trim(), rest.trim()),
            _ => (l, l),
        };
        let name = if name.is_empty() { address } else { name };
        is_address(address).then(|| Desktop { name: name.into(), address: address.into() })
    };
    text.trim_start_matches('\u{feff}').lines().filter_map(line).collect()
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
pub fn add(file: &Path, name: &str, host: &str, port: &str) -> Result<(), String> {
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
    let mut f = fs::OpenOptions::new().create(true).append(true).open(file).map_err(failed)?;
    f.write_all(format!("{start}[{name}] {address}\n").as_bytes()).map_err(failed)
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
    fn adds_to_the_list_and_keeps_the_rest() {
        let file = std::env::temp_dir().join(format!("bashtab-rdp-{}.txt", std::process::id()));
        let _ = fs::remove_file(&file);
        add(&file, "사무실", "192.168.0.10", "").unwrap();
        assert!(fs::read_to_string(&file).unwrap().starts_with("# bashtab"));
        fs::write(&file, "# mine\n[A] a").unwrap();
        add(&file, "B", "b.kr", "3390").unwrap();
        add(&file, "C", "[::1]", "3390").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "# mine\n[A] a\n[B] b.kr:3390\n[C] [::1]:3390\n");
        assert_eq!(load(&file).len(), 3);
        for (name, host, port) in [
            ("", "x", ""), ("a", "x", ""), ("n]", "x", ""), ("n\n[m] y", "x", ""), ("n", "", ""), ("n", "x y", ""), ("n", "x\n[m] y", ""),
            ("n", "::1", ""), ("n", "x", "0"), ("n", "x", "+1"), ("n", "x", "70000"), ("n", "x:1", "2"),
        ] {
            assert!(add(&file, name, host, port).is_err(), "{name:?} {host:?} {port:?}");
        }
        assert_eq!(load(&file).len(), 3, "nothing is written for a refused one");
        fs::remove_file(&file).unwrap();
    }
}
