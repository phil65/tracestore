//! A session as the messages of the Agent Client Protocol (ACP), version 2.
//!
//! [`replay`] gives the `session/update` notifications an agent sends when a client asks for the
//! whole history (`session/resume` with `replayFrom: start`): to show an old session in a client
//! without starting the agent, or to try on real history what is meant for live messages.

mod patch;
mod tools;

use std::collections::HashSet;
use std::path::Path;

use agent_client_protocol_schema::v2::{
    AgentMessage, AgentThought, AudioContent, BlobResourceContents, ContentBlock, EmbeddedResource,
    EmbeddedResourceResource, IdleStateUpdate, ImageContent, Meta, ReplayComplete, ResourceLink,
    SessionInfoUpdate, SessionUpdate, StateUpdate, TextContent, ToolCallContent, ToolCallStatus,
    ToolCallUpdate, UpdateSessionNotification, UsageUpdate, UserMessage,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::json::is_zero;
use crate::sessions::AgentSession;
use crate::{Agent, Content, Message, Part, Role, Session, Usage};

/// The notifications for a session, as `session` lists it and `read` has it.
///
/// Every message and thought comes whole. A tool call comes twice, as it does live: when it is
/// made and with its result; one without a result is cancelled. At the end are the size of the
/// context (Claude Code and Codex), `replay_complete` and the state `idle`.
///
/// `rawInput` and `rawOutput` of a tool call have what the agent stored. The file, search and
/// command tools of Claude Code and Codex also have a kind, a title, locations and diffs. The
/// line numbers in these are counted from 1: the agents don't store the real ones.
///
/// ACP has no place for the time, model, tokens and stop reason of a message: they are in `_meta`,
/// as `tracestore/timestamp`, `tracestore/model`, `tracestore/usage` and `tracestore/stopReason`,
/// the time of a tool's result as `tracestore/endedAt`.
#[must_use]
pub fn replay(session: &AgentSession, read: Session) -> Vec<UpdateSessionNotification> {
    let mut replay = Replay {
        session,
        updates: Vec::new(),
        ids: HashSet::new(),
        answered: answered(&read),
        with_diff: HashSet::new(),
    };
    let mut info = SessionInfoUpdate::new();
    if let Some(title) = session.title.as_deref().or(read.title.as_deref()) {
        info = info.title(title);
    }
    if let Some(time) = session.updated_at.or(read.updated_at) {
        info = info.updated_at(time.to_string());
    }
    replay.add(SessionUpdate::SessionInfoUpdate(info));
    let context = context(session.agent, &read.messages);
    for message in read.messages {
        replay.message(message);
    }
    if let Some(used) = context {
        replay.add(SessionUpdate::UsageUpdate(UsageUpdate::new().used(used)));
    }
    replay.add(SessionUpdate::ReplayComplete(ReplayComplete::new()));
    let idle = StateUpdate::Idle(IdleStateUpdate::new());
    replay.add(SessionUpdate::StateUpdate(idle));
    replay.updates
}

/// The calls that have a result.
fn answered(session: &Session) -> HashSet<String> {
    let parts = session.messages.iter().flat_map(|it| &it.parts);
    let ids = parts.filter_map(|part| match part {
        Part::ToolResult { call_id, .. } => Some(call_id.clone()),
        _ => None,
    });
    ids.collect()
}

/// How much was in the context at the last response. The others don't store it for each one.
fn context(agent: Agent, messages: &[Message]) -> Option<u64> {
    if !matches!(agent, Agent::Claude | Agent::Codex) {
        return None;
    }
    let mut usages = messages.iter().rev().map(|message| message.usage);
    let usage = usages.find(|usage| !is_zero(usage))?;
    let Usage {
        input,
        output,
        cache_read,
        cache_write,
    } = usage;
    let parts = [input, output, cache_read, cache_write];
    Some(parts.into_iter().fold(0, u64::saturating_add))
}

struct Replay<'a> {
    session: &'a AgentSession,
    updates: Vec<UpdateSessionNotification>,
    /// Of messages and thoughts.
    ids: HashSet<String>,
    answered: HashSet<String>,
    /// The calls shown with what they change in files.
    with_diff: HashSet<String>,
}

