//! session.txt: the open tabs, their folders and the window's place, written
//! while bashtab runs and opened again at the next start. A command that ran
//! in Git Bash is typed at the prompt again, for the user to press Enter.

use std::fs::{File, OpenOptions};
use std::mem::{size_of, zeroed};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::diff::Vcs;
use crate::diff_view::DiffView;
use crate::layout::*;
use crate::tabs::*;

#[derive(Default)]
pub(crate) struct Session {
    // Open only in the first bashtab: the file can't be shared, so a second
    // window neither opens the same tabs again nor overwrites them.
    lock: Option<File>,
    written: String,
    checked: Option<Instant>,
    ending: bool, // Windows is shutting down and takes the shells with it
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    rect: (i32, i32, i32, i32), // left, top, right, bottom when not maximized
    maximized: bool,
}

#[derive(Debug, Default, PartialEq)]
struct Saved {
    place: Option<Place>,
    active: usize,
    tabs: Vec<SavedTab>,
}

/// A home tab has no panes.
#[derive(Debug, Default, PartialEq)]
struct SavedTab {
    pinned: bool,
    focus: usize,
    xs: Vec<f32>,
    ys: Vec<f32>,
    panes: Vec<SavedPane>,
    diff: Option<(String, Option<Vcs>)>, // shows the changes in this folder, of the one picked
}

#[derive(Debug, PartialEq)]
struct SavedPane {
    profile: Profile,
    cwd: Option<String>,
    command: Option<String>, // was running in it
}

fn session_file() -> PathBuf {
    app().data_dir.join("session.txt")
}

/// One line for the window, the active tab, every tab, and after each tab its
/// panes; the fields are separated by tabs.
fn format(s: &Saved) -> String {
    let mut out = String::new();
    if let Some(Place { rect: (l, t, r, b), maximized }) = s.place {
        out += &format!("window\t{l}\t{t}\t{r}\t{b}\t{}\n", maximized as i32);
    }
    out += &format!("active\t{}\n", s.active);
    let list = |v: &[f32]| v.iter().map(f32::to_string).collect::<Vec<_>>().join(",");
    for t in &s.tabs {
        out += &format!("tab\t{}\t{}\t{}\t{}\n", t.pinned as i32, t.focus, list(&t.xs), list(&t.ys));
        if let Some((dir, choice)) = &t.diff {
            let choice = choice.map_or("", |c| if c == Vcs::Git { "\tgit" } else { "\tsvn" });
            out += &format!("diff\t{dir}{choice}\n"); // an older bashtab opens a home tab
        }
        for SavedPane { profile, cwd, command } in &t.panes {
            let (kind, name) = match profile {
                Profile::GitBash => ("bash", ""),
                Profile::Wsl(d) => ("wsl", d.as_str()),
                Profile::Ssh(h) => ("ssh", h.as_str()),
                Profile::Sftp(h) => ("sftp", h.as_str()),
            };
            // a Linux folder can have a line break in its name
            let one_line = |s: &Option<String>| s.clone().filter(|s| !s.contains(char::is_control)).unwrap_or_default();
            out += &format!("pane\t{kind}\t{name}\t{}\t{}\n", one_line(cwd), one_line(command));
        }
    }
    out
}

