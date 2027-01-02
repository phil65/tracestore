//! A transcript: a line for each step of a conversation.
//!
//! What the model is sent is a `USER_INPUT` (the user's text in `<USER_REQUEST>` tags, then
//! what Antigravity adds), a `SYSTEM_MESSAGE` (Antigravity's own, a subagent's task among them)
//! or a `CHECKPOINT` (a compaction's summary). A `PLANNER_RESPONSE` is an answer, a `GENERIC` the
//! result of a tool call. Calls have no IDs: their results follow in their order.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::path::Path;

use jiff::Timestamp;
use memchr::memmem;
use serde::Deserialize;
use sonic_rs::LazyValue;

use crate::de::{count, objects, some_count, text};
use crate::text::{lines, repair_json, timestamp, title};
use crate::{Author, Content, Error, Message, Part, Role, Session, UrlKind, Usage};

type Str<'a> = Option<Cow<'a, str>>;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Step<'a> {
    #[serde(borrow, rename = "type", deserialize_with = "text")]
    kind: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    status: Str<'a>,
    #[serde(deserialize_with = "some_count")]
    step_index: Option<u64>,
    #[serde(borrow, deserialize_with = "text")]
    created_at: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    content: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    error: Str<'a>,
    #[serde(borrow)]
    exit_code: Option<LazyValue<'a>>,
    #[serde(borrow, deserialize_with = "text")]
    thinking: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    model: Str<'a>,
    #[serde(deserialize_with = "count")]
    input_tokens: u64,
    #[serde(deserialize_with = "count")]
    cache_read_tokens: u64,
    #[serde(deserialize_with = "count")]
    output_tokens: u64,
    #[serde(borrow, deserialize_with = "objects")]
    tool_calls: Vec<Call<'a>>,
    #[serde(borrow, deserialize_with = "objects")]
    media: Vec<Media<'a>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Call<'a> {
    #[serde(borrow, deserialize_with = "text")]
    name: Str<'a>,
    #[serde(borrow)]
    args: Option<LazyValue<'a>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Media<'a> {
    #[serde(borrow, deserialize_with = "text")]
    mime_type: Str<'a>,
    #[serde(borrow, deserialize_with = "text")]
    uri: Str<'a>,
}

impl Step<'_> {
    fn usage(&self) -> Usage {
        Usage {
            input: self.input_tokens,
            output: self.output_tokens,
            cache_read: self.cache_read_tokens,
            cache_write: 0,
        }
    }

    fn time(&self) -> Option<Timestamp> {
        self.created_at.as_deref().and_then(timestamp)
    }

    fn text(&self) -> &str {
        self.content.as_deref().unwrap_or_default()
    }

    fn files(&self) -> impl Iterator<Item = Content> {
        self.media.iter().filter_map(|media| {
            let media_type = media.mime_type.as_deref().unwrap_or_default();
            let kind = match media_type.split('/').next() {
                Some("image") => UrlKind::Image,
                Some("audio") => UrlKind::Audio,
                Some("video") => UrlKind::Video,
                _ => UrlKind::Document,
            };
            let url = media.uri.as_deref().filter(|uri| !uri.is_empty())?;
            Some(Content::Url {
                kind,
                url: url.to_owned(),
                media_type: Some(media_type.to_owned()).filter(|it| !it.is_empty()),
            })
        })
    }
}

fn load(path: &Path) -> Result<Vec<u8>, Error> {
    std::fs::read(path).map_err(|source| Error::Io {
        path: path.to_owned(),
        source,
    })
}

/// Give the steps to `each`. How many lines aren't one is returned.
fn steps<'l>(
    lines: impl Iterator<Item = &'l [u8]>,
    mut each: impl FnMut(usize, &Step<'_>),
) -> usize {
    let mut skipped = 0;
    for (at, line) in lines.enumerate() {
        if let Ok(step) = sonic_rs::from_slice::<Step<'_>>(line) {
            each(at, &step);
        } else if let Some(repaired) = repair_json(line)
            && let Ok(step) = sonic_rs::from_str::<Step<'_>>(&repaired)
        {
            each(at, &step);
        } else {
            skipped += 1;
        }
    }
    skipped
}

