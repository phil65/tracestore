//! A thread put together from its lines.
//!
//! The model's items (`response_item`) are the one kind of line that every version writes.
//! Newer ones say where a turn starts; before that, it starts with each prompt.

use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use jiff::{SignedDuration, Timestamp};
use sonic_rs::LazyValue;

use super::context;
use super::files::{self, Homes};
use super::raw::{self, Block, Kind, Line, Output, Payload, RawUsage};
use crate::text::{decode_base64, image_type, timestamp, title, url_content};
use crate::{Author, Content, Error, Message, Part, Role, Session, UrlKind, Usage};

pub(super) fn read(path: &Path, homes: &Homes) -> Result<Session, Error> {
    let mut thread = Thread::default();
    thread.replay(path, None, homes, &mut Vec::new())?;
    let prompt = thread.title.take();
    let named = files::thread_id(path).and_then(|id| homes.of(path).name(id).and_then(title));
    Ok(Session {
        key: path.to_string_lossy().into_owned(),
        title: named.or(prompt),
        started_at: thread.started_at,
        updated_at: thread.updated_at,
        messages: thread.turns.into_iter().flat_map(|t| t.messages).collect(),
        usage: thread.usage,
        skipped: thread.skipped,
    })
}

#[derive(Default)]
struct Thread {
    turns: Vec<Turn>,
    /// Call ID -> name, for the results
    tools: IndexMap<String, String>,
    model: Option<String>,
    title: Option<String>,
    started_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
    usage: Usage,
    skipped: usize,
}

struct Turn {
    id: String,
    /// Whether Codex gave it the ID: then its lines say where it starts.
    marked: bool,
    prompts: usize,
    answers: usize,
    messages: Vec<Message>,
    /// Of responses without anything to show yet.
    usage: Usage,
}

impl Turn {
    fn new(id: String, marked: bool) -> Self {
        Self {
            id,
            marked,
            prompts: 0,
            answers: 0,
            messages: Vec::new(),
            usage: Usage::default(),
        }
    }
}

impl Thread {
    /// Add the lines of a rollout up to an ordinal, after those it is based on. `later` are the
    /// rollouts based on it.
    fn replay(
        &mut self,
        path: &Path,
        end: Option<u64>,
        homes: &Homes,
        later: &mut Vec<PathBuf>,
    ) -> Result<(), Error> {
        let data = files::read(path)?;
        let lines = crate::text::lines(&data);
        let mut repaired = Vec::new();
        let (lines, skipped) = raw::parse(&lines, &mut repaired);
        self.skipped += skipped;

        let meta = lines.first().filter(|line| line.kind == Kind::Meta);
        // A subagent's thread can start with its parent's lines
        let start = meta
            .and_then(|meta| meta.payload.subagent_history_start_ordinal)
            .unwrap_or(0);
        if let Some(base) = meta.and_then(|meta| meta.payload.history_base.as_ref())
            && start == 0
        {
            let id = base.thread_id.as_deref().unwrap_or_default();
            let home = homes.of(path);
            later.push(path.to_owned());
            match home.rollout(id) {
                Some(path) if !later.iter().any(|known| known == path) => {
                    let base_end = base.end_ordinal_exclusive;
                    let base_end = end.map_or(base_end, |end| end.min(base_end));
                    self.replay(path, Some(base_end), homes, later)?;
                }
                _ => self.skipped += 1, // Its file is gone
            }
        }
        // A thread that was taken back goes on in a new file, a fork is another thread
        let thread = files::thread_id(path);
        let own = later
            .first()
            .is_none_or(|last| thread.is_some() && files::thread_id(last) == thread);
        let mut tokens = Tokens::new(meta);
        for line in &lines {
            let time = line.timestamp.as_deref().and_then(timestamp);
            if line.ordinal.is_some_and(|at| at < start) {
                tokens.usage(line, time); // Its parent's
                continue;
            }
            if line.ordinal.zip(end).is_some_and(|(at, end)| at >= end) {
                // Taken back, but used
                if own && let Some(usage) = tokens.usage(line, time) {
                    self.usage += usage;
                }
                continue;
            }
            if own {
                self.started_at = self.started_at.or(time);
                self.updated_at = time.or(self.updated_at);
            }
            if let Some(usage) = tokens.usage(line, time) {
                if own {
                    self.usage += usage;
                }
                self.used(usage);
            } else {
                self.line(line, time);
            }
        }
        Ok(())
    }