/// Lines that make no sense are skipped.
fn parse(text: &str) -> Saved {
    let mut s = Saved::default();
    // borders between panes, as fractions that go up
    let list = |v: Option<&&str>, ordered: bool| -> Vec<f32> {
        let v: Option<Vec<f32>> = v.and_then(|v| v.split(',').map(|n| n.parse().ok()).collect());
        v.filter(|v| v.iter().all(|f| *f > 0.0 && *f < 1.0) && (!ordered || v.is_sorted())).unwrap_or_default()
    };
    for line in text.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f[0] {
            "window" => {
                let n: Vec<i32> = f[1..].iter().filter_map(|n| n.parse().ok()).collect();
                if let [l, t, r, b, max] = n[..] {
                    if r > l && b > t {
                        s.place = Some(Place { rect: (l, t, r, b), maximized: max == 1 });
                    }
                }
            }
            "active" => s.active = f.get(1).and_then(|n| n.parse().ok()).unwrap_or(0),
            "tab" => s.tabs.push(SavedTab {
                pinned: f.get(1) == Some(&"1"),
                focus: f.get(2).and_then(|n| n.parse().ok()).unwrap_or(0),
                xs: list(f.get(3), true),
                ys: list(f.get(4), false),
                panes: Vec::new(),
                diff: None,
            }),
            "diff" => {
                if let (Some(t), Some(dir)) = (s.tabs.last_mut(), f.get(1).filter(|d| !d.is_empty())) {
                    let choice = match f.get(2) {
                        Some(&"git") => Some(Vcs::Git),
                        Some(&"svn") => Some(Vcs::Svn),
                        _ => None,
                    };
                    t.diff = Some((dir.to_string(), choice));
                }
            }
            "pane" => {
                let name = f.get(2).copied().unwrap_or("").to_string();
                let profile = match f.get(1) {
                    Some(&"bash") => Profile::GitBash,
                    Some(&"wsl") if !name.is_empty() => Profile::Wsl(name),
                    Some(&"ssh") if !name.is_empty() => Profile::Ssh(name),
                    Some(&"sftp") if !name.is_empty() => Profile::Sftp(name),
                    _ => continue,
                };
                let text = |i: usize| f.get(i).filter(|c| !c.is_empty()).map(|c| c.to_string());
                let pane = SavedPane { profile, cwd: text(3), command: text(4).filter(|c| !c.contains(char::is_control)) };
                if let Some(t) = s.tabs.last_mut().filter(|t| t.panes.len() < MAX_PANES) {
                    t.panes.push(pane);
                }
            }
            _ => {}
        }
    }
    s
}

fn current() -> Saved {
    let a = app();
    let place = unsafe {
        let mut wp: WINDOWPLACEMENT = zeroed();
        wp.length = size_of::<WINDOWPLACEMENT>() as u32;
        (GetWindowPlacement(a.main, &mut wp) != 0).then(|| {
            let r = wp.rcNormalPosition;
            let minimized = wp.showCmd == SW_SHOWMINIMIZED as u32;
            let maximized = if minimized { wp.flags & WPF_RESTORETOMAXIMIZED != 0 } else { is_maximized() };
            Place { rect: (r.left, r.top, r.right, r.bottom), maximized }
        })
    };
    let tab = |t: &Tab| SavedTab {
        pinned: t.pinned,
        focus: t.focus,
        xs: t.xs.clone(),
        ys: t.ys.clone(),
        panes: t.panes.iter().map(|p| SavedPane { profile: p.profile.clone(), cwd: p.cwd.clone(), command: p.command() }).collect(),
        diff: t.diff.as_ref().map(|d| (d.dir.clone(), d.choice)),
    };
    Saved { place, active: a.active, tabs: a.tabs.iter().map(tab).collect() }
}

/// Write the session if it changed. Not once the window closes and the tabs
/// go away one by one: finish() has let go of the lock.
pub(crate) fn save() {
    let a = app();
    if a.session.lock.is_none() || a.session.ending {
        return;
    }
    let text = format(&current());
    if text == a.session.written {
        return;
    }
    // replaced in one step, so a power cut leaves the old or the new one
    let new = session_file().with_extension("new");
    if std::fs::write(&new, &text).and_then(|_| std::fs::rename(&new, session_file())).is_ok() {
        a.session.written = text;
    }
}

/// Called by the poll timer; looks for changes once a second.
pub(crate) fn tick() {
    let s = &mut app().session;
    if s.checked.is_none_or(|t| t.elapsed().as_millis() >= 1000) {
        s.checked = Some(Instant::now());
        save();
    }
}

/// Windows asks whether it can shut down (true), or did not after all (false).
pub(crate) fn ending(on: bool) {
    if on {
        save();
    }
    app().session.ending = on;
}

/// The window closes: save a last time (no tabs if the last one was closed)
/// and let the next bashtab have the session. It can start before this one is
/// gone: the shells take a moment to close, and an update starts it itself.
pub(crate) fn finish() {
    save();
    app().session.lock = None;
}