/// The time of a line's step.
pub(super) fn time_of(line: &[u8]) -> Option<Timestamp> {
    let mut time = None;
    steps(std::iter::once(line), |_, step| time = step.time());
    time
}

/// The user's text, without what is around it.
fn request(content: &str) -> &str {
    const END: &str = "\n</USER_REQUEST>";
    let Some(rest) = content.strip_prefix("<USER_REQUEST>") else {
        return content;
    };
    match rest.rfind(END) {
        // With an empty text, its line break is the one before the end
        Some(end) => rest[..end].strip_prefix('\n').unwrap_or(&rest[..end]),
        None => content,
    }
}

/// The ID in `brain/<id>/.system_generated/logs/<transcript>`, the file's name elsewhere.
fn conversation(path: &Path) -> String {
    let parents = path.ancestors().skip(1);
    let mut names = parents.map(|path| path.file_name().and_then(|name| name.to_str()));
    let in_logs =
        names.next() == Some(Some("logs")) && names.next() == Some(Some(".system_generated"));
    let name = if in_logs {
        names.next().flatten()
    } else {
        path.file_stem().and_then(|name| name.to_str())
    };
    name.unwrap_or_default().to_owned()
}

pub(super) fn read(path: &Path) -> Result<Session, Error> {
    let data = load(path)?;
    let mut thread = Thread {
        id: conversation(path),
        ..Thread::default()
    };
    let skipped = steps(lines(&data).into_iter(), |at, step| thread.step(at, step));
    Ok(Session {
        key: path.to_string_lossy().into_owned(),
        title: thread.title,
        started_at: thread.started_at,
        updated_at: thread.updated_at,
        messages: thread.messages,
        usage: thread.usage,
        skipped,
    })
}

#[derive(Default)]
struct Thread {
    id: String,
    title: Option<String>,
    started_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
    messages: Vec<Message>,
    usage: Usage,
    /// The calls of the last answer that have no result yet: ID and name.
    waiting: VecDeque<(String, String)>,
}

impl Thread {
    fn step(&mut self, at: usize, step: &Step<'_>) {
        let time = step.time();
        self.started_at = self.started_at.or(time);
        self.updated_at = time.or(self.updated_at);
        let at = step.step_index.unwrap_or(at as u64);
        match step.kind.as_deref() {
            Some("USER_INPUT") => {
                let said = request(step.text());
                if self.title.is_none() {
                    self.title = title(said);
                }
                self.prompt(at, step, said);
            }
            Some("SYSTEM_MESSAGE" | "CHECKPOINT") => self.prompt(at, step, step.text()),
            Some("PLANNER_RESPONSE") => self.answer(at, step),
            Some("GENERIC") => self.result(at, step),
            _ => {} // A failed request, among others: not part of the conversation
        }
    }

    fn message(&mut self, at: u64, role: Role, time: Option<Timestamp>) -> &mut Message {
        let parent_id = self.messages.last().map(|message| message.id.clone());
        self.messages.push(Message {
            id: format!("{}:{at}", self.id),
            parent_id,
            role,
            author: (role == Role::Assistant).then_some(Author::Agent),
            timestamp: time,
            model: None,
            stop_reason: None,
            usage: Usage::default(),
            text: String::new(),
            parts: Vec::new(),
        });
        let last = self.messages.len() - 1;
        &mut self.messages[last]
    }

    fn prompt(&mut self, at: u64, step: &Step<'_>, said: &str) {
        let files: Vec<Content> = step.files().collect();
        let usage = step.usage(); // A compaction's
        self.usage += usage;
        self.waiting.clear();
        let message = self.message(at, Role::User, step.time());
        if matches!(step.kind.as_deref(), Some("SYSTEM_MESSAGE" | "CHECKPOINT")) {
            message.author = Some(Author::Program);
        }
        message.usage = usage;
        said.clone_into(&mut message.text);
        message.parts.push(if files.is_empty() {
            Part::Text(said.to_owned())
        } else {
            let text = (!said.is_empty()).then(|| Content::Text(said.to_owned()));
            Part::Content(text.into_iter().chain(files).collect())
        });
    }

