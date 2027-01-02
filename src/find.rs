//! Finds a command by what the user wants to do, in their own words
//! (recipes.txt). Works offline, on a list built into the program.

use std::sync::OnceLock;

use crate::app::Profile;
use crate::server_groups::marked;

const RECIPES: &str = include_str!("../recipes.txt");

/// Something to do, and the command for it in each kind of shell.
#[derive(Default)]
pub(crate) struct Recipe {
    pub(crate) name: &'static str,
    pub(crate) group: &'static str,
    words: &'static str, // other ways to say it
    pub(crate) help: &'static str,
    pub(crate) caution: &'static str, // empty when there is nothing to lose
    any: Option<&'static str>,
    git_bash: Option<&'static str>,
    linux: Option<&'static str>,
    wsl: Option<&'static str>,
    #[cfg(test)]
    mac: Option<&'static str>, // only the Mac app (mac/) shows these
}

impl Recipe {
    /// The command as written in recipes.txt, or None if this shell has none.
    pub(crate) fn command(&self, shell: &Profile) -> Option<&'static str> {
        match shell {
            Profile::GitBash => self.git_bash.or(self.any),
            Profile::Wsl(_) => self.wsl.or(self.linux).or(self.any),
            Profile::Ssh(_) => self.linux.or(self.any),
            Profile::Sftp(_) => None, // not a shell
        }
    }
}

/// Split a command at its ‹blank›: before, what goes in it, after.
pub(crate) fn blank(command: &str) -> Option<(&str, &str, &str)> {
    let (before, rest) = command.split_once('‹')?;
    let (what, after) = rest.split_once('›')?;
    Some((before, what, after))
}

/// What to type for `command`: the blank left empty, with the cursor moved
/// back into it by Left keys. Ctrl+B would be shorter, but is tmux's prefix.
pub(crate) fn keys(command: &str) -> String {
    match blank(command) {
        Some((before, _, after)) => format!("{before}{after}{}", "\x1b[D".repeat(after.chars().count())),
        None => command.to_string(),
    }
}

fn parse(text: &'static str) -> Vec<Recipe> {
    let mut out: Vec<Recipe> = Vec::new();
    let mut group = "";
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.starts_with('#') {
            group = marked(line, "그룹:").unwrap_or(group);
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            out.push(Recipe { name, group, ..Recipe::default() });
            continue;
        }
        let (Some(r), Some((key, value))) = (out.last_mut(), line.split_once(':')) else { continue };
        let value = value.trim();
        match key {
            "찾는 말" => r.words = value,
            "설명" => r.help = value,
            "주의" => r.caution = value,
            "명령" => r.any = Some(value),
            "Git Bash" => r.git_bash = Some(value),
            "리눅스" => r.linux = Some(value),
            "WSL" => r.wsl = Some(value),
            #[cfg(test)]
            "맥" => r.mac = Some(value),
            _ => {}
        }
    }
    out
}

fn recipes() -> &'static [Recipe] {
    static LIST: OnceLock<Vec<Recipe>> = OnceLock::new();
    LIST.get_or_init(|| parse(RECIPES))
}

/// The recipes that work in `shell` by group, in the file's order.
pub(crate) fn groups(shell: &Profile) -> Vec<(&'static str, Vec<&'static Recipe>)> {
    recipes()
        .chunk_by(|a, b| a.group == b.group)
        .map(|g| (g[0].group, g.iter().filter(|r| r.command(shell).is_some()).collect::<Vec<_>>()))
        .filter(|(_, g)| !g.is_empty())
        .collect()
}

/// Lower case without blanks, so "큰파일" and "큰 파일" are the same.
fn squeeze(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect()
}

/// How well one word of the question fits a recipe, 0 to 10.
fn fit(name: &str, words: &str, command: &str, w: &str) -> f32 {
    if name.contains(w) {
        10.0
    } else if words.contains(w) {
        8.0
    } else if command.contains(w) {
        5.0
    } else {
        0.0
    }
}

/// Words that say nothing about what to do.
const FILLER: [&str; 24] = [
    "싶어", "싶어요", "싶은데", "싶다", "하고", "하는", "하기", "법", "방법", "어떻게", "좀", "해줘", "보여줘", "알려줘", "명령", "명령어",
    "내", "이", "그", "수", "있는", "있어", "뭐야", "the",
];

