//! Which lines of a transcript are the conversation.

use std::collections::{HashMap, HashSet};

use indexmap::{IndexMap, IndexSet};

use super::raw::{Entry, parse};

/// `entrypoint` of the lines agentpool writes. A compaction boundary with it starts the
/// conversation anew: what was before isn't part of it, whatever the links say.
const AGENTPOOL: &str = "agentpool";

/// The lines a conversation's links can lead through, besides messages and system lines.
const LINKS: [&str; 3] = ["attachment", "progress", "saved_hook_context"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum View {
    /// What Claude Code has after the last compaction.
    Current,
    /// Follow the conversation back across compactions.
    Whole,
}

/// The thread that ends at the last message, without what the user rewound.
/// All messages if the thread can't be followed.
///
/// `entries` are the user, assistant and system lines among `lines`.
pub(super) fn conversation<'e, 'a>(
    entries: &'e [Entry<'a>],
    lines: &[&[u8]],
    view: View,
) -> Vec<&'e Entry<'a>> {
    let restart = entries
        .iter()
        .rposition(|e| e.is_boundary() && e.entrypoint.as_deref() == Some(AGENTPOOL));
    let entries = &entries[restart.unwrap_or(0)..];
    let messages: Vec<&Entry<'a>> = entries.iter().filter(|e| e.is_message()).collect();
    if messages.iter().any(|m| {
        // agentpool used to write only the answers, without links
        m.parent_uuid.is_none()
            || m.uuid.is_none()
            || (m.version.as_deref() == Some(AGENTPOOL)
                && m.entrypoint.as_deref() != Some(AGENTPOOL))
    }) {
        return messages;
    }
    // Also the user and assistant lines without content: links lead through them
    let mut index: IndexMap<&str, Node<'e, 'a>> = IndexMap::with_capacity(entries.len());
    for entry in entries.iter().filter(|e| e.uuid.is_some()) {
        // A logical parent can itself be an attachment, so link it before bridging.
        let parent = if view == View::Whole
            && entry.is_boundary()
            && entry.entrypoint.as_deref() != Some(AGENTPOOL)
            && entry.parent().is_none()
        {
            entry.logical_parent_uuid.as_deref()
        } else {
            entry.parent()
        };
        index.insert(
            entry.id(),
            Node {
                entry,
                parent: parent.map(str::to_owned),
            },
        );
    }
    bridge(&mut index, lines);
    let Some(thread) = resolve(&index) else {
        return messages;
    };
    let mut kept: HashSet<&str> = thread.iter().copied().collect();
    let mut after_summary = None;
    for (at, id) in thread.iter().enumerate() {
        let entry = index[*id].entry;
        if !entry.is_boundary() {
            continue;
        }
        let preserved = entry
            .compact_metadata
            .as_ref()
            .and_then(|metadata| metadata.preserved_messages.as_ref());
        if view == View::Current || at == 0 {
            after_summary = preserved;
        } else if let Some(preserved) = preserved {
            // A kept message can be off the parent chain. Take it once, in file order.
            kept.extend(preserved.uuids.iter().map(AsRef::as_ref));
        }
    }
    let retracted = index
        .values()
        .map(|n| n.entry)
        .filter(|e| e.subtype.as_deref() == Some("model_refusal_fallback"))
        .flat_map(|e| &e.retracted_message_uuids);
    for id in retracted {
        kept.remove(id.as_ref());
    }
    if view == View::Whole && after_summary.is_none() {
        return messages
            .into_iter()
            .filter(|m| kept.remove(m.id()))
            .collect();
    }
    let mut said: Vec<&Entry<'a>> = messages
        .iter()
        .copied()
        .filter(|m| kept.contains(m.id()))
        .collect();
    // Only when we started at a boundary do the messages it kept follow the summary.
    // Across a boundary they are already in their original places.
    if let Some(preserved) = after_summary
        && let Some(anchor) = preserved.anchor_uuid.as_deref()
        && let Some(at) = said.iter().position(|m| m.id() == anchor)
    {
        let ids: HashSet<&str> = preserved.uuids.iter().map(AsRef::as_ref).collect();
        let before = messages
            .iter()
            .copied()
            .filter(|m| ids.contains(m.id()) && !kept.contains(m.id()));
        said.splice(at + 1..at + 1, before.collect::<Vec<_>>());
    }
    said
}