    /// The answer in progress: all there is until the next prompt is one.
    fn current(&mut self, at: u64, time: Option<Timestamp>) -> &mut Message {
        let answering = |message: &Message| message.role == Role::Assistant;
        if self.messages.last().is_some_and(answering) {
            let last = self.messages.len() - 1;
            &mut self.messages[last]
        } else {
            self.message(at, Role::Assistant, time)
        }
    }

    fn answer(&mut self, at: u64, step: &Step<'_>) {
        let usage = step.usage();
        let filled = |text: &Str<'_>| {
            let text = text.as_deref().filter(|text| !text.is_empty());
            text.map(str::to_owned)
        };
        let (thinking, said) = (filled(&step.thinking), filled(&step.content));
        let stop_reason = match step.status.as_deref() {
            Some("ERROR") => Some("error".to_owned()),
            Some("CANCELED") => Some("interrupted".to_owned()),
            _ => None,
        };
        if thinking.is_none()
            && said.is_none()
            && step.tool_calls.is_empty()
            && usage == Usage::default()
        {
            // Nothing was said, but it can be how the answer ended
            if stop_reason.is_some()
                && let Some(last) = self.messages.last_mut()
                && last.role == Role::Assistant
            {
                last.stop_reason = stop_reason;
            }
            return;
        }
        self.usage += usage;
        self.waiting.clear();
        for (number, call) in step.tool_calls.iter().enumerate() {
            let name = call.name.as_deref().unwrap_or("unknown").to_owned();
            self.waiting
                .push_back((format!("step{at}-call{number}"), name));
        }
        let calls: Vec<Part> = std::iter::zip(&step.tool_calls, &self.waiting)
            .map(|(call, (id, name))| Part::ToolCall {
                id: id.clone(),
                name: name.clone(),
                args: match &call.args {
                    Some(args) if args.as_raw_str().starts_with('{') => {
                        args.as_raw_str().to_owned()
                    }
                    _ => "{}".to_owned(),
                },
            })
            .collect();
        let message = self.current(at, step.time());
        message.usage += usage;
        if let Some(model) = filled(&step.model) {
            message.model = Some(model);
        }
        message.stop_reason = stop_reason;
        if let Some(text) = thinking {
            show(
                &mut message.text,
                &format!("<thinking>\n{text}\n</thinking>"),
            );
            message.parts.push(Part::Thinking {
                text,
                signature: None,
            });
        }
        if let Some(text) = said {
            show(&mut message.text, &text);
            message.parts.push(Part::Text(text));
        }
        message.parts.extend(calls);
    }

    fn result(&mut self, at: u64, step: &Step<'_>) {
        let waiting = self.waiting.pop_front();
        let message = self.current(at, step.time());
        let (call_id, name) = waiting.unwrap_or_else(|| {
            // More results than calls: a call to go with it, so that nothing gets lost
            let (id, name) = (format!("step{at}-result"), "unknown".to_owned());
            message.parts.push(Part::ToolCall {
                id: id.clone(),
                name: name.clone(),
                args: "{}".to_owned(),
            });
            (id, name)
        });
        let failed = matches!(
            step.status.as_deref(),
            Some("ERROR" | "CANCELED" | "INVALID")
        );
        let said = [&step.content, &step.error].into_iter().flatten();
        let said = said.map(AsRef::as_ref).find(|text: &&str| !text.is_empty());
        let text = said.map(|text| Content::Text(text.to_owned()));
        message.parts.push(Part::ToolResult {
            call_id,
            name,
            content: text.into_iter().chain(step.files()).collect(),
            is_error: failed || step.exit_code.as_ref().is_some_and(is_failure),
        });
    }
}

/// Also a negative one, as those of killed processes.
fn is_failure(exit_code: &LazyValue<'_>) -> bool {
    let code = exit_code.as_raw_str().parse::<f64>();
    code.is_ok_and(|code| code != 0.0)
}

fn show(shown: &mut String, text: &str) {
    if !shown.is_empty() {
        shown.push('\n');
    }
    shown.push_str(text);
}

