//! The lines of a transcript, borrowed from its bytes: only the fields that are used.

use std::borrow::Cow;
use std::fmt;
use std::path::Path;

use indexmap::IndexMap;
use memchr::memmem::Finder;
use rayon::prelude::*;
use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, SeqAccess, Visitor};
use sonic_rs::LazyValue;

use crate::de::{Maybe, count, flag, object, present, skip, text, texts};
use crate::text::repair_json;
use crate::{Error, Usage};

type Str<'a> = Option<Cow<'a, str>>;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Entry<'a> {
    #[serde(borrow, rename = "type", deserialize_with = "text")]
    pub kind: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub subtype: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub uuid: Str<'a>,
    /// None if the line has no such field.
    #[serde(borrow, deserialize_with = "present")]
    pub parent_uuid: Option<Str<'a>>,
    #[serde(borrow, deserialize_with = "text")]
    pub logical_parent_uuid: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub timestamp: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub cwd: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub version: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub entrypoint: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub agent_id: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub team_name: Str<'a>,
    #[serde(borrow, rename = "sourceToolAssistantUUID", deserialize_with = "text")]
    pub source_assistant: Str<'a>,
    #[serde(deserialize_with = "flag")]
    pub is_sidechain: bool,
    #[serde(deserialize_with = "flag")]
    pub is_meta: bool,
    #[serde(deserialize_with = "flag")]
    pub is_compact_summary: bool,
    #[serde(borrow, deserialize_with = "text")]
    pub prompt_source: Str<'a>,
    #[serde(borrow, deserialize_with = "object")]
    pub origin: Option<Origin<'a>>,
    #[serde(borrow, deserialize_with = "object")]
    pub compact_metadata: Option<CompactMetadata<'a>>,
    #[serde(borrow, deserialize_with = "texts")]
    pub retracted_message_uuids: Vec<Cow<'a, str>>,
    #[serde(borrow, deserialize_with = "object")]
    pub message: Option<Message<'a>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct Origin<'a> {
    #[serde(borrow, deserialize_with = "text")]
    pub kind: Str<'a>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct CompactMetadata<'a> {
    #[serde(borrow, deserialize_with = "object")]
    pub preserved_messages: Option<Preserved<'a>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Preserved<'a> {
    #[serde(borrow, deserialize_with = "text")]
    pub anchor_uuid: Str<'a>,
    #[serde(borrow, deserialize_with = "texts")]
    pub uuids: Vec<Cow<'a, str>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct Message<'a> {
    #[serde(borrow, deserialize_with = "text")]
    pub id: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub model: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub stop_reason: Str<'a>,
    #[serde(borrow)]
    pub content: Body<'a>,
    #[serde(deserialize_with = "object")]
    pub usage: Option<RawUsage>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(default)]
pub(super) struct RawUsage {
    #[serde(deserialize_with = "count")]
    input_tokens: u64,
    #[serde(deserialize_with = "count")]
    output_tokens: u64,
    #[serde(deserialize_with = "count")]
    cache_read_input_tokens: u64,
    #[serde(deserialize_with = "count")]
    cache_creation_input_tokens: u64,
}

impl From<RawUsage> for Usage {
    fn from(raw: RawUsage) -> Self {
        Self {
            input: raw.input_tokens,
            output: raw.output_tokens,
            cache_read: raw.cache_read_input_tokens,
            cache_write: raw.cache_creation_input_tokens,
        }
    }
}

/// The content of a message, a tool's result or a document.
#[derive(Debug, Default)]
pub(super) enum Body<'a> {
    #[default]
    None,
    Text(Cow<'a, str>),
    Blocks(Vec<Block<'a>>),
}

impl<'a> Body<'a> {
    pub fn blocks(&self) -> &[Block<'a>] {
        match self {
            Self::Blocks(blocks) => blocks,
            _ => &[],
        }
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for Body<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Content;
        impl<'de> Visitor<'de> for Content {
            type Value = Body<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string or content blocks")
            }
            fn visit_borrowed_str<E>(self, v: &'de str) -> Result<Self::Value, E> {
                Ok(Body::Text(Cow::Borrowed(v)))
            }
            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(Body::Text(Cow::Owned(v.to_owned())))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut blocks = Vec::with_capacity(1);
                while let Some(Maybe(block)) = seq.next_element()? {
                    blocks.extend(block);
                }
                Ok(Body::Blocks(blocks))
            }
            skip!(Body::None; scalar map);
        }
        deserializer.deserialize_any(Content)
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct Block<'a> {
    #[serde(borrow, rename = "type", deserialize_with = "text")]
    pub kind: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub text: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub thinking: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub signature: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub id: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub name: Str<'a>,
    #[serde(borrow)]
    pub input: Option<LazyValue<'a>>,
    #[serde(borrow, deserialize_with = "text")]
    pub tool_use_id: Str<'a>,
    #[serde(borrow)]
    pub content: Body<'a>,
    #[serde(deserialize_with = "flag")]
    pub is_error: bool,
    #[serde(borrow, deserialize_with = "object")]
    pub source: Option<Source<'a>>,
    #[serde(borrow, deserialize_with = "text")]
    pub title: Str<'a>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct Source<'a> {
    #[serde(borrow, rename = "type", deserialize_with = "text")]
    pub kind: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub media_type: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub data: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub url: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    pub file_id: Str<'a>,
    #[serde(borrow)]
    pub content: Body<'a>,
}

impl Block<'_> {
    pub fn is(&self, kind: &str) -> bool {
        self.kind.as_deref() == Some(kind)
    }
}

impl<'a> Entry<'a> {
    pub fn is(&self, kind: &str) -> bool {
        self.kind.as_deref() == Some(kind)
    }

    /// A line of the conversation: a prompt, a tool's result, or a block of an answer.
    pub fn is_message(&self) -> bool {
        (self.is("user") || self.is("assistant"))
            && self
                .message
                .as_ref()
                .is_some_and(|m| !matches!(m.content, Body::None))
    }

    pub fn id(&self) -> &str {
        self.uuid.as_deref().unwrap_or_default()
    }

    pub fn parent(&self) -> Option<&str> {
        self.parent_uuid.as_ref()?.as_deref()
    }

    pub fn is_boundary(&self) -> bool {
        self.is("system") && self.subtype.as_deref() == Some("compact_boundary")
    }

    pub fn response_id(&self) -> Option<&str> {
        self.message
            .as_ref()?
            .id
            .as_deref()
            .filter(|id| !id.is_empty())
    }

    pub fn blocks(&self) -> &[Block<'a>] {
        self.message.as_ref().map_or(&[], |m| m.content.blocks())
    }
}

/// Which lines may be of some types: they contain the name of one.
pub(super) struct Prefilter(Vec<Finder<'static>>);

impl Prefilter {
    pub fn new(types: &[&str]) -> Self {
        let finder = |name: &&str| Finder::new(format!("\"{name}\"").as_bytes()).into_owned();
        Self(types.iter().map(finder).collect())
    }

    pub fn passes(&self, line: &[u8]) -> bool {
        self.0.iter().any(|finder| finder.find(line).is_some())
    }
}

/// Parse the lines of `types`, in file order. Broken ones are repaired into `repaired`, if
/// they can be; the second value counts those that can't.
pub(super) fn parse<'a>(
    lines: &[&'a [u8]],
    types: &[&str],
    repaired: &'a mut Vec<String>,
) -> (Vec<Entry<'a>>, usize) {
    let (entries, skipped) = parse_at(lines, types, repaired);
    (
        entries.into_iter().map(|(_, entry)| entry).collect(),
        skipped,
    )
}

/// Like [`parse`], each with the index of its line.
pub(super) fn parse_at<'a>(
    lines: &[&'a [u8]],
    types: &[&str],
    repaired: &'a mut Vec<String>,
) -> (Vec<(usize, Entry<'a>)>, usize) {
    let prefilter = Prefilter::new(types);
    let wanted = |e: &Entry<'_>| e.kind.as_deref().is_some_and(|kind| types.contains(&kind));
    let mut entries: Vec<(usize, Entry<'a>)> = Vec::new();
    let mut broken: Vec<(usize, Option<String>)> = Vec::new();
    let parsed: Vec<_> = lines
        .par_iter()
        .enumerate()
        .with_min_len(32)
        .filter(|(_, line)| prefilter.passes(line))
        .map(|(at, line)| {
            sonic_rs::from_slice::<Entry<'a>>(line)
                .map_err(|_| repair_json(line))
                .map_or_else(|fixed| (at, Err(fixed)), |entry| (at, Ok(entry)))
        })
        .collect();
    for (at, result) in parsed {
        match result {
            Ok(entry) if wanted(&entry) => entries.push((at, entry)),
            Ok(_) => {}
            Err(fixed) => broken.push((at, fixed)),
        }
    }
    let mut skipped = 0;
    let mut places = Vec::new();
    for (at, fixed) in broken {
        match fixed {
            Some(text) => {
                places.push(at);
                repaired.push(text);
            }
            None => skipped += 1,
        }
    }
    if !places.is_empty() {
        let repaired: &'a [String] = repaired;
        for (at, text) in places.into_iter().zip(repaired) {
            match sonic_rs::from_str::<Entry<'a>>(text) {
                Ok(entry) if wanted(&entry) => entries.push((at, entry)),
                Ok(_) => {}
                Err(_) => skipped += 1,
            }
        }
        entries.sort_by_key(|(at, _)| *at);
    }
    (entries, skipped)
}

/// The names of the tools called, by call ID.
pub(super) fn tool_names<'e, 'a: 'e>(
    entries: impl IntoIterator<Item = &'e Entry<'a>>,
) -> IndexMap<&'e str, &'e str> {
    entries
        .into_iter()
        .filter(|entry| entry.is("assistant"))
        .flat_map(Entry::blocks)
        .filter(|block| block.is("tool_use"))
        .filter_map(|block| Some((block.id.as_deref()?, block.name.as_deref()?)))
        .filter(|(id, name)| !id.is_empty() && !name.is_empty())
        .collect()
}

pub(super) fn read(path: &Path) -> Result<Vec<u8>, Error> {
    std::fs::read(path).map_err(|source| Error::Io {
        path: path.to_owned(),
        source,
    })
}
