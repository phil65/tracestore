//! The types as JSON, made to be queried and read, not to be read back.
//!
//! Names as in the types. A part or content is an object with a `type`: `text`, `thinking`,
//! `tool_call`, `tool_result`, `content`, and `binary`, `url`, `file_ref` in content. What isn't
//! known is left out, as are the signatures of thoughts. Times are RFC 3339 in UTC. `args` is
//! what the agent stored as a value, a string if it isn't JSON. Of a file there are only the
//! type and the size.

use std::path::Path;

use serde::{Serialize, Serializer};

use crate::{Content, Part, UrlKind, Usage};

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ContentJson<'a> {
    Text {
        text: &'a str,
    },
    Binary {
        media_type: &'a str,
        size: usize,
    },
    Url {
        kind: UrlKind,
        url: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        media_type: Option<&'a str>,
    },
    FileRef {
        id: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<&'a str>,
    },
}

impl Serialize for Content {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let json = match self {
            Self::Text(text) => ContentJson::Text { text },
            Self::Binary { media_type, data } => ContentJson::Binary {
                media_type,
                size: data.len(),
            },
            Self::Url {
                kind,
                url,
                media_type,
            } => ContentJson::Url {
                kind: *kind,
                url,
                media_type: media_type.as_deref(),
            },
            Self::FileRef { id, name } => ContentJson::FileRef {
                id,
                name: name.as_deref(),
            },
        };
        json.serialize(serializer)
    }
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PartJson<'a> {
    Text {
        text: &'a str,
    },
    Thinking {
        text: &'a str,
    },
    ToolCall {
        id: &'a str,
        name: &'a str,
        args: Args<'a>,
    },
    ToolResult {
        call_id: &'a str,
        name: &'a str,
        content: &'a [Content],
        is_error: bool,
    },
    Content {
        items: &'a [Content],
    },
}

impl Serialize for Part {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let json = match self {
            Self::Text(text) => PartJson::Text { text },
            Self::Thinking { text, .. } => PartJson::Thinking { text },
            Self::ToolCall { id, name, args } => PartJson::ToolCall {
                id,
                name,
                args: Args(args),
            },
            Self::ToolResult {
                call_id,
                name,
                content,
                is_error,
            } => PartJson::ToolResult {
                call_id,
                name,
                content,
                is_error: *is_error,
            },
            Self::Content(items) => PartJson::Content { items },
        };
        json.serialize(serializer)
    }
}

struct Args<'a>(&'a str);

impl Serialize for Args<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match serde_json::from_str::<serde_json::Value>(self.0) {
            Ok(args) => args.serialize(serializer),
            Err(_) => serializer.serialize_str(self.0),
        }
    }
}

pub(crate) fn is_zero(usage: &Usage) -> bool {
    *usage == Usage::default()
}

pub(crate) fn path<S: Serializer>(
    path: &Option<impl AsRef<Path>>,
    to: S,
) -> Result<S::Ok, S::Error> {
    let path = path.as_ref().map(|path| path.as_ref().to_string_lossy());
    path.serialize(to)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{Content, Message, Part, Role, UrlKind, Usage};

    #[test]
    fn shape() {
        let binary = Content::Binary {
            media_type: "image/png".into(),
            data: vec![0; 9],
        };
        let url = Content::Url {
            kind: UrlKind::Image,
            url: "a.png".into(),
            media_type: None,
        };
        let call = |args: &str| Part::ToolCall {
            id: "c".into(),
            name: "run".into(),
            args: args.into(),
        };
        let message = Message {
            id: "m".into(),
            parent_id: None,
            role: Role::Assistant,
            author: None,
            timestamp: "2026-12-01T10:00:00.5Z".parse().ok(),
            model: None,
            stop_reason: None,
            usage: Usage::default(),
            text: "Hi".into(),
            parts: vec![
                Part::Text("Hi".into()),
                Part::Thinking {
                    text: "Hm".into(),
                    signature: Some("long".into()),
                },
                call(r#"{"b": 1.0, "a": [18446744073709551615]}"#),
                call("ls"),
                Part::ToolResult {
                    call_id: "c".into(),
                    name: "run".into(),
                    content: vec![Content::Text("ok".into()), binary],
                    is_error: false,
                },
                Part::Content(vec![url]),
            ],
        };
        let expected = json!({
            "id": "m", "role": "assistant", "timestamp": "2026-12-01T10:00:00.5Z", "text": "Hi",
            "parts": [
                {"type": "text", "text": "Hi"},
                {"type": "thinking", "text": "Hm"},
                {"type": "tool_call", "id": "c", "name": "run",
                    "args": {"b": 1.0, "a": [u64::MAX]}},
                {"type": "tool_call", "id": "c", "name": "run", "args": "ls"},
                {"type": "tool_result", "call_id": "c", "name": "run", "content": [
                    {"type": "text", "text": "ok"},
                    {"type": "binary", "media_type": "image/png", "size": 9},
                ], "is_error": false},
                {"type": "content", "items": [{"type": "url", "kind": "image", "url": "a.png"}]},
            ],
        });
        assert_eq!(serde_json::to_value(&message).unwrap(), expected);
    }
}