/// What a transcript no index has starts with.
#[derive(Default)]
pub(super) struct Start {
    pub prompt: Option<String>,
    /// A subagent's task comes from Antigravity, and no user says anything.
    pub is_subagent: bool,
}

pub(super) fn start(path: &Path) -> Result<Start, Error> {
    let data = load(path)?;
    let finder = memmem::Finder::new("\"USER_INPUT\"");
    let lines = lines(&data);
    let mut start = Start::default();
    let first = lines.iter().take(1).copied();
    steps(first, |_, step| {
        start.is_subagent = step.kind.as_deref() == Some("SYSTEM_MESSAGE");
    });
    let mut candidates = lines
        .iter()
        .copied()
        .filter(|line| finder.find(line).is_some());
    while start.prompt.is_none()
        && let Some(line) = candidates.next()
    {
        steps(std::iter::once(line), |_, step| {
            if step.kind.as_deref() == Some("USER_INPUT") {
                // In the short transcript the end of a long prompt is cut off, with its tag
                let said = request(step.text());
                let said = said.strip_prefix("<USER_REQUEST>").unwrap_or(said).trim();
                start.prompt = (!said.is_empty()).then(|| said.to_owned());
                start.is_subagent = false;
            }
        });
    }
    Ok(start)
}

/// What a pass over a transcript tells.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scan {
    pub steps: u64,
    /// The prompts and each of the model's answers, of which a message can have several.
    pub messages: u64,
    pub started_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

pub(super) fn scan(path: &Path) -> Result<Option<Scan>, Error> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Head<'a> {
        #[serde(borrow, rename = "type", deserialize_with = "text")]
        kind: Str<'a>,
        #[serde(borrow, deserialize_with = "text")]
        created_at: Str<'a>,
    }
    let data = load(path)?;
    let mut scan = Scan::default();
    let mut add = |head: &Head<'_>| {
        scan.steps += 1;
        scan.messages += u64::from(matches!(
            head.kind.as_deref(),
            Some("USER_INPUT" | "SYSTEM_MESSAGE" | "CHECKPOINT" | "PLANNER_RESPONSE")
        ));
        let time = head.created_at.as_deref().and_then(timestamp);
        scan.started_at = scan.started_at.or(time);
        scan.updated_at = time.or(scan.updated_at);
    };
    for line in lines(&data) {
        if let Ok(head) = sonic_rs::from_slice::<Head<'_>>(line) {
            add(&head);
        } else if let Some(repaired) = repair_json(line)
            && let Ok(head) = sonic_rs::from_str::<Head<'_>>(&repaired)
        {
            add(&head);
        }
    }
    Ok((scan.steps > 0).then_some(scan))
}

/// What the responses since a time used, with their models.
pub(super) fn used(
    path: &Path,
    since: Timestamp,
) -> Result<Vec<(Timestamp, Option<String>, Usage)>, Error> {
    let data = load(path)?;
    let finders = ["\"PLANNER_RESPONSE\"", "\"CHECKPOINT\""].map(memmem::Finder::new);
    let mut lines = lines(&data);
    lines.retain(|line| finders.iter().any(|finder| finder.find(line).is_some()));
    let mut used = Vec::new();
    steps(lines.into_iter(), |_, step| {
        let usage = step.usage();
        if matches!(
            step.kind.as_deref(),
            Some("PLANNER_RESPONSE" | "CHECKPOINT")
        ) && usage != Usage::default()
            && let Some(time) = step.time().filter(|time| *time >= since)
        {
            let model = step.model.as_deref().filter(|model| !model.is_empty());
            used.push((time, model.map(str::to_owned), usage));
        }
    });
    Ok(used)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_the_users_text() {
        let wrapped =
            |text: &str| format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>\n<META>x</META>");
        assert_eq!(
            request(&wrapped("a\n</USER_REQUEST>\nb")),
            "a\n</USER_REQUEST>\nb"
        );
        assert_eq!(request(&wrapped("")), "");
        assert_eq!(request("<USER_REQUEST>\n</USER_REQUEST>"), "");
        assert_eq!(
            request("<USER_REQUEST>\ncut off"),
            "<USER_REQUEST>\ncut off"
        );
        assert_eq!(request("plain"), "plain");
    }
}
