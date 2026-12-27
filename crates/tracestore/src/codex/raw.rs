//! The lines of a rollout, borrowed from its bytes: only the fields that are used.

use std::borrow::Cow;
use std::fmt;

use rayon::prelude::*;
use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, SeqAccess, Visitor};
use sonic_rs::LazyValue;

use crate::Usage;
use crate::de::{Maybe, count, object, objects, skip, some_count, text};
use crate::text::repair_json;

type Str<'a> = Option<Cow<'a, str>>;

/// `{"timestamp": ..., "ordinal": ..., "type": ..., "payload": {...}}`
#[derive(Default, Deserialize)]
#[serde(default)]
struct Envelope<'a> {
    #[serde(borrow, deserialize_with = "text")]
    timestamp: Str<'a>,
    #[serde(deserialize_with = "some_count")]
    ordinal: Option<u64>,
    #[serde(borrow, rename = "type", deserialize_with = "text")]
    kind: Str<'a>,
    #[serde(borrow)]
    payload: Option<LazyValue<'a>>,
}

pub(super) struct Line<'a> {
    /// Where it is in the file, blank lines left out.
    pub at: usize,
    pub timestamp: Str<'a>,
    /// Newer threads number their lines, across the files they are in.
    pub ordinal: Option<u64>,
    pub kind: Kind,
    pub payload: Payload<'a>,
}

/// The kinds of lines that are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Meta,
    Item,
    Event,
    TurnContext,
    Tokens,
    Compacted,
}

impl Kind {
    fn new(name: &str) -> Option<Self> {
        Some(match name {
            "session_meta" => Self::Meta,
            "response_item" => Self::Item,
            "event_msg" => Self::Event,
            "turn_context" => Self::TurnContext,
            "token_usage_record" => Self::Tokens,
            "compacted" => Self::Compacted,
            _ => return None,
        })
    }
}

/// The fields of all kinds of lines: few names mean different things in two of them.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Payload<'a> {
    #[serde(borrow, rename = "type", deserialize_with = "text")]
    pub kind: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub id: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub turn_id: Str<'a>,

    // A thread
    #[serde(borrow, deserialize_with = "text")]
    pub cwd: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub timestamp: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub forked_from_id: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub parent_thread_id: Str<'a>,
    #[serde(borrow, deserialize_with = "object")]
    pub history_base: Option<Base<'a>>,
    #[serde(deserialize_with = "some_count")]
    pub subagent_history_start_ordinal: Option<u64>,

    // An item of the conversation
    #[serde(borrow, deserialize_with = "text")]
    pub role: Str<'a>,
    #[serde(borrow, deserialize_with = "objects")]
    pub content: Vec<Block<'a>>,
    #[serde(borrow, deserialize_with = "objects")]
    pub summary: Vec<Block<'a>>,
    #[serde(borrow, deserialize_with = "text")]
    pub call_id: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub name: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub namespace: Str<'a>,
    /// JSON in a string, an object for some kinds.
    #[serde(borrow)]
    pub arguments: Option<LazyValue<'a>>,
    #[serde(borrow)]
    pub action: Option<LazyValue<'a>>,
    /// The text a freeform tool gets.
    #[serde(borrow, deserialize_with = "text")]
    pub input: Str<'a>,
    #[serde(borrow)]
    pub output: Output<'a>,
    /// A generated image.
    #[serde(borrow, deserialize_with = "text")]
    pub result: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub revised_prompt: Str<'a>,

    // Events and settings
    #[serde(deserialize_with = "count")]
    pub num_turns: u64,
    #[serde(deserialize_with = "object")]
    pub info: Option<TokenInfo>,
    #[serde(borrow, deserialize_with = "text")]
    pub model: Str<'a>,
    #[serde(deserialize_with = "object")]
    pub usage: Option<RawUsage>,
    /// A compaction's summary.
    #[serde(borrow, deserialize_with = "text")]
    pub message: Str<'a>,
}

impl Payload<'_> {
    pub fn is(&self, kind: &str) -> bool {
        self.kind.as_deref() == Some(kind)
    }
}

