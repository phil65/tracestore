use std::borrow::Cow;

use indexmap::IndexMap;
use jiff::Timestamp;

use super::raw::{Block, Body, Entry};
use crate::text::{decode_base64, timestamp};
use crate::{Author, Content, Message, Part, Role, UrlKind, Usage};

/// A user or assistant line as a message. `tools`: call ID -> name, for the results.
pub(super) fn whole(entry: &Entry<'_>, tools: &IndexMap<&str, &str>) -> Message {
    let time = entry.timestamp.as_deref().and_then(timestamp);
    message(entry, tools, time, text(entry).into_owned())
}

/// Like [`whole`], with what was needed before.
pub(super) fn message(
    entry: &Entry<'_>,
    tools: &IndexMap<&str, &str>,
    timestamp: Option<Timestamp>,
    text: String,
) -> Message {
    let role = role(entry);
    let assistant = role == Role::Assistant;
    let raw = entry.message.as_ref();
    let parts = match raw.map_or(&Body::None, |m| &m.content) {
        Body::None => Vec::new(),
        Body::Text(text) => vec![Part::Text(text.to_string())],
        Body::Blocks(blocks) if assistant => blocks.iter().filter_map(answer_part).collect(),
        Body::Blocks(blocks) => blocks
            .iter()
            .filter_map(|b| prompt_part(b, tools))
            .collect(),
    };
    let answer = raw.filter(|_| assistant);
    Message {
        id: entry.id().to_owned(),
        parent_id: entry.parent().map(str::to_owned),
        role,
        author: author(entry),
        timestamp,
        model: answer.and_then(|m| m.model.as_deref()).map(str::to_owned),
        stop_reason: answer
            .and_then(|m| m.stop_reason.as_deref())
            .map(str::to_owned),
        usage: if assistant {
            usage(entry)
        } else {
            Usage::default()
        },
        text,
        parts,
    }
}

fn author(entry: &Entry<'_>) -> Option<Author> {
    if entry.is("assistant") {
        return Some(Author::Agent);
    }
    let kind = entry
        .origin
        .as_ref()
        .and_then(|origin| origin.kind.as_deref());
    match (kind, entry.prompt_source.as_deref()) {
        (Some("human"), Some("typed" | "queued")) => Some(Author::Person),
        // The SDK can be driving a client for a person or another agent.
        (Some("human"), _) => None,
        (Some("peer"), _) => Some(Author::Agent),
        (Some("task-notification" | "auto-continuation"), _) => Some(Author::Program),
        _ if entry.is_meta || entry.is_compact_summary => Some(Author::Program),
        _ if entry.blocks().iter().any(|b| b.is("tool_result")) => Some(Author::Program),
        _ => None,
    }
}

pub(super) fn role(entry: &Entry<'_>) -> Role {
    if entry.is("assistant") {
        Role::Assistant
    } else {
        Role::User
    }
}

pub(super) fn usage(entry: &Entry<'_>) -> Usage {
    entry
        .message
        .as_ref()
        .and_then(|m| m.usage)
        .map(Usage::from)
        .unwrap_or_default()
}

fn filled<'a>(text: &'a Option<Cow<'_, str>>) -> Option<&'a str> {
    text.as_deref().filter(|text| !text.is_empty())
}

/// A message as text, for display: what was said and thought.
pub(super) fn text<'e>(entry: &'e Entry<'_>) -> Cow<'e, str> {
    let blocks = match entry.message.as_ref().map(|m| &m.content) {
        Some(Body::Text(text)) => return Cow::Borrowed(text),
        Some(Body::Blocks(blocks)) => blocks,
        _ => return Cow::Borrowed(""),
    };
    let mut pieces = blocks
        .iter()
        .filter_map(|block| match block.kind.as_deref()? {
            "text" => filled(&block.text).map(Cow::Borrowed),
            "thinking" => {
                let text = filled(&block.thinking)?;
                Some(Cow::Owned(format!("<thinking>\n{text}\n</thinking>")))
            }
            _ => None,
        });
    let Some(mut shown) = pieces.next() else {
        return Cow::Borrowed("");
    };
    for piece in pieces {
        let shown = shown.to_mut();
        shown.push('\n');
        shown.push_str(&piece);
    }
    shown
}