/// Open the tabs of the last time, or a home tab, and show the window where
/// it was.
pub(crate) fn restore() {
    let a = app();
    let lock = OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(a.data_dir.join("session.lock"));
    a.session.lock = lock.ok();
    let mut saved = Saved::default();
    if a.session.lock.is_some() {
        let _ = std::fs::remove_dir_all(run_dir()); // left by a bashtab that was killed
        saved = parse(&std::fs::read_to_string(session_file()).unwrap_or_default());
    }
    if a.restore_tabs {
        for (i, t) in saved.tabs.into_iter().enumerate() {
            let was_home = t.panes.is_empty();
            let diff = t.diff.filter(|_| was_home);
            if diff.as_ref().is_some_and(|(d, _)| !Path::new(d).is_dir()) {
                continue;
            }
            let mut panes = Vec::new();
            for SavedPane { profile, cwd, command } in t.panes {
                // a distribution that is gone, a folder that is gone
                if matches!(&profile, Profile::Wsl(d) if !a.distros.contains(d)) {
                    continue;
                }
                let cwd = cwd.filter(|c| c == "~" || c.starts_with('/') || Path::new(c).is_dir());
                panes.extend(spawn_pane(profile, cwd.as_deref(), &[], command.as_deref()));
            }
            if panes.is_empty() && !was_home {
                continue;
            }
            let focus = t.focus.min(panes.len().saturating_sub(1));
            if i <= saved.active {
                a.active = a.tabs.len();
            }
            a.tabs.push(Tab { panes, focus, xs: t.xs, ys: t.ys, pinned: t.pinned, diff: diff.map(|(dir, choice)| DiffView::new(dir, choice)), ..Tab::home() });
        }
    }
    if a.tabs.is_empty() {
        new_home_tab();
    } else {
        activate(a.active);
    }
    unsafe {
        let Some(Place { rect: (left, top, right, bottom), maximized }) = saved.place else {
            ShowWindow(a.main, SW_SHOW);
            return;
        };
        let mut wp: WINDOWPLACEMENT = zeroed();
        wp.length = size_of::<WINDOWPLACEMENT>() as u32;
        wp.showCmd = if maximized { SW_SHOWMAXIMIZED } else { SW_SHOWNORMAL } as u32;
        wp.rcNormalPosition = RECT { left, top, right, bottom };
        // Windows moves it back onto a screen if that one is gone
        let dpi = a.dpi;
        SetWindowPlacement(a.main, &wp);
        if a.dpi != dpi {
            SetWindowPlacement(a.main, &wp); // moving to that screen rescaled it
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(profile: Profile, cwd: Option<&str>, command: Option<&str>) -> SavedPane {
        SavedPane { profile, cwd: cwd.map(String::from), command: command.map(String::from) }
    }

    #[test]
    fn what_is_saved_comes_back() {
        let s = Saved {
            place: Some(Place { rect: (-1200, 30, -100, 750), maximized: true }),
            active: 2,
            tabs: vec![
                SavedTab { pinned: true, panes: vec![pane(Profile::GitBash, Some(r"D:\내 작업\a b"), Some("npm run dev -- --port=3000"))], ..Default::default() },
                SavedTab::default(),
                SavedTab { diff: Some((r"D:\내 작업\a b".into(), None)), ..Default::default() },
                SavedTab { diff: Some((r"C:\both".into(), Some(Vcs::Svn))), ..Default::default() },
                SavedTab {
                    focus: 2,
                    xs: vec![0.3],
                    ys: vec![0.5, 0.61],
                    panes: vec![
                        pane(Profile::GitBash, None, None),
                        pane(Profile::Wsl("Ubuntu-24.04".into()), Some("/home/me/x"), None),
                        pane(Profile::Ssh("web".into()), None, None),
                        pane(Profile::Sftp("web".into()), None, None),
                    ],
                    ..Default::default()
                },
            ],
        };
        assert_eq!(parse(&format(&s)), s);
    }

    #[test]
    fn broken_lines_are_skipped() {
        assert_eq!(parse(""), Saved::default());
        let s = parse("pane\tbash\t\t\nwindow\t5\t5\t1\t1\t0\nactive\tx\nwhat\ntab\npane\tzsh\npane\twsl\npane\tbash\ntab\t1\t9\t0.7,0.2\tNaN");
        let first = SavedTab { panes: vec![pane(Profile::GitBash, None, None)], ..Default::default() };
        assert_eq!(s, Saved { tabs: vec![first, SavedTab { pinned: true, focus: 9, ..Default::default() }], ..Default::default() });
    }
}
