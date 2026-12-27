//! A session's title, from the start and end of its transcript.

/// How much of a transcript's start and end is searched.
pub(super) const REACH: usize = 1 << 16;
const MAX_CHARS: usize = 60;

/// The last title the user gave, else the last one Claude generated, a summary, or the first
/// prompt. Shortened for display.
pub(super) fn title(head: &str, tail: &str) -> Option<String> {
    let filled = |text: Option<String>| text.filter(|text| !text.is_empty());
    let last = |key| filled(last_field(tail, key)).or_else(|| filled(last_field(head, key)));
    // Only summary lines: others have a "summary" key too
    let summary = || {
        head.split('\n')
            .find(|line| line.starts_with(r#"{"type":"summary""#))
    };
    let title = last("customTitle")
        .or_else(|| last("aiTitle"))
        .or_else(|| filled(last_field(summary()?, "summary")))
        .or_else(|| first_prompt(head))?;
    let mut chars = title.char_indices();
    Some(match chars.nth(MAX_CHARS) {
        Some((end, _)) => format!("{}...", &title[..end]),
        None => title,
    })
}

/// The last value of a string field, found without parsing (the text can start within a line).
fn last_field(text: &str, key: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut found = None;
    for pattern in [format!("\"{key}\":\""), format!("\"{key}\": \"")] {
        let finder = memchr::memmem::Finder::new(&pattern);
        let mut from = 0;
        while let Some(at) = bytes.get(from..).and_then(|rest| finder.find(rest)) {
            let start = from + at + pattern.len();
            let mut end = start;
            while end < bytes.len() && bytes[end] != b'"' {
                end += if bytes[end] == b'\\' { 2 } else { 1 };
            }
            if end < bytes.len() {
                let raw = &text[start..end];
                let quoted = &text[start - 1..=end];
                found = Some(serde_json::from_str(quoted).unwrap_or_else(|_| raw.to_owned()));
            }
            from = end + 1;
        }
    }
    found
}

fn first_prompt(head: &str) -> Option<String> {
    let has = |line: &str, key: &str, value: &str| {
        line.contains(&format!("\"{key}\":{value}"))
            || line.contains(&format!("\"{key}\": {value}"))
    };
    let mut command = None;
    for line in head.split('\n') {
        if !has(line, "type", "\"user\"")
            || line.contains("\"tool_result\"")
            || has(line, "isMeta", "true")
            || has(line, "isCompactSummary", "true")
        {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if entry["type"] != "user" {
            continue;
        }
        let content = &entry["message"]["content"];
        let blocks = content.as_array().map_or(&[][..], Vec::as_slice);
        let texts = blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str());
        for text in content.as_str().into_iter().chain(texts) {
            let text = text.replace('\n', " ");
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            if let Some((_, rest)) = text.split_once("<command-name>")
                && let Some((name, _)) = rest.split_once("</command-name>")
            {
                command = command.or_else(|| (!name.is_empty()).then(|| name.to_owned()));
                continue;
            }
            if !is_generated(text) {
                return Some(text.to_owned());
            }
        }
    }
    command
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

/// Whether Claude Code wrote a "prompt" itself.
fn is_generated(text: &str) -> bool {
    let within =
        |tag: &str| text.starts_with(&format!("<{tag}>")) && text.ends_with(&format!("</{tag}>"));
    [
        "<local-command-stdout>",
        "<session-start-hook>",
        "<tick>",
        "<goal>",
    ]
    .iter()
    .any(|start| text.starts_with(start))
        || text
            .strip_prefix("[Request interrupted by user")
            .is_some_and(|rest| rest.contains(']'))
        || within("ide_opened_file")
        || within("ide_selection")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_the_users_title() {
        let head = concat!(
            r#"{"type":"user","message":{"content":"<command-name>/clear</command-name>"}}"#,
            "\n",
            r#"{"type":"user","message":{"content":[{"type":"text","text":"Fix\nthe \"parser\""}]}}"#,
        );
        assert_eq!(title(head, head).unwrap(), "Fix the \"parser\"");
        let tail = r#"{"aiTitle":"AI"}{"customTitle":"old"}{"customTitle": "m\u00edne"}"#;
        assert_eq!(title(head, tail).unwrap(), "míne");
        assert_eq!(title(head, r#"{"aiTitle":"AI"}"#).unwrap(), "AI");
        assert_eq!(title(r#"{"aiTitle":"cut o"#, r#"{"aiTitle":"cut o\"#), None);
        let long = format!(r#"{{"aiTitle":"{}"}}"#, "é".repeat(61));
        assert_eq!(title("", &long).unwrap(), format!("{}...", "é".repeat(60)));
    }
}