struct Node<'e, 'a> {
    entry: &'e Entry<'a>,
    parent: Option<String>,
}

/// Link entries whose parent is another kind of line (attachments, mostly) to the next one up
/// that is in the index.
fn bridge(index: &mut IndexMap<&str, Node<'_, '_>>, lines: &[&[u8]]) {
    let missing = |index: &IndexMap<&str, Node<'_, '_>>, parent: &Option<String>| {
        parent
            .as_deref()
            .is_some_and(|parent| !index.contains_key(parent))
    };
    if !index.values().any(|node| missing(index, &node.parent)) {
        return;
    }
    let mut repaired = Vec::new();
    let (links, _) = parse(lines, &LINKS, &mut repaired);
    let parents: HashMap<&str, Option<&str>> = links
        .iter()
        .filter(|l| l.uuid.is_some())
        .map(|l| (l.id(), l.parent()))
        .collect();
    let bridged: Vec<(usize, Option<String>)> = index
        .values()
        .enumerate()
        .filter(|(_, node)| missing(index, &node.parent))
        .map(|(at, node)| {
            let mut parent = node.parent.as_deref();
            let mut seen = HashSet::new();
            while let Some(id) = parent
                && !index.contains_key(id)
                && let Some(next) = parents.get(id)
                && seen.insert(id)
            {
                parent = *next;
            }
            (at, parent.map(str::to_owned))
        })
        .collect();
    for (at, parent) in bridged {
        index[at].parent = parent;
    }
}

/// The thread ending at the last message, root first.
fn resolve<'e>(index: &IndexMap<&'e str, Node<'e, '_>>) -> Option<Vec<&'e str>> {
    let messages = || index.values().map(|n| n.entry).filter(|e| e.is_message());
    let main = |e: &&Entry<'_>| {
        !e.is_sidechain && !e.is_meta && e.team_name.as_deref().is_none_or(str::is_empty)
    };
    let leaf = messages().rfind(main).or_else(|| messages().next_back())?;
    let mut thread: Vec<&'e str> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut current = index.get_key_value(leaf.id());
    while let Some((id, node)) = current
        && seen.insert(id)
    {
        thread.push(id);
        current = node
            .parent
            .as_deref()
            .filter(|parent| !parent.is_empty())
            .and_then(|parent| index.get_key_value(parent));
    }
    // If an older link is missing or circular, keep the current conversation. Falling
    // back to the entire file here would put rewound branches back in it.
    if index[*thread.last()?].parent.is_some() {
        let boundary = thread.iter().position(|id| {
            let entry = index[*id].entry;
            entry.is_boundary() && entry.parent().is_none()
        })?;
        thread.truncate(boundary + 1);
    }
    thread.reverse();
    Some(recover_parallel_calls(index, thread))
}

