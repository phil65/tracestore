//! What Codex tells the model in the user's name: instructions, the environment, notices.
//! As Codex itself recognizes it (`core/src/context/contextual_user_message.rs`).

use super::raw::Block;

/// The start and end of such texts.
const MARKED: [(&str, &str); 12] = [
    ("# AGENTS.md instructions", "</INSTRUCTIONS>"),
    ("<user_instructions>", "</user_instructions>"),
    ("<environment_context>", "</environment_context>"),
    (
        "<agent_message_board_notification>",
        "</agent_message_board_notification>",
    ),
    ("<skill>", "</skill>"),
    ("<user_shell_command>", "</user_shell_command>"),
    ("<turn_aborted>", "</turn_aborted>"),
    ("<subagent_notification>", "</subagent_notification>"),
    ("<codex_internal_context", "</codex_internal_context>"),
    ("<goal_context>", "</goal_context>"),
    ("<recommended_plugins>", "</recommended_plugins>"),
    ("<hook_prompt", "</hook_prompt>"),
];

const WARNINGS: [&str; 3] = [
    "Warning: The maximum number of unified exec processes you can keep open is",
    "Warning: apply_patch was requested via ",
    "Warning: Your account was flagged for potentially high-risk cyber activity",
];

/// Whether a message with the role "user" isn't the user's.
pub(super) fn is_context(content: &[Block<'_>]) -> bool {
    content
        .iter()
        .filter_map(|block| block.text.as_deref())
        .any(is_context_text)
}

fn is_context_text(text: &str) -> bool {
    let text = text.trim();
    let starts = |marker: &str| {
        text.get(..marker.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(marker))
    };
    let ends = |marker: &str| {
        text.len()
            .checked_sub(marker.len())
            .and_then(|at| text.get(at..))
            .is_some_and(|end| end.eq_ignore_ascii_case(marker))
    };
    MARKED.iter().any(|(start, end)| starts(start) && ends(end))
        || WARNINGS.iter().any(|warning| text.starts_with(warning))
        || text
            .strip_prefix("<external_")
            .and_then(|rest| rest.split_once('>'))
            .is_some_and(|(key, rest)| rest.ends_with(&format!("</external_{key}>")))
}

/// The pieces of a prompt without the labels around its images and audio.
pub(super) fn without_labels<'b, 'a>(
    content: &'b [Block<'a>],
) -> impl Iterator<Item = &'b Block<'a>> {
    let is_media = |block: &Block<'_>| {
        block.text.is_none()
            && (block.image_url.is_some() || block.audio_url.is_some() || block.file_id.is_some())
    };
    content.iter().enumerate().filter_map(move |(at, block)| {
        let Some(text) = block.text.as_deref() else {
            return Some(block);
        };
        let opens = (text.starts_with("<image") || text.starts_with("<audio"))
            && text.ends_with('>')
            && content.get(at + 1).is_some_and(is_media);
        let closes = matches!(text, "</image>" | "</audio>")
            && at
                .checked_sub(1)
                .is_some_and(|before| is_media(&content[before]));
        (!opens && !closes).then_some(block)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_context_from_prompts() {
        assert!(is_context_text(
            "# AGENTS.md instructions for /a\n\n<INSTRUCTIONS>\nx\n</INSTRUCTIONS>"
        ));
        assert!(is_context_text(
            " <environment_context>x</environment_context>\n"
        ));
        assert!(is_context_text("<external_ide>x</external_ide>"));
        assert!(!is_context_text("<external_ide>x</external_other>"));
        assert!(!is_context_text("What is <environment_context>?"));
        assert!(!is_context_text("<skill> is a tag"));
        assert!(!is_context_text("ä"));
    }
}
