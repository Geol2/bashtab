//! Closing terminals: one question for all of them, listing what still runs.
//! mintty would ask for each window on its own.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::tabs::*;
use crate::win::*;

/// A line of the `ps -a` that comes with Git.
#[derive(Debug, PartialEq)]
struct Proc {
    pid: u32,
    ppid: u32,
    winpid: u32,
    tty: String,
    name: String,
}

/// `PID PPID PGID WINPID TTY UID STIME COMMAND`, with a status letter in front
/// of some lines. STIME can be two words ("Dec 24"), the command can have spaces.
fn parse_ps(out: &str) -> Vec<Proc> {
    let line = |l: &str| {
        let mut words = l.split_whitespace().peekable();
        words.next_if(|w| w.len() == 1 && w.chars().all(|c| c.is_ascii_alphabetic()));
        let pid = words.next()?.parse().ok()?;
        let ppid = words.next()?.parse().ok()?;
        let winpid = words.nth(1)?.parse().ok()?;
        let tty = words.next()?.to_string();
        let command = l.find('/').map_or(words.last()?, |i| &l[i..]).trim();
        let name = command.rsplit('/').next()?;
        let name = name.strip_suffix(".exe").unwrap_or(name).to_string();
        Some(Proc { pid, ppid, winpid, tty, name })
    };
    out.lines().filter_map(line).collect()
}

/// Programs running in the terminal of the mintty with Windows process id
/// `mintty`, other than its shell.
fn running_in(mintty: u32, procs: &[Proc]) -> Vec<String> {
    let Some(m) = procs.iter().find(|p| p.winpid == mintty) else { return Vec::new() };
    let Some(shell) = procs.iter().find(|p| p.ppid == m.pid && p.tty != "?") else { return Vec::new() };
    let mut names: Vec<String> = Vec::new();
    for p in procs.iter().filter(|p| p.tty == shell.tty && p.pid != shell.pid && p.name != "<defunct>") {
        if !names.contains(&p.name) {
            names.push(p.name.clone());
        }
    }
    names
}

/// Every process of Git's programs, or None if `ps` didn't answer in time.
fn list_procs() -> Option<Vec<Proc>> {
    let mut child = Command::new(app().mintty.replace("mintty.exe", "ps.exe"))
        .arg("-a")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    let mut pipe = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = pipe.read_to_end(&mut out);
        let _ = tx.send(out);
    });
    let out = rx.recv_timeout(Duration::from_secs(3));
    let _ = child.kill(); // does nothing if it is done
    let _ = child.wait();
    let procs = parse_ps(&String::from_utf8_lossy(&out.ok()?));
    (!procs.is_empty()).then_some(procs) // it lists at least itself
}

const MAX_LINES: usize = 10;

/// The question, for terminals given as (title, what runs in it).
fn question(running: &[(String, String)]) -> String {
    let mut s = String::from("아직 실행 중인 것이 있어요. 닫으면 함께 종료돼요.\n\n");
    for (title, what) in running.iter().take(MAX_LINES) {
        s += &format!("•  {title}  —  {what}\n");
    }
    if running.len() > MAX_LINES {
        s += &format!("•  그 외 {}개\n", running.len() - MAX_LINES);
    }
    s + "\n닫을까요?"
}

/// Ask before closing these panes (by mintty's process id) if something runs
/// in them. True to go ahead.
pub(crate) fn confirm(pids: &[u32]) -> bool {
    static ASKING: AtomicBool = AtomicBool::new(false);
    if pids.is_empty() {
        return true;
    }
    if ASKING.swap(true, Ordering::Relaxed) {
        return false; // the question is already on the screen
    }
    let msg = match list_procs() {
        None => Some("실행 중인 프로그램이 있는지 확인하지 못했어요.\n그래도 닫을까요?".to_string()),
        Some(procs) => {
            let mut running = Vec::new();
            for p in app().tabs.iter().flat_map(|t| &t.panes).filter(|p| pids.contains(&p.child.id())) {
                let names = running_in(p.child.id(), &procs);
                if names.is_empty() {
                    continue;
                }
                let what = match p.profile {
                    Profile::Ssh(_) => "SSH 접속 중".into(),
                    Profile::Sftp(_) => "SFTP 접속 중".into(),
                    _ => names.join(", "),
                };
                running.push((p.title.clone(), what));
            }
            (!running.is_empty()).then(|| question(&running))
        }
    };
    let ok = msg.is_none_or(|m| unsafe {
        MessageBoxW(app().main, wide(&m).as_ptr(), wide("bashtab").as_ptr(), MB_OKCANCEL | MB_ICONWARNING) == IDOK
    });
    ASKING.store(false, Ordering::Relaxed);
    ok
}

/// Close these panes, asking first if needed. Tabs can come and go while the
/// question is open, so the panes are looked up again by process id.
pub(crate) fn close_panes(pids: &[u32]) {
    if !confirm(pids) {
        focus_active();
        return;
    }
    for p in app().tabs.iter_mut().flat_map(|t| t.panes.iter_mut()).filter(|p| pids.contains(&p.child.id())) {
        p.close(); // poll() drops it once it exits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PS: &str = "      PID    PPID    PGID     WINPID   TTY         UID    STIME COMMAND
     9229       1    9229      30428  ?         197609 15:05:02 /usr/bin/mintty
     9230    9229    9230      40068  pty0      197609 15:05:02 /usr/bin/bash
     9300       1    9300      30500  ?         197609   Dec 23 /usr/bin/mintty
     9301    9300    9301      40100  pty1      197609   Dec 23 /usr/bin/bash
S    9310    9301    9310      40101  pty1      197609   Dec 23 /c/Program Files/Java/bin/java.exe
     9311    9301    9310      40102  pty1      197609 15:05:02 /usr/bin/tee
     9312    9301    9312      40103  pty1      197609 15:05:02 /c/Program Files/Java/bin/java
     9313    9301    9313      40104  pty1      197609 15:05:02 <defunct>
     5433       1    5433      35132  ?         197609 18:12:17 /usr/bin/ssh-agent
";

    #[test]
    fn finds_what_runs_in_each_terminal() {
        let procs = parse_ps(PS);
        assert_eq!(procs.len(), 9, "the header is not a process");
        assert_eq!(running_in(30428, &procs), Vec::<String>::new(), "only the shell");
        assert_eq!(running_in(30500, &procs), ["java", "tee"]);
        assert_eq!(running_in(1, &procs), Vec::<String>::new(), "already gone");
        assert!(parse_ps("").is_empty() && parse_ps("ps: error\n1 2\n").is_empty());
    }

    #[test]
    fn question_lists_each_terminal_once() {
        let one = |i: usize| (format!("탭{i}"), "java".to_string());
        let q = question(&[one(1), one(2)]);
        assert!(q.contains("탭1  —  java\n") && q.contains("탭2") && !q.contains("그 외"), "{q}");
        let q = question(&(0..13).map(one).collect::<Vec<_>>());
        assert!(q.contains("탭9") && !q.contains("탭10") && q.contains("그 외 3개"), "{q}");
    }
}
