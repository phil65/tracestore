//! A session's title, from the start and end of its transcript.

/// How much of a transcript's start and end is searched.
pub(super) const REACH: usize = 1 << 16;
const MAX_CHARS: usize = 60;

/// The last title the user gave, else the last one Claude generated, a summary, or the first
/// prompt. Shortened for display.
pub(super) fn title(head: &str, tail: &str) -> Option<String> {
    let last = |kind, key| {
        let last = |text: &str| {
            text.split('\n')
                .rev()
                .find_map(|line| field(line, kind, key))
        };
        last(tail).or_else(|| last(head))
    };
    let title = last("custom-title", "customTitle")
        .or_else(|| last("ai-title", "aiTitle"))
        .or_else(|| {
            let mut lines = head.split('\n');
            lines.find_map(|line| field(line, "summary", "summary"))
        })
        .or_else(|| first_prompt(head))?;
    let mut chars = title.char_indices();
    Some(match chars.nth(MAX_CHARS) {
        Some((end, _)) => format!("{}...", &title[..end]),
        None => title,
    })
}

/// The text of a field in a line of this kind. Messages can have such keys too, in the
/// arguments of a tool, say. The line can be cut off: then it's none.
fn field(line: &str, kind: &str, key: &str) -> Option<String> {
    // Long lines are messages: they aren't parsed just to see that
    let start = &line.as_bytes()[..line.len().min(200)];
    memchr::memmem::find(start, kind.as_bytes())?;
    let mut entry: serde_json::Value = serde_json::from_str(line).ok()?;
    if entry["type"] != kind {
        return None;
    }
    match entry[key].take() {
        serde_json::Value::String(text) if !text.is_empty() => Some(text),
        _ => None,
    }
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
        let custom = |title: &str| format!(r#"{{"type":"custom-title","customTitle":{title}}}"#);
        let ai = r#"{"type":"ai-title","aiTitle":"AI"}"#;
        let spaced = r#"{"type": "custom-title", "customTitle": "older"}"#;
        let tail = [spaced, &custom(r#""m\u00edne""#), &custom(r#""""#), ai].join("\n");
        assert_eq!(title(head, &tail).unwrap(), "míne");
        assert_eq!(title(head, spaced).unwrap(), "older");
        let call = r#"{"type":"assistant","message":{"input":{"customTitle":"custom-title"}}}"#;
        assert_eq!(title(head, &format!("{ai}\n{call}")).unwrap(), "AI");
        assert_eq!(title(&ai[..25], &ai[5..]), None);
        let summary = r#"{"type":"summary","summary":"Before","leafUuid":"x"}"#;
        assert_eq!(title(&format!("{summary}\n{head}"), "").unwrap(), "Before");
        let long = ai.replace("AI", &"é".repeat(61));
        assert_eq!(title("", &long).unwrap(), format!("{}...", "é".repeat(60)));
    }
}