    fn line(&mut self, line: &Line<'_>, time: Option<Timestamp>) {
        let payload = &line.payload;
        match line.kind {
            Kind::Meta | Kind::Tokens => {}
            Kind::TurnContext => {
                if let Some(model) = &payload.model {
                    self.model = Some(model.to_string());
                }
                if let Some(id) = payload.turn_id.as_deref() {
                    self.start(id);
                }
            }
            Kind::Event => match payload.kind.as_deref() {
                Some("task_started" | "turn_started") => {
                    if let Some(id) = payload.turn_id.as_deref() {
                        self.start(id);
                    }
                }
                Some("turn_aborted") => {
                    let of = |turn: &&mut Turn| {
                        payload.turn_id.as_deref().is_none_or(|id| turn.id == id)
                    };
                    if let Some(answer) = self
                        .turns
                        .last_mut()
                        .filter(of)
                        .and_then(|turn| turn.messages.last_mut())
                        .filter(|message| message.role == Role::Assistant)
                    {
                        answer.stop_reason = Some("interrupted".to_owned());
                    }
                }
                Some("thread_rolled_back") => self.roll_back(payload.num_turns),
                _ => {}
            },
            Kind::Compacted => {
                if let Some(summary) = payload.message.as_deref().filter(|text| !text.is_empty()) {
                    let turn = self.turn(line.at);
                    let id = format!("{}-summary", turn.id);
                    let parts = vec![Part::Text(summary.to_owned())];
                    turn.messages.push(user(
                        id,
                        time,
                        Some(Author::Program),
                        summary.to_owned(),
                        parts,
                    ));
                }
            }
            Kind::Item => self.item(line, time),
        }
    }

    /// The turn with this ID starts, if it hasn't.
    fn start(&mut self, id: &str) {
        if self.turns.last().is_none_or(|turn| turn.id != id) {
            self.turns.push(Turn::new(id.to_owned(), true));
        }
    }

    /// The current turn. One without an ID is called by the line it starts at, as Codex does.
    fn turn(&mut self, at: usize) -> &mut Turn {
        if self.turns.is_empty() {
            self.turns.push(Turn::new(format!("rollout-{at}"), false));
        }
        let last = self.turns.len() - 1;
        &mut self.turns[last]
    }

    /// Take back the last turns that had a prompt, and what came after them.
    fn roll_back(&mut self, turns: u64) {
        let mut left = turns;
        while left > 0
            && let Some(turn) = self.turns.pop()
        {
            left -= u64::from(turn.prompts > 0);
        }
    }

    fn used(&mut self, usage: Usage) {
        let Some(turn) = self.turns.last_mut() else {
            return;
        };
        match turn.messages.last_mut() {
            Some(answer) if answer.role == Role::Assistant => answer.usage += usage,
            _ => turn.usage += usage,
        }
    }

    fn item(&mut self, line: &Line<'_>, time: Option<Timestamp>) {
        let item = &line.payload;
        let Some(kind) = item.kind.as_deref() else {
            return;
        };
        if let Some(blocks) = context::prompt(item) {
            // A plain prompt or an output without a call can come from several sources.
            let author = (kind == "agent_message").then_some(Author::Agent);
            self.prompt(line.at, time, author, &blocks);
            return;
        }
        match kind {
            "message" if item.role.as_deref() == Some("assistant") => {
                for text in texts(&item.content) {
                    self.answer(line.at, time, Some(text), Part::Text(text.to_owned()));
                }
            }
            "reasoning" => {
                let shown = if item.summary.is_empty() {
                    &item.content
                } else {
                    &item.summary
                };
                let text = texts(shown).collect::<Vec<_>>().join("\n\n");
                if !text.is_empty() {
                    let shown = format!("<thinking>\n{text}\n</thinking>");
                    let part = Part::Thinking {
                        text,
                        signature: None,
                    };
                    self.answer(line.at, time, Some(&shown), part);
                }
            }
            _ => {
                if let Some(call) = call(item) {
                    if let Part::ToolCall { id, name, .. } = &call {
                        self.tools.insert(id.clone(), name.clone());
                    }
                    self.answer(line.at, time, None, call);
                }
                if let Some(result) = self.result(item) {
                    self.answer(line.at, time, None, result);
                }
            }
        }
    }