impl Replay<'_> {
    fn add(&mut self, update: SessionUpdate) {
        let id = &*self.session.id;
        self.updates
            .push(UpdateSessionNotification::new(id, update));
    }

    fn message(&mut self, message: Message) {
        let mut meta = Meta::new();
        if let Some(time) = message.timestamp {
            meta.insert("tracestore/timestamp".into(), json!(time));
        }
        let time = meta.clone();
        if let Some(model) = message.model {
            meta.insert("tracestore/model".into(), model.into());
        }
        if !is_zero(&message.usage) {
            meta.insert("tracestore/usage".into(), json!(message.usage));
        }
        if let Some(reason) = message.stop_reason {
            meta.insert("tracestore/stopReason".into(), reason.into());
        }
        // What is about the whole message is only on its first update
        let mut next_meta = || std::mem::replace(&mut meta, time.clone());

        let mut parts = message.parts.into_iter().peekable();
        while let Some(part) = parts.next() {
            let mut blocks = match part {
                Part::Text(text) => vec![text_block(text)],
                Part::Content(items) => items.into_iter().map(block).collect(),
                Part::Thinking { text, .. } => {
                    if !text.is_empty() {
                        let thought = AgentThought::new(self.id(&message.id))
                            .content(vec![text_block(text)])
                            .meta(next_meta());
                        self.add(SessionUpdate::AgentThought(thought));
                    }
                    continue;
                }
                Part::ToolCall { id, name, args } => {
                    self.call(id, name, &args, next_meta());
                    continue;
                }
                Part::ToolResult {
                    call_id,
                    name,
                    content,
                    is_error,
                } => {
                    let update = self.result(call_id, name, content, is_error);
                    let update = match message.timestamp {
                        Some(time) => {
                            let ended = ("tracestore/endedAt".to_owned(), json!(time));
                            update.meta(Meta::from_iter([ended]))
                        }
                        None => update,
                    };
                    self.add(SessionUpdate::ToolCallUpdate(update));
                    continue;
                }
            };
            // What follows without anything in between is one message
            while let Some(more) =
                parts.next_if(|it| matches!(it, Part::Text(_) | Part::Content(_)))
            {
                match more {
                    Part::Text(text) => blocks.push(text_block(text)),
                    Part::Content(items) => blocks.extend(items.into_iter().map(block)),
                    _ => {}
                }
            }
            let id = self.id(&message.id);
            self.add(match message.role {
                Role::User => SessionUpdate::UserMessage(
                    UserMessage::new(id).content(blocks).meta(next_meta()),
                ),
                Role::Assistant => SessionUpdate::AgentMessage(
                    AgentMessage::new(id).content(blocks).meta(next_meta()),
                ),
            });
        }
    }

    /// The ID of a message, or one like it: a message of ours can be several.
    fn id(&mut self, id: &str) -> String {
        let id = if id.is_empty() { "message" } else { id };
        let mut new = id.to_owned();
        let mut count = 1;
        while !self.ids.insert(new.clone()) {
            count += 1;
            new = format!("{id}-{count}");
        }
        new
    }

    fn call(&mut self, id: String, name: String, args: &str, meta: Meta) {
        let input = serde_json::from_str(args).unwrap_or_else(|_| Value::from(args));
        let cwd = self.session.cwd.as_deref().map(Path::new);
        let about = tools::about(self.session.agent, &name, &input, cwd);
        let status = if self.answered.contains(&id) {
            ToolCallStatus::InProgress
        } else {
            ToolCallStatus::Cancelled
        };
        let mut update = ToolCallUpdate::new(&*id).status(status).meta(meta);
        update = match about {
            Some(about) => {
                if !about.locations.is_empty() {
                    update = update.locations(about.locations);
                }
                if let Some(diff) = about.diff {
                    update = update.content(vec![ToolCallContent::from(diff)]);
                    self.with_diff.insert(id);
                }
                update.kind(about.kind).title(about.title)
            }
            None => update.title(&*name),
        };
        let update = update.name(name).raw_input(input);
        self.add(SessionUpdate::ToolCallUpdate(update));
    }

    fn result(
        &self,
        call_id: String,
        name: String,
        content: Vec<Content>,
        is_error: bool,
    ) -> ToolCallUpdate {
        let output = match &content[..] {
            [Content::Text(text)] => Value::from(&**text),
            content => json!(content),
        };
        let mut update = ToolCallUpdate::new(&*call_id).raw_output(output);
        // The change says more than "edited", unless it wasn't made
        if is_error || !self.with_diff.contains(&call_id) {
            let content = content.into_iter().map(|item| block(item).into());
            update = update.content(content.collect::<Vec<_>>());
        }
        if !name.is_empty() {
            update = update.name(name);
        }
        update.status(if is_error {
            ToolCallStatus::Failed
        } else {
            ToolCallStatus::Completed
        })
    }
}

fn text_block(text: String) -> ContentBlock {
    ContentBlock::Text(TextContent::new(text))
}

fn block(content: Content) -> ContentBlock {
    match content {
        Content::Text(text) => text_block(text),
        Content::Binary { media_type, data } => {
            let data = STANDARD.encode(data);
            if media_type.starts_with("image/") {
                ContentBlock::Image(ImageContent::new(data, media_type))
            } else if media_type.starts_with("audio/") {
                ContentBlock::Audio(AudioContent::new(data, media_type))
            } else {
                let file = BlobResourceContents::new(data, "attachment:").mime_type(&media_type);
                let file = EmbeddedResourceResource::BlobResourceContents(file);
                ContentBlock::Resource(EmbeddedResource::new(file))
            }
        }
        Content::Url {
            url, media_type, ..
        } => {
            let name = url.rsplit(['/', '\\']).next().unwrap_or(&url).to_owned();
            // Also the path of a file
            let url = if Path::new(&url).is_absolute() {
                format!("file://{url}")
            } else {
                url
            };
            let link = ResourceLink::new(name, url);
            ContentBlock::ResourceLink(match &media_type {
                Some(media_type) => link.mime_type(media_type),
                None => link,
            })
        }
        Content::FileRef { id, name } => {
            let name = name.unwrap_or_else(|| id.clone());
            ContentBlock::ResourceLink(ResourceLink::new(name, id))
        }
    }
}
