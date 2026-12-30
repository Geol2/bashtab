//! Folders in the two server lists (~/.ssh/config and desktops.txt): a comment
//! line `# 폴더: 이름` puts the servers below it in that folder, up to the next
//! such line. ssh and older versions of bashtab skip it as a comment.
//! Commands are grouped the same way, by `# 그룹: 이름`.

/// The folder a line starts: "" ends the one before. None for other lines.
pub fn heading(line: &str) -> Option<String> {
    marked(line, "폴더:").map(str::to_string)
}

/// What follows `key` in a comment line that starts with it.
pub fn marked<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = line.trim_start_matches('\u{feff}').trim_start().strip_prefix('#')?;
    Some(rest.trim_start().strip_prefix(key)?.trim())
}

/// The folder the text ends in, where a server added at the end would go.
fn last(text: &str) -> String {
    text.lines().rev().find_map(heading).unwrap_or_default()
}

/// What to write before a server appended to `text` so it lands in `folder`.
pub fn lead(text: &str, folder: &str) -> String {
    if last(text) == folder {
        String::new()
    } else {
        format!("# 폴더: {folder}").trim_end().to_string() + "\n"
    }
}

/// A folder name that fits on its line. The error is in words for the user.
pub fn check(folder: &str) -> Result<(), String> {
    if folder.contains(char::is_control) {
        return Err("폴더 이름에 쓸 수 없는 글자가 있어요".into());
    }
    Ok(())
}

/// Put servers of the same folder together: folders in the order they first
/// appear, servers outside any folder at the end.
pub fn arrange<T>(list: Vec<T>, folder: impl Fn(&T) -> &str) -> Vec<T> {
    let mut order: Vec<String> = Vec::new();
    for s in &list {
        if !folder(s).is_empty() && !order.iter().any(|o| o == folder(s)) {
            order.push(folder(s).to_string());
        }
    }
    let mut list = list;
    list.sort_by_key(|s| order.iter().position(|o| o == folder(s)).unwrap_or(order.len()));
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_headings() {
        for (line, want) in [
            ("# 폴더: 회사/ERP", Some("회사/ERP")), ("\u{feff}#폴더:집 \r", Some("집")), ("# 폴더:", Some("")),
            ("# 폴더로 묶으려면", None), ("폴더: x", None), ("Host x # 폴더: y", None), ("", None),
        ] {
            assert_eq!(heading(line).as_deref(), want, "{line:?}");
        }
    }

    #[test]
    fn a_heading_is_written_only_when_the_folder_changes() {
        assert_eq!(lead("", ""), "");
        assert_eq!(lead("", "A"), "# 폴더: A\n");
        assert_eq!(lead("# 폴더: A\nx\n", "A"), "");
        assert_eq!(lead("# 폴더: A\nx\n", ""), "# 폴더:\n");
        assert_eq!(heading(lead("# 폴더: A\n", "").trim_end()), Some(String::new()));
        assert!(check("a\nHost x").is_err());
    }

    #[test]
    fn arranges_by_folder_and_keeps_the_order_inside() {
        let list = vec![("a", ""), ("b", "B"), ("c", "C"), ("d", "B"), ("e", "")];
        let names: Vec<&str> = arrange(list, |s| s.1).into_iter().map(|s| s.0).collect();
        assert_eq!(names, ["b", "d", "c", "a", "e"]);
    }
}