    fn prompt(
        &mut self,
        at: usize,
        time: Option<Timestamp>,
        author: Option<Author>,
        blocks: &[Block<'_>],
    ) {
        let mut shown = Vec::new();
        let mut contents = Vec::new();
        for content in blocks.iter().filter_map(content) {
            shown.push(match &content {
                Content::Text(text) => text.clone(),
                Content::Binary { media_type, .. } if media_type.starts_with("audio/") => {
                    "[audio]".to_owned()
                }
                Content::FileRef { .. } => "[file]".to_owned(),
                _ => "[image]".to_owned(),
            });
            contents.push(content);
        }
        if contents.is_empty() {
            return;
        }
        if self.turns.last().is_none_or(|turn| !turn.marked) {
            self.turns.push(Turn::new(format!("rollout-{at}"), false));
        }
        let text = shown.join("\n");
        if self.title.is_none() {
            self.title = title(&text);
        }
        let parts = match contents.as_slice() {
            [Content::Text(text)] => vec![Part::Text(text.clone())],
            _ => vec![Part::Content(contents)],
        };
        let turn = self.turn(at);
        turn.prompts += 1;
        let id = numbered(&turn.id, "user", turn.prompts);
        turn.messages.push(user(id, time, author, text, parts));
    }

    /// Add to the current answer, or start one.
    fn answer(&mut self, at: usize, time: Option<Timestamp>, shown: Option<&str>, part: Part) {
        let model = self.model.clone();
        let turn = self.turn(at);
        let answering = turn
            .messages
            .last()
            .is_some_and(|message| message.role == Role::Assistant);
        if !answering {
            turn.answers += 1;
            turn.messages.push(Message {
                id: numbered(&turn.id, "assistant", turn.answers),
                parent_id: None,
                role: Role::Assistant,
                author: Some(Author::Agent),
                timestamp: time,
                model,
                stop_reason: None,
                usage: std::mem::take(&mut turn.usage),
                text: String::new(),
                parts: Vec::new(),
            });
        }
        if let Some(answer) = turn.messages.last_mut() {
            if let Some(shown) = shown {
                if !answer.text.is_empty() {
                    answer.text.push('\n');
                }
                answer.text.push_str(shown);
            }
            answer.parts.push(part);
        }
    }

    fn result(&self, item: &Payload<'_>) -> Option<Part> {
        let kind = item.kind.as_deref()?;
        if kind == "image_generation_call" {
            let data = decode_base64(item.result.as_deref()?).filter(|data| !data.is_empty())?;
            return Some(Part::ToolResult {
                call_id: item.id.as_deref().unwrap_or_default().to_owned(),
                name: "image_generation".to_owned(),
                content: vec![Content::Binary {
                    media_type: image_type(&data).to_owned(),
                    data,
                }],
                is_error: false,
            });
        }
        if !matches!(kind, "function_call_output" | "custom_tool_call_output") {
            return None;
        }
        let call_id = item.call_id.as_deref()?;
        let (content, is_error) = match &item.output {
            Output::None => (Vec::new(), false),
            Output::Text(text) => {
                let (text, is_error) = printed(text);
                (vec![Content::Text(text)], is_error)
            }
            Output::Blocks(blocks) => (blocks.iter().filter_map(content).collect(), false),
        };
        Some(Part::ToolResult {
            call_id: call_id.to_owned(),
            name: self.tools.get(call_id).cloned().unwrap_or_default(),
            content,
            is_error,
        })
    }
}

/// `<turn>-user`, `<turn>-user-2`, ...: the first ones as agents using Codex's server call them.
fn numbered(turn: &str, role: &str, number: usize) -> String {
    if number == 1 {
        format!("{turn}-{role}")
    } else {
        format!("{turn}-{role}-{number}")
    }
}

fn user(
    id: String,
    timestamp: Option<Timestamp>,
    author: Option<Author>,
    text: String,
    parts: Vec<Part>,
) -> Message {
    Message {
        id,
        parent_id: None,
        role: Role::User,
        author,
        timestamp,
        model: None,
        stop_reason: None,
        usage: Usage::default(),
        text,
        parts,
    }
}

fn texts<'b>(blocks: &'b [Block<'_>]) -> impl Iterator<Item = &'b str> {
    blocks
        .iter()
        .filter_map(|block| block.text.as_deref())
        .filter(|text| !text.is_empty())
}

fn content(block: &Block<'_>) -> Option<Content> {
    if let Some(text) = &block.text {
        (!text.is_empty()).then(|| Content::Text(text.to_string()))
    } else if let Some(url) = &block.image_url {
        url_content(url, UrlKind::Image, None)
    } else if let Some(url) = &block.audio_url {
        // Always inline: there is no kind for the URL of another one
        url_content(url, UrlKind::Document, None)
    } else {
        block.file_id.as_ref().map(|id| Content::FileRef {
            id: id.to_string(),
            name: None,
        })
    }
}

fn call(item: &Payload<'_>) -> Option<Part> {
    let raw = |value: &Option<LazyValue<'_>>| match value.as_ref().map(LazyValue::as_raw_str) {
        Some(raw) if raw.starts_with('{') => raw.to_owned(),
        _ => "{}".to_owned(),
    };
    let one = |key: &str, value: Option<&str>| match value {
        Some(value) => serde_json::json!({ key: value }).to_string(),
        None => "{}".to_owned(),
    };
    let (name, args) = match item.kind.as_deref()? {
        "function_call" => (item.name.as_deref()?, arguments(item.arguments.as_ref())),
        "custom_tool_call" => (item.name.as_deref()?, one("input", item.input.as_deref())),
        "local_shell_call" => ("local_shell", raw(&item.action)),
        "web_search_call" => ("web_search", raw(&item.action)),
        "tool_search_call" => ("tool_search", raw(&item.arguments)),
        "image_generation_call" => (
            "image_generation",
            one("prompt", item.revised_prompt.as_deref()),
        ),
        _ => return None,
    };
    let name = match item.namespace.as_deref() {
        Some(space) if space.ends_with("__") => format!("{space}{name}"),
        Some(space) if !space.is_empty() => format!("{space}__{name}"),
        _ => name.to_owned(),
    };
    let id = item.call_id.as_deref().or(item.id.as_deref());
    Some(Part::ToolCall {
        id: id.unwrap_or_default().to_owned(),
        name,
        args,
    })
}

/// A function's arguments, a string with JSON. Broken JSON is passed on as the text it is.
fn arguments(value: Option<&LazyValue<'_>>) -> String {
    let Some(raw) = value.map(LazyValue::as_raw_str) else {
        return "{}".to_owned();
    };
    if raw.starts_with('{') {
        return raw.to_owned();
    }
    let text: String = sonic_rs::from_str(raw).unwrap_or_default();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        "{}".to_owned()
    } else if trimmed.starts_with('{')
        && sonic_rs::from_str::<serde::de::IgnoredAny>(trimmed).is_ok()
    {
        trimmed.to_owned()
    } else {
        serde_json::json!({ "arguments": text }).to_string()
    }
}