/// The lines of another rollout that come before those of this one.
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Base<'a> {
    /// The rollout's ID, in spite of the name.
    #[serde(borrow, deserialize_with = "text")]
    pub thread_id: Str<'a>,
    #[serde(deserialize_with = "count")]
    pub end_ordinal_exclusive: u64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct TokenInfo {
    #[serde(deserialize_with = "object")]
    pub total_token_usage: Option<RawUsage>,
    #[serde(deserialize_with = "object")]
    pub last_token_usage: Option<RawUsage>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(super) struct RawUsage {
    /// What was read from and written to the cache included.
    #[serde(deserialize_with = "count")]
    input_tokens: u64,
    #[serde(deserialize_with = "count")]
    cached_input_tokens: u64,
    #[serde(deserialize_with = "count")]
    cache_write_input_tokens: u64,
    /// The reasoning included.
    #[serde(deserialize_with = "count")]
    output_tokens: u64,
}

impl From<RawUsage> for Usage {
    fn from(raw: RawUsage) -> Self {
        Self {
            input: raw
                .input_tokens
                .saturating_sub(raw.cached_input_tokens)
                .saturating_sub(raw.cache_write_input_tokens),
            output: raw.output_tokens,
            cache_read: raw.cached_input_tokens,
            cache_write: raw.cache_write_input_tokens,
        }
    }
}

/// A piece of a message or of a tool's output.
#[derive(Default, Clone, Deserialize)]
#[serde(default)]
pub(super) struct Block<'a> {
    #[serde(borrow, deserialize_with = "text")]
    pub text: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub image_url: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub audio_url: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub file_id: Str<'a>,
}

#[derive(Default)]
pub(super) enum Output<'a> {
    #[default]
    None,
    Text(Cow<'a, str>),
    Blocks(Vec<Block<'a>>),
}

impl<'de: 'a, 'a> Deserialize<'de> for Output<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Printed;
        impl<'de> Visitor<'de> for Printed {
            type Value = Output<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string or content items")
            }
            fn visit_borrowed_str<E>(self, v: &'de str) -> Result<Self::Value, E> {
                Ok(Output::Text(Cow::Borrowed(v)))
            }
            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(Output::Text(Cow::Owned(v.to_owned())))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut blocks = Vec::new();
                while let Some(Maybe(block)) = seq.next_element()? {
                    blocks.extend(block);
                }
                Ok(Output::Blocks(blocks))
            }
            skip!(Output::None; scalar map);
        }
        deserializer.deserialize_any(Printed)
    }
}

/// A line, None if it is of a kind that isn't read.
pub(super) fn line(at: usize, text: &[u8]) -> Result<Option<Line<'_>>, sonic_rs::Error> {
    let envelope: Envelope<'_> = sonic_rs::from_slice(text)?;
    let kind = envelope.kind.as_deref().and_then(Kind::new);
    let (Some(kind), Some(payload)) = (kind, &envelope.payload) else {
        return Ok(None);
    };
    // Borrowed from the line itself, which outlives the lazy value
    let payload = match payload.as_raw_cow() {
        Cow::Borrowed(raw) => sonic_rs::from_str(raw)?,
        Cow::Owned(_) => return Ok(None),
    };
    Ok(Some(Line {
        at,
        timestamp: envelope.timestamp,
        ordinal: envelope.ordinal,
        kind,
        payload,
    }))
}

/// The lines of a rollout, in file order. Broken ones are repaired into `repaired`, if they
/// can be; the second value counts those that can't.
pub(super) fn parse<'a>(
    lines: &[&'a [u8]],
    repaired: &'a mut Vec<(usize, String)>,
) -> (Vec<Line<'a>>, usize) {
    let results: Vec<_> = lines
        .par_iter()
        .enumerate()
        .with_min_len(32)
        .map(|(at, text)| line(at, text).map_err(|_| (at, repair_json(text))))
        .collect();
    let mut parsed = Vec::with_capacity(results.len());
    let mut skipped = 0;
    for result in results {
        match result {
            Ok(line) => parsed.extend(line),
            Err((at, Some(fixed))) => repaired.push((at, fixed)),
            Err((_, None)) => skipped += 1,
        }
    }
    let repaired: &'a [(usize, String)] = repaired;
    if !repaired.is_empty() {
        for (at, text) in repaired {
            match line(*at, text.as_bytes()) {
                Ok(line) => parsed.extend(line),
                Err(_) => skipped += 1,
            }
        }
        parsed.sort_by_key(|line| line.at);
    }
    (parsed, skipped)
}
