//! What ctx reads from a Claude Code transcript: a title for the session, so a session that has
//! ended can be told apart from the others by more than its ID.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;

/// How much of the start of a transcript is read, where the first prompt is.
const HEAD_BYTES: u64 = 256 * 1024;
/// How much of the end is read, where Claude appends the latest titles.
const TAIL_BYTES: u64 = 64 * 1024;
/// The longest title shown, in characters.
const MAX_TITLE: usize = 80;

/// The session's title from its transcript file: the name the user gave it, the title Claude
/// gave it, or its first prompt. Reads at most the first and last few hundred kilobytes.
pub fn read_title(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let head = read_text(&mut file, 0, HEAD_BYTES.min(len))?;
    let tail = if len > HEAD_BYTES {
        let start = len.saturating_sub(TAIL_BYTES).max(HEAD_BYTES);
        read_text(&mut file, start, len - start)?
    } else {
        String::new()
    };
    title(&head, &tail)
}

fn read_text(file: &mut File, start: u64, len: u64) -> Option<String> {
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(len).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The title from the start and end of a transcript. A line cut off at either edge does not
/// parse and is skipped.
fn title(head: &str, tail: &str) -> Option<String> {
    let records = |text: &str| -> Vec<Value> {
        text.lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    };
    let (head, tail) = (records(head), records(tail));
    let latest = |kind: &str, field: &str| {
        tail.iter()
            .rev()
            .chain(head.iter().rev())
            .filter(|r| r["type"] == kind)
            .find_map(|r| r[field].as_str().and_then(one_line))
    };
    latest("custom-title", "customTitle")
        .or_else(|| latest("ai-title", "aiTitle"))
        .or_else(|| head.iter().find_map(prompt))
}

/// The text of a prompt the user typed. Claude also records commands, their output and other
/// harness messages as user turns; those are marked as meta or wrapped in a tag, and are skipped.
fn prompt(record: &Value) -> Option<String> {
    if record["type"] != "user" || record["isMeta"] == true {
        return None;
    }
    let content = &record["message"]["content"];
    let text = match content {
        Value::String(s) => s.as_str(),
        Value::Array(blocks) => blocks
            .iter()
            .find(|b| b["type"] == "text")
            .and_then(|b| b["text"].as_str())?,
        _ => return None,
    };
    if text.trim_start().starts_with('<') {
        return None;
    }
    one_line(text)
}

/// The first non-empty line of `text`, shortened to `MAX_TITLE` characters.
fn one_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    if line.chars().count() <= MAX_TITLE {
        return Some(line.to_string());
    }
    let cut: String = line.chars().take(MAX_TITLE - 1).collect();
    Some(format!("{}…", cut.trim_end()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(records: &[Value]) -> String {
        records
            .iter()
            .map(|r| r.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn user(content: Value) -> Value {
        serde_json::json!({ "type": "user", "message": { "role": "user", "content": content } })
    }

    #[test]
    fn the_first_typed_prompt_names_a_session_without_a_title() {
        let head = lines(&[
            serde_json::json!({ "type": "user", "isMeta": true,
                "message": { "content": "Caveat: the command below" } }),
            user("<command-name>/clear</command-name>".into()),
            user(
                serde_json::json!([{ "type": "text", "text": "\n  Fix the parser\nand test it" }]),
            ),
            user("A later prompt".into()),
        ]);
        assert_eq!(title(&head, ""), Some("Fix the parser".into()));
    }

    #[test]
    fn a_title_wins_over_the_prompt_and_the_users_name_over_claudes() {
        let head = lines(&[
            serde_json::json!({ "type": "ai-title", "aiTitle": "First guess" }),
            user("Fix the parser".into()),
        ]);
        assert_eq!(title(&head, ""), Some("First guess".into()));
        let tail = lines(&[serde_json::json!({ "type": "ai-title", "aiTitle": "Parser fix" })]);
        assert_eq!(title(&head, &tail), Some("Parser fix".into()));
        let named = lines(&[serde_json::json!({ "type": "custom-title", "customTitle": "Mine" })]);
        assert_eq!(title(&named, &tail), Some("Mine".into()));
    }

    #[test]
    fn a_line_cut_off_at_the_edge_is_skipped_and_long_titles_are_shortened() {
        let long = "word ".repeat(40);
        let head = format!(
            "{{\"type\":\"ai-tit\n{}",
            lines(&[user(long.clone().into())])
        );
        let shown = title(&head, "").unwrap();
        assert_eq!(shown.chars().count(), MAX_TITLE);
        assert!(shown.ends_with('…') && long.starts_with(shown.trim_end_matches('…')));
        assert_eq!(title("", ""), None);
    }

    #[test]
    fn read_title_reads_the_start_and_end_of_a_large_file() {
        let dir = std::env::temp_dir().join(format!("ctx-transcript-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.jsonl");
        let filler = lines(&vec![user("<x/>".into()); 8000]);
        let text = format!(
            "{}\n{filler}\n{}\n",
            lines(&[user("Fix the parser".into())]),
            lines(&[serde_json::json!({ "type": "ai-title", "aiTitle": "Parser fix" })]),
        );
        assert!(text.len() as u64 > HEAD_BYTES);
        std::fs::write(&path, text).unwrap();
        assert_eq!(read_title(&path), Some("Parser fix".into()));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(read_title(&path), None);
    }
}