/// What a command printed, and whether it failed. Older versions wrap it in JSON.
fn printed(output: &str) -> (String, bool) {
    if output.starts_with("{\"output\":")
        && let Ok(serde_json::Value::Object(mut wrapped)) = serde_json::from_str(output)
        && let Some(serde_json::Value::String(text)) = wrapped.remove("output")
    {
        let code = wrapped
            .get("metadata")
            .and_then(|meta| meta.get("exit_code"))
            .and_then(serde_json::Value::as_i64);
        return (text, code.is_some_and(|code| code != 0));
    }
    let failed = output
        .strip_prefix("Exit code: ")
        .and_then(|rest| rest.lines().next()?.trim().parse::<i64>().ok())
        .is_some_and(|code| code != 0);
    (output.to_owned(), failed)
}

/// Tells what each response used.
///
/// Newer versions write a record per response. Before, there is only an event with the
/// thread's total and its last response: it is written again when only a rate limit changed.
pub(super) struct Tokens {
    records: bool,
    total: Option<RawUsage>,
    /// Until when lines are copies: a fork had those of its source written again at its start.
    copied_until: Option<Timestamp>,
}

impl Tokens {
    pub fn new(meta: Option<&Line<'_>>) -> Self {
        let payload = meta.map(|meta| &meta.payload);
        // One that says what it is based on has no copies
        let copied =
            payload.is_some_and(|p| p.forked_from_id.is_some() && p.history_base.is_none());
        Self {
            // A total that goes on from the base's isn't one of a new response
            records: payload.is_some_and(|p| p.history_base.is_some()),
            total: None,
            copied_until: meta
                .filter(|_| copied)
                .and_then(|meta| meta.timestamp.as_deref())
                .and_then(timestamp)
                .and_then(|start| start.checked_add(SignedDuration::from_secs(1)).ok()),
        }
    }

    /// What the response used that this line is about. None for any other line.
    pub fn usage(&mut self, line: &Line<'_>, time: Option<Timestamp>) -> Option<Usage> {
        let used = match line.kind {
            Kind::Tokens => {
                self.records = true;
                line.payload.usage?
            }
            Kind::Event if line.payload.is("token_count") => {
                let info = line.payload.info.as_ref()?;
                let total = info.total_token_usage?;
                if self.total.replace(total) == Some(total) || self.records {
                    return None;
                }
                info.last_token_usage?
            }
            _ => return None,
        };
        let copied = time.is_some_and(|time| self.copied_until.is_some_and(|end| time <= end));
        (!copied).then(|| used.into())
    }
}