/// Put back the calls and results of parallel tool calls. A response has a line per block and
/// each result links to the line of its call, so a walk up the links sees one of them only.
/// A result is looked for by its link, the call it names as its source, and its call's ID.
fn recover_parallel_calls<'e>(
    index: &IndexMap<&'e str, Node<'e, '_>>,
    thread: Vec<&'e str>,
) -> Vec<&'e str> {
    let on_thread: HashSet<&str> = thread.iter().copied().collect();
    // Response ID -> its last line on the thread
    let mut anchors: IndexMap<&str, &'e str> = IndexMap::new();
    for id in &thread {
        let entry = index[*id].entry;
        if entry.is("assistant")
            && let Some(response) = entry.response_id()
        {
            anchors.insert(response, id);
        }
    }
    if anchors.is_empty() {
        return thread;
    }
    let mut siblings: HashMap<&str, Vec<(&'e str, &Entry<'_>)>> = HashMap::new();
    let mut results: HashMap<&str, Vec<(&'e str, &Entry<'_>)>> = HashMap::new();
    // Call ID -> the line with the call, None if several responses have one with this ID
    let mut callers: HashMap<&str, Option<&Entry<'_>>> = HashMap::new();
    for entry in index
        .values()
        .map(|n| n.entry)
        .filter(|e| e.is("assistant"))
    {
        for call in calls(entry) {
            let caller = callers.entry(call).or_insert(Some(entry));
            let same = caller.is_some_and(|c| c.response_id() == entry.response_id());
            *caller = same.then_some(entry);
        }
    }
    for (id, node) in index {
        let entry = node.entry;
        if entry.is("assistant") {
            if let Some(response) = entry.response_id().filter(|r| anchors.contains_key(r)) {
                siblings.entry(response).or_default().push((id, entry));
            }
        } else if is_tool_result(entry) && !on_thread.contains(id) {
            let parent = node.parent.as_deref();
            let source = entry.source_assistant.as_deref();
            let callers = answered_calls(entry)
                .filter_map(|call| callers.get(call).copied().flatten())
                .map(Entry::id);
            let places: IndexSet<&str> = parent.into_iter().chain(source).chain(callers).collect();
            for place in places.into_iter().filter(|place| !place.is_empty()) {
                results.entry(place).or_default().push((id, entry));
            }
        }
    }
    let mut answered: HashSet<&str> = thread
        .iter()
        .flat_map(|id| answered_calls(index[*id].entry))
        .collect();
    let mut inserts: HashMap<&str, Vec<&'e str>> = HashMap::new();
    for (response, anchor) in &anchors {
        let group = siblings.get(response).map_or(&[][..], Vec::as_slice);
        let calls: HashSet<&str> = group.iter().flat_map(|(_, e)| calls(e)).collect();
        let mut missing: Vec<_> = group
            .iter()
            .filter(|(id, _)| !on_thread.contains(id))
            .copied()
            .collect();
        let mut found = Vec::new();
        for (id, member) in group {
            for (result_id, result) in results.get(id).into_iter().flatten() {
                let ids: Vec<&str> = answered_calls(result).collect();
                let same_writer = result.is_sidechain == member.is_sidechain
                    && result.agent_id == member.agent_id;
                if same_writer
                    && ids.iter().any(|id| calls.contains(id))
                    && !ids.iter().all(|id| answered.contains(id))
                {
                    answered.extend(ids);
                    found.push((*result_id, *result));
                }
            }
        }
        missing.sort_by_key(|(_, e)| e.timestamp.as_deref().unwrap_or_default());
        found.sort_by_key(|(_, e)| e.timestamp.as_deref().unwrap_or_default());
        inserts.insert(
            anchor,
            missing.into_iter().chain(found).map(|(id, _)| id).collect(),
        );
    }
    let mut complete = Vec::with_capacity(thread.len());
    for id in thread {
        complete.push(id);
        complete.extend(inserts.remove(id).into_iter().flatten());
    }
    complete
}

/// Other blocks can come with the result (a reminder, say).
fn is_tool_result(entry: &Entry<'_>) -> bool {
    entry.is("user") && entry.blocks().iter().any(|b| b.is("tool_result"))
}

fn calls<'e>(entry: &'e Entry<'_>) -> impl Iterator<Item = &'e str> {
    entry
        .blocks()
        .iter()
        .filter(|b| b.is("tool_use"))
        .filter_map(|b| b.id.as_deref())
}

fn answered_calls<'e>(entry: &'e Entry<'_>) -> impl Iterator<Item = &'e str> {
    let results = entry
        .blocks()
        .iter()
        .filter(|b| entry.is("user") && b.is("tool_result"));
    results.map(|b| b.tool_use_id.as_deref().unwrap_or_default())
}
