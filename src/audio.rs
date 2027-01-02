//! Takes the sound of a YouTube video with yt-dlp and ffmpeg, which are
//! programs of their own on this PC. Everything that starts them runs on a
//! worker thread.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use crate::diff::{decode, Env};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Mp3,
    M4a,
}

impl Format {
    pub const ALL: [Format; 2] = [Format::Mp3, Format::M4a];

    pub fn name(self) -> &'static str {
        match self {
            Format::Mp3 => "MP3",
            Format::M4a => "M4A",
        }
    }
}

/// The id of the video a YouTube link leads to. Only the id goes on to
/// yt-dlp, so nothing else in what was typed can change what it does.
pub fn video_id(link: &str) -> Result<String, String> {
    let wrong = || "유튜브 영상 링크를 넣어 주세요".to_string();
    let link = link.trim();
    let rest = match link.split_once("://") {
        Some((s, rest)) if s.eq_ignore_ascii_case("https") || s.eq_ignore_ascii_case("http") => rest,
        Some(_) => return Err(wrong()),
        None => link,
    };
    let rest = rest.split('#').next().unwrap_or("");
    let (place, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (host, path) = place.split_once('/').unwrap_or((place, ""));
    let mut parts = path.split('/').filter(|p| !p.is_empty());
    let id = match host.to_ascii_lowercase().as_str() {
        "youtu.be" | "www.youtu.be" => parts.next(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com" | "www.youtube-nocookie.com" => match parts.next() {
            Some("shorts" | "live" | "embed" | "v") => parts.next(),
            Some("watch") => query.split('&').find_map(|q| q.strip_prefix("v=")),
            Some("playlist") => return Err("재생 목록 말고 영상 하나의 링크를 넣어 주세요".into()),
            _ => None,
        },
        _ => None,
    };
    let fits = |id: &&str| id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    id.filter(fits).map(String::from).ok_or_else(wrong)
}

/// A program on the PATH in `env`, or among winget's links, which a PATH
/// may not have yet.
fn find(env: &Env, name: &str) -> Option<PathBuf> {
    let get = |name: &str| env.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str());
    let links = get("LOCALAPPDATA").map(|l| Path::new(l).join(r"Microsoft\WinGet\Links"));
    std::env::split_paths(get("PATH").unwrap_or(""))
        .chain(links)
        .filter(|d| d.is_absolute()) // never one in the current directory
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

pub struct Tools {
    pub yt_dlp: PathBuf,
    pub ffmpeg: PathBuf,
}

/// Both programs, or the winget package that brings what is missing
/// (yt-dlp's brings ffmpeg along).
pub fn tools(env: &Env) -> Result<Tools, &'static str> {
    let yt_dlp = find(env, "yt-dlp.exe").ok_or("yt-dlp.yt-dlp")?;
    let ffmpeg = find(env, "ffmpeg.exe").ok_or("yt-dlp.FFmpeg")?;
    Ok(Tools { yt_dlp, ffmpeg })
}

const PROGRESS: &str = "bashtab-progress:";
const FILE: &str = "bashtab-file:";

/// What yt-dlp is told. It works in `temp`, so that only a finished file
/// gets into `out`.
pub fn args(format: Format, ffmpeg: &Path, out: &Path, temp: &Path, id: &str) -> Vec<String> {
    let (pick, kind) = match format {
        Format::Mp3 => ("bestaudio/best", "mp3"),
        // already AAC on YouTube, so it is not compressed again
        Format::M4a => ("bestaudio[ext=m4a]/bestaudio/best", "m4a"),
    };
    let mut args: Vec<String> = [
        "--ignore-config", "--no-playlist", "--match-filters", "!is_live", "--encoding", "utf-8", "--color", "never",
        "-x", "--audio-quality", "0", "--embed-metadata", "--embed-thumbnail", "--windows-filenames",
        "-o", "%(title).150B [%(id)s].%(ext)s", "--progress", "--newline", "-f", pick, "--audio-format", kind,
    ]
    .map(String::from)
    .into();
    args.extend([
        "--progress-template".into(), format!("download:{PROGRESS}%(progress._percent_str)s"),
        "--print".into(), format!("after_move:{FILE}%(filepath)s"),
        "--ffmpeg-location".into(), ffmpeg.to_string_lossy().into_owned(),
        "-P".into(), format!("home:{}", out.display()),
        "-P".into(), format!("temp:{}", temp.display()),
        "--".into(), format!("https://www.youtube.com/watch?v={id}"),
    ]);
    args
}

/// Read what yt-dlp prints until it ends: `percent` hears how far it is.
/// Returns the file it made.
pub fn follow(out: impl Read, mut percent: impl FnMut(u32)) -> Option<PathBuf> {
    let mut file = None;
    let mut last = None;
    let mut out = BufReader::new(out);
    let mut buf = Vec::new();
    while out.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
        let line = decode(&buf);
        let line = line.trim();
        if let Some(p) = line.strip_prefix(PROGRESS) {
            let now = p.trim().trim_end_matches('%').parse::<f32>().ok().map(|p| p as u32);
            if now.is_some() && now != last {
                last = now;
                percent(now.unwrap_or(0));
            }
        } else if let Some(f) = line.strip_prefix(FILE) {
            file = Some(PathBuf::from(f));
        }
        buf.clear();
    }
    file
}