/// Recipes for `query` that work in `shell`, best first.
pub(crate) fn search(query: &str, shell: &Profile) -> Vec<&'static Recipe> {
    // letters still being typed (ㅍ, before 포) match nothing yet
    let clean: String = query.chars().map(|c| if ('ㄱ'..='ㅣ').contains(&c) || "\"'?!,".contains(c) { ' ' } else { c }).collect();
    let mut words: Vec<String> = clean.split_whitespace().map(str::to_lowercase).collect();
    if words.iter().any(|w| !FILLER.contains(&w.as_str())) {
        words.retain(|w| !FILLER.contains(&w.as_str()));
    }
    let list: Vec<(&Recipe, String, String, String)> = recipes()
        .iter()
        .filter_map(|r| Some((r, squeeze(r.name), squeeze(r.words), squeeze(r.command(shell)?))))
        .collect();
    // two words written as one (숨김파일)
    let known = |w: &str| list.iter().any(|(_, name, words, cmd)| fit(name, words, cmd, w) > 0.0);
    words = words
        .into_iter()
        .flat_map(|w| {
            let cut = w.char_indices().map(|(i, _)| i).skip(2).find(|&i| w[i..].chars().count() > 1 && known(&w[..i]) && known(&w[i..]));
            match cut.filter(|_| !known(&w)) {
                Some(i) => vec![w[..i].to_string(), w[i..].to_string()],
                None => vec![w],
            }
        })
        .collect();
    let mut scores = vec![0.0f32; list.len()];
    for w in &words {
        // Korean endings change (파일을, 지우는): shorten the word until it
        // is found somewhere, but keep more than half of it
        let bare = ["을", "를", "에서", "으로"].iter().find_map(|p| w.strip_suffix(p));
        let chars: Vec<char> = bare.filter(|b| b.chars().count() > 1).unwrap_or(w).chars().collect();
        let korean = chars.iter().any(|c| ('가'..='힣').contains(c));
        let shortest = if korean { chars.len() / 2 + 1 } else { chars.len() };
        for n in (shortest.min(chars.len())..=chars.len()).rev() {
            let stem: String = chars[..n].iter().collect();
            let fits: Vec<f32> = list.iter().map(|(_, name, words, cmd)| fit(name, words, cmd, &stem)).collect();
            let found = fits.iter().filter(|&&f| f > 0.0).count();
            if found > 0 {
                // a word that few recipes have says more
                let weight = (1.0 + list.len() as f32 / found as f32).ln() * n as f32 / chars.len() as f32;
                for (s, f) in scores.iter_mut().zip(fits) {
                    *s += f * weight;
                }
                break;
            }
        }
    }
    let best = scores.iter().copied().fold(0.0, f32::max);
    let mut found: Vec<(f32, &Recipe)> = scores.into_iter().zip(list).filter(|(s, _)| *s > 0.0 && *s >= best * 0.45).map(|(s, l)| (s, l.0)).collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0)); // stable: ties stay in the file's order
    found.into_iter().map(|(_, r)| r).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wsl() -> Profile {
        Profile::Wsl("Ubuntu".into())
    }

    fn ssh() -> Profile {
        Profile::Ssh("server".into())
    }

    #[test]
    fn recipes_are_complete() {
        let blocks = RECIPES.lines().filter(|l| l.starts_with('[')).count();
        assert_eq!(recipes().len(), blocks);
        for l in RECIPES.lines().filter(|l| !l.is_empty() && !l.starts_with(['#', '['])) {
            let key = l.split_once(": ").map(|(k, _)| k);
            assert!(matches!(key, Some("찾는 말" | "설명" | "주의" | "명령" | "Git Bash" | "리눅스" | "WSL" | "맥" | "맥 설명")), "{l}");
        }
        for r in recipes() {
            assert!(!r.group.is_empty(), "{}", r.name);
            assert!(!r.words.is_empty() && !r.help.is_empty(), "{}", r.name);
            let cmds: Vec<_> = [r.any, r.git_bash, r.linux, r.wsl, r.mac].into_iter().flatten().collect();
            assert!(!cmds.is_empty(), "{}", r.name);
            for c in cmds {
                assert_eq!(c.matches('‹').count(), c.matches('›').count(), "{c}");
                assert!(c.matches('‹').count() <= 1, "{c}: one blank at most");
                // the cursor moves back one key a letter, and any shell takes it
                let (before, _, after) = blank(c).unwrap_or((c, "", ""));
                assert!(before.is_ascii() && after.is_ascii(), "{c}");
            }
        }
        // two recipes of one name are for different shells
        for shell in [Profile::GitBash, wsl(), ssh()] {
            let mut names: Vec<_> = recipes().iter().filter(|r| r.command(&shell).is_some()).map(|r| r.name).collect();
            let n = names.len();
            names.sort();
            names.dedup();
            assert_eq!(names.len(), n);
        }
    }

    #[test]
    fn finds_what_people_ask() {
        let mut wrong = Vec::new();
        for (query, name) in [
            ("용량 큰 파일 찾기", "용량 큰 파일 찾기"),
            ("큰파일", "용량 큰 파일 찾기"),
            ("디스크 용량 부족", "디스크 남은 용량 보기"),
            ("포트 쓰는 프로그램 끄기", "포트 쓰는 프로그램 끄기"),
            ("8080 포트 죽이기", "포트 쓰는 프로그램 끄기"),
            ("포트 누가 쓰는지", "포트 쓰는 프로그램 찾기"),
            ("폴더를 지우고 싶어", "폴더 지우기"),
            ("파일 삭제", "파일 지우기"),
            ("파일을 복사하는 방법", "파일 복사하기"),
            ("이름 바꾸기", "이름 바꾸기, 옮기기"),
            ("압축 풀기", "zip 압축 풀기"),
            ("압축", "압축하기"),
            ("한글 깨짐", "깨진 한글 파일을 UTF-8로 바꾸기"),
            ("톰캣 로그 실시간", "로그 실시간으로 보기"),
            ("에러 로그", "로그에서 에러만 보기"),
            ("내 아이피", "내 IP 주소 보기"),
            ("커밋 취소", "마지막 커밋 취소하기"),
            ("깃허브에 올리기", "GitHub에 올리기"),
            ("git push", "GitHub에 올리기"),
            ("깃 되돌리기", "고친 파일 원래대로 되돌리기"),
            ("브랜치 만들기", "새 브랜치 만들기"),
            ("가상환경 켜기", "파이썬 가상환경 켜기"),
            ("파이썬 라이브러리 설치", "파이썬 패키지 설치하기"),
            ("스프링 서버 켜기", "Gradle로 스프링 부트 실행하기"),
            ("jar 실행", "jar 파일 실행하기"),
            ("db 백업", "MySQL 백업하기"),
            ("mysql", "MySQL 접속하기"),
            ("도커 로그", "도커 로그 보기"),
            ("숨김파일", "파일 목록 보기"),
            ("톰캣 끄기", "포트 쓰는 프로그램 끄기"),
            ("예전 명령 다시 보기", "내가 쳤던 명령 찾기"),
            ("메모장으로 열기", "파일 고치기"),
            ("최신 코드 받기", "최신 코드 받기"),
            ("svn 커밋", "svn 커밋하기"),
            ("svn 되돌리기", "svn 고친 파일 원래대로 되돌리기"),
            ("svn 업데이트", "svn 최신 코드 받기"),
            ("컴퓨터가 느려요", "메모리 많이 쓰는 프로그램 보기"),
        ] {
            let found: Vec<_> = search(query, &Profile::GitBash).iter().map(|r| r.name).collect();
            if found.first() != Some(&name) {
                wrong.push(format!("{query}: {found:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn half_typed_words_keep_results() {
        for q in ["포ㅌ", "포트 ㄲ", "용량 큰 팡", "?포트"] {
            assert!(!search(q, &Profile::GitBash).is_empty(), "{q}");
        }
        for q in ["", "  ", "ㅍ", "zzqq", "쀍쀍쀍"] {
            assert!(search(q, &Profile::GitBash).is_empty(), "{q}");
        }
    }

    #[test]
    fn commands_fit_the_shell() {
        let cmd = |q: &str, p: &Profile| search(q, p).first().and_then(|r| r.command(p)).unwrap_or("");
        assert!(cmd("포트 쓰는 프로그램 끄기", &Profile::GitBash).starts_with("taskkill"));
        assert!(cmd("포트 쓰는 프로그램 끄기", &wsl()).starts_with("fuser"));
        assert_eq!(cmd("탐색기로 폴더 열기", &wsl()), "explorer.exe .");
        assert!(!cmd("탐색기로 폴더 열기", &ssh()).contains("explorer"), "no Explorer on a server");
        assert!(search("포트", &Profile::Sftp("server".into())).is_empty());
    }

    #[test]
    fn groups_hold_every_command_once() {
        for shell in [Profile::GitBash, wsl(), ssh()] {
            let all = groups(&shell);
            let mut names: Vec<_> = all.iter().map(|g| g.0).collect();
            assert!(names.contains(&"git") && names.contains(&"svn"));
            names.sort();
            names.dedup();
            assert_eq!(names.len(), all.len(), "a group is in one place");
            let n: usize = all.iter().map(|g| g.1.len()).sum();
            assert_eq!(n, recipes().iter().filter(|r| r.command(&shell).is_some()).count());
        }
        assert!(groups(&Profile::Sftp("server".into())).is_empty());
    }

    #[test]
    fn cursor_goes_into_the_blank() {
        assert_eq!(keys("git status"), "git status");
        assert_eq!(keys("git switch ‹이름›"), "git switch ");
        assert_eq!(keys("rm -i \"‹파일›\""), "rm -i \"\"\x1b[D");
        assert_eq!(keys("fuser -ki ‹포트›/tcp"), "fuser -ki /tcp\x1b[D\x1b[D\x1b[D\x1b[D");
    }
}