fn answer_part(block: &Block<'_>) -> Option<Part> {
    match block.kind.as_deref()? {
        "text" => Some(Part::Text(filled(&block.text)?.to_owned())),
        "thinking" => Some(Part::Thinking {
            text: filled(&block.thinking)?.to_owned(),
            signature: Some(block.signature.as_deref().unwrap_or_default().to_owned()),
        }),
        "tool_use" => Some(Part::ToolCall {
            id: filled(&block.id)?.to_owned(),
            name: filled(&block.name)?.to_owned(),
            args: match block.input.as_ref().map(sonic_rs::LazyValue::as_raw_str) {
                Some(raw) if raw.starts_with('{') => raw.to_owned(),
                _ => "{}".to_owned(),
            },
        }),
        _ => None,
    }
}

fn prompt_part(block: &Block<'_>, tools: &IndexMap<&str, &str>) -> Option<Part> {
    match block.kind.as_deref()? {
        "text" => Some(Part::Text(filled(&block.text)?.to_owned())),
        "image" => Some(Part::Content(vec![image(block)?])),
        "document" => Some(Part::Content(document(block)).filter_empty()?),
        "tool_result" => {
            let call_id = filled(&block.tool_use_id)?;
            Some(Part::ToolResult {
                call_id: call_id.to_owned(),
                name: tools.get(call_id).copied().unwrap_or_default().to_owned(),
                content: match &block.content {
                    Body::None => Vec::new(),
                    Body::Text(text) => vec![Content::Text(text.to_string())],
                    Body::Blocks(items) => contents(items),
                },
                is_error: block.is_error,
            })
        }
        _ => None,
    }
}

impl Part {
    fn filter_empty(self) -> Option<Self> {
        match &self {
            Self::Content(items) if items.is_empty() => None,
            _ => Some(self),
        }
    }
}

/// The text and images among `items`. Other kinds, such as references to tools that a search
/// loaded, are no content.
fn contents(items: &[Block<'_>]) -> Vec<Content> {
    items
        .iter()
        .filter_map(|item| match item.kind.as_deref()? {
            "text" => Some(Content::Text(item.text.as_deref()?.to_owned())),
            "image" => image(item),
            _ => None,
        })
        .collect()
}

fn image(block: &Block<'_>) -> Option<Content> {
    let source = block.source.as_ref()?;
    match source.kind.as_deref() {
        Some("url") => Some(Content::Url {
            kind: UrlKind::Image,
            url: source.url.as_deref()?.to_owned(),
            media_type: None,
        }),
        _ => Some(Content::Binary {
            media_type: source.media_type.as_deref()?.to_owned(),
            data: decode_base64(source.data.as_deref()?)?,
        }),
    }
}

fn document(block: &Block<'_>) -> Vec<Content> {
    let Some(source) = &block.source else {
        return Vec::new();
    };
    let one = match source.kind.as_deref() {
        Some("base64") => source.data.as_deref().and_then(decode_base64).map(|data| {
            let media_type = source
                .media_type
                .as_deref()
                .unwrap_or("application/pdf")
                .to_owned();
            Content::Binary { media_type, data }
        }),
        Some("text") => source
            .data
            .as_deref()
            .map(|text| Content::Text(text.to_owned())),
        Some("url") => source.url.as_deref().map(|url| Content::Url {
            kind: UrlKind::Document,
            url: url.to_owned(),
            media_type: None,
        }),
        Some("file") => source.file_id.as_deref().map(|id| Content::FileRef {
            id: id.to_owned(),
            name: block.title.as_deref().map(str::to_owned),
        }),
        Some("content") => {
            return match &source.content {
                Body::None => Vec::new(),
                Body::Text(text) => vec![Content::Text(text.to_string())],
                Body::Blocks(items) => contents(items),
            };
        }
        _ => None,
    };
    one.into_iter().collect()
}