/// Why it failed, from what yt-dlp printed as errors.
pub fn failure(err: &str) -> String {
    let line = err.lines().map(str::trim).rfind(|l| l.starts_with("ERROR:")).or(err.lines().map(str::trim).rfind(|l| !l.is_empty()));
    let line: String = line.unwrap_or("알 수 없는 오류").chars().filter(|c| !c.is_control()).take(300).collect();
    let has = |words: &[&str]| words.iter().any(|w| line.contains(w));
    let why = if has(&["Private video"]) {
        "비공개 영상이에요."
    } else if has(&["confirm your age", "not a bot", "members-only", "Join this channel"]) {
        "로그인해야 볼 수 있는 영상이거나, 유튜브가 지금 이 PC의 요청을 막았어요."
    } else if has(&["getaddrinfo", "timed out", "Failed to resolve", "Connection refused"]) {
        "인터넷 연결을 확인해 주세요."
    } else if has(&["Video unavailable", "This video is not available", "has been removed"]) {
        "없어졌거나 이 지역에서 볼 수 없는 영상이에요."
    } else {
        "유튜브가 바뀌어서 yt-dlp를 업데이트해야 할 수도 있어요.\n(winget으로 설치했다면 winget upgrade yt-dlp.yt-dlp)"
    };
    format!("{why}\n\n{line}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_video_in_a_link() {
        for link in [
            "https://www.youtube.com/watch?v=abc-DEF_123",
            " https://youtu.be/abc-DEF_123?si=xyz ",
            "youtube.com/watch?list=PL1&v=abc-DEF_123&t=10s#x",
            "https://m.youtube.com/shorts/abc-DEF_123",
            "https://music.youtube.com/watch?v=abc-DEF_123&list=RD",
            "HTTPS://WWW.YouTube.com/live/abc-DEF_123?feature=share",
        ] {
            assert_eq!(video_id(link).as_deref(), Ok("abc-DEF_123"), "{link}");
        }
        for link in [
            "", "abc-DEF_123", "--exec=calc", "https://example.com/watch?v=abc-DEF_123", "file://youtube.com/watch?v=abc-DEF_123",
            "https://youtube.com.example.com/watch?v=abc-DEF_123", "https://youtu.be/short", "https://youtu.be/abc%DEF_123",
            "https://www.youtube.com/@channel", "https://www.youtube.com/playlist?list=PL1",
        ] {
            assert!(video_id(link).is_err(), "{link}");
        }
    }

    #[test]
    fn follows_what_yt_dlp_prints() {
        let out = "bashtab-progress:  0.0%\r\nbashtab-progress: 41.7%\nbashtab-progress: 41.9%\nother\nbashtab-progress:100.0%\nbashtab-file:C:\\음악\\노래 [abc].mp3\r\n";
        let mut seen = Vec::new();
        assert_eq!(follow(out.as_bytes(), |p| seen.push(p)), Some(PathBuf::from("C:\\음악\\노래 [abc].mp3")));
        assert_eq!(seen, [0, 41, 100]);
        assert_eq!(follow(&b""[..], |_| {}), None);
    }

    #[test]
    fn link_comes_last_as_a_plain_argument() {
        let a = args(Format::M4a, Path::new("f"), Path::new("o"), Path::new("t"), "abc-DEF_123");
        assert_eq!(a[a.len() - 2..], ["--", "https://www.youtube.com/watch?v=abc-DEF_123"]);
        assert_eq!(a[0], "--ignore-config");
    }

    #[test]
    fn explains_failures() {
        assert!(failure("WARNING: x\nERROR: [youtube] a: Private video. Sign in\n").starts_with("비공개"));
        assert!(failure("ERROR: [youtube] a: Sign in to confirm you’re not a bot").starts_with("로그인"));
        let m = failure("ERROR: something new");
        assert!(m.contains("업데이트") && m.contains("something new"), "{m}");
        assert!(failure("").contains("알 수 없는 오류"));
    }

    #[test]
    fn says_which_package_is_missing() {
        let dir = std::env::temp_dir().join(format!("bashtab-audio-tools-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let env: Env = vec![("Path".into(), dir.to_string_lossy().into_owned())];
        assert_eq!(tools(&env).err(), Some("yt-dlp.yt-dlp"));
        std::fs::write(dir.join("yt-dlp.exe"), "").unwrap();
        assert_eq!(tools(&env).err(), Some("yt-dlp.FFmpeg"));
        std::fs::write(dir.join("ffmpeg.exe"), "").unwrap();
        assert!(tools(&env).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
