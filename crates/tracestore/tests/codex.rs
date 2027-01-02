use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tracestore::{Content, MessageFilter, Part, Role, Session, Usage, codex};

const THREAD: &str = "01a00000-0000-7000-8000-000000000001";
const FORK: &str = "01a00000-0000-7000-8000-000000000002";

/// A line, each a second after the one before.
fn line(at: usize, kind: &str, payload: &Value) -> Value {
    let time = format!("2026-12-01T10:{:02}:{:02}.000Z", at / 60, at % 60);
    json!({"timestamp": time, "type": kind, "payload": payload})
}

fn meta(id: &str) -> (&'static str, Value) {
    (
        "session_meta",
        json!({"id": id, "cwd": "/work", "timestamp": "2026-12-01T10:00:00Z"}),
    )
}

fn user(text: &str) -> (&'static str, Value) {
    let content = json!([{"type": "input_text", "text": text}]);
    (
        "response_item",
        json!({"type": "message", "role": "user", "content": content}),
    )
}

fn assistant(text: &str) -> (&'static str, Value) {
    let content = json!([{"type": "output_text", "text": text}]);
    (
        "response_item",
        json!({"type": "message", "role": "assistant", "content": content}),
    )
}

fn started(turn: &str) -> (&'static str, Value) {
    (
        "event_msg",
        json!({"type": "task_started", "turn_id": turn}),
    )
}

fn text_of(lines: &[(&str, Value)], first_ordinal: Option<usize>) -> String {
    lines
        .iter()
        .enumerate()
        .map(|(at, (kind, payload))| {
            let mut line = line(at, kind, payload);
            if let Some(first) = first_ordinal {
                line["ordinal"] = json!(first + at);
            }
            format!("{line}\n")
        })
        .collect()
}

fn path(home: &Path, name: &str) -> PathBuf {
    let folder = home.join("sessions/2026/12/01");
    std::fs::create_dir_all(&folder).unwrap();
    folder.join(format!("rollout-2026-12-01T10-00-00-{name}.jsonl"))
}

fn write(home: &Path, name: &str, lines: &[(&str, Value)], first: Option<usize>) -> PathBuf {
    let path = path(home, name);
    std::fs::write(&path, text_of(lines, first)).unwrap();
    path
}

fn read(lines: &[(&str, Value)]) -> Session {
    let home = tempfile::tempdir().unwrap();
    codex::read(&write(home.path(), THREAD, lines, None)).unwrap()
}

fn shown(session: &Session) -> Vec<(&str, &str)> {
    let messages = session.messages.iter();
    messages.map(|m| (m.id.as_str(), m.text.as_str())).collect()
}

#[test]
fn a_turn_is_a_prompt_and_an_answer() {
    let image = json!([
        {"type": "input_text", "text": "Look"},
        {"type": "input_text", "text": "<image name=[Image #1] path=\"/a.png\">"},
        {"type": "input_image", "image_url": "data:image/png;base64,aGk="},
        {"type": "input_text", "text": "</image>"},
    ]);
    let session = read(&[
        meta(THREAD),
        started("t1"),
        user("<environment_context>\n  <cwd>/work</cwd>\n</environment_context>"),
        (
            "response_item",
            json!({"type": "message", "role": "developer", "content": []}),
        ),
        ("turn_context", json!({"turn_id": "t1", "model": "gpt-5.5"})),
        (
            "response_item",
            json!({"type": "message", "role": "user", "content": image}),
        ),
        (
            "event_msg",
            json!({"type": "user_message", "message": "Look"}),
        ),
        (
            "response_item",
            json!({"type": "reasoning", "summary": [{"type": "summary_text", "text": "Hm"}]}),
        ),
        (
            "response_item",
            json!({"type": "reasoning", "summary": [], "encrypted_content": "x"}),
        ),
        (
            "response_item",
            json!({"type": "function_call", "name": "bash", "namespace": "mcp__a",
            "arguments": "{\"n\": 1.0}", "call_id": "c1"}),
        ),
        (
            "response_item",
            json!({"type": "function_call_output", "call_id": "c1",
            "output": "Exit code: 2\nOutput:\nno"}),
        ),
        (
            "response_item",
            json!({"type": "custom_tool_call", "name": "exec", "input": "ls()", "call_id": "c2"}),
        ),
        (
            "response_item",
            json!({"type": "custom_tool_call_output", "call_id": "c2",
            "output": [{"type": "input_text", "text": "a"},
                {"type": "input_image", "image_url": "https://example.org/a.png"}]}),
        ),
        (
            "response_item",
            json!({"type": "custom_tool_call_output", "call_id": "c2",
            "output": "{\"output\":\"ok\",\"metadata\":{\"exit_code\":0}}"}),
        ),
        (
            "response_item",
            json!({"type": "web_search_call", "id": "w", "action": {"type": "search", "query": "q"}}),
        ),
        assistant("Done"),
        user("And?"), // Said during the turn
        assistant("That"),
        (
            "event_msg",
            json!({"type": "turn_aborted", "turn_id": "t1"}),
        ),
    ]);
    assert_eq!(
        shown(&session),
        [
            ("t1-user", "Look\n[image]"),
            ("t1-assistant", "<thinking>\nHm\n</thinking>\nDone"),
            ("t1-user-2", "And?"),
            ("t1-assistant-2", "That"),
        ]
    );
    assert_eq!(session.title.as_deref(), Some("Look [image]"));
    assert!(
        matches!(&session.messages[0].parts[..], [Part::Content(items)]
        if matches!(&items[..], [Content::Text(_), Content::Binary { data, .. }] if data == b"hi"))
    );
    let answer = &session.messages[1];
    assert_eq!(answer.model.as_deref(), Some("gpt-5.5"));
    assert_eq!(answer.stop_reason, None);
    let interrupted = session.messages[3].stop_reason.as_deref();
    assert_eq!(interrupted, Some("interrupted"));
    let parts: Vec<String> = answer
        .parts
        .iter()
        .map(|part| match part {
            Part::Text(text) => format!("text {text}"),
            Part::Thinking { text, .. } => format!("thinking {text}"),
            Part::ToolCall { id, name, args } => format!("{id} {name} {args}"),
            Part::ToolResult {
                name,
                content,
                is_error,
                ..
            } => format!("{name} {} {is_error}", content.len()),
            Part::Content(_) => "content".to_owned(),
        })
        .collect();
    assert_eq!(
        parts,
        [
            "thinking Hm",
            "c1 mcp__a__bash {\"n\": 1.0}",
            "mcp__a__bash 1 true",
            "c2 exec {\"input\":\"ls()\"}",
            "exec 2 false",
            "exec 1 false",
            "w web_search {\"type\":\"search\",\"query\":\"q\"}",
            "text Done",
        ]
    );
}

#[test]
fn old_threads_have_no_turn_ids() {
    let session = read(&[
        meta(THREAD),
        user("# AGENTS.md instructions for /work\n\n<INSTRUCTIONS>\nBe kind\n</INSTRUCTIONS>"),
        user("One"),
        ("turn_context", json!({"model": "gpt-5"})),
        assistant("1"),
        user("Two"),
        assistant("2"),
    ]);
    assert_eq!(
        shown(&session),
        [
            ("rollout-2-user", "One"),
            ("rollout-2-assistant", "1"),
            ("rollout-5-user", "Two"),
            ("rollout-5-assistant", "2"),
        ]
    );
}

#[test]
fn turns_taken_back_are_left_out() {
    let session = read(&[
        meta(THREAD),
        started("a"),
        user("One"),
        started("b"),
        user("Two"),
        started("c"),
        user("Three"),
        started("d"), // No prompt: goes with those before it
        assistant("Compacted"),
        (
            "event_msg",
            json!({"type": "thread_rolled_back", "num_turns": 2}),
        ),
        (
            "compacted",
            json!({"message": "So far", "replacement_history": [{"type": "message"}]}),
        ),
        started("e"),
        user("Four"),
    ]);
    let expected = [
        ("a-user", "One"),
        ("a-summary", "So far"),
        ("e-user", "Four"),
    ];
    assert_eq!(shown(&session), expected);
    assert_eq!(session.messages[0].author, None);
    assert_eq!(
        session.messages[1].author,
        Some(tracestore::Author::Program)
    );
}

#[test]
fn a_fork_has_its_sources_turns() {
    let home = tempfile::tempdir().unwrap();
    let used = |input: u64| {
        let usage = json!({"input_tokens": input, "cached_input_tokens": 1, "output_tokens": 2});
        (
            "token_usage_record",
            json!({"response_id": "r", "model": "m", "usage": usage}),
        )
    };
    let source = [
        meta(THREAD),
        started("a"),
        user("One"),
        assistant("1"),
        used(10),
        started("b"),
        user("Two"),
    ];
    let source = write(home.path(), THREAD, &source, Some(0));
    let mut head = meta(FORK);
    head.1["forked_from_id"] = json!(THREAD);
    head.1["history_base"] = json!({"thread_id": THREAD, "end_ordinal_exclusive": 5});
    let total = json!({"input_tokens": 9, "output_tokens": 2});
    let info = json!({"total_token_usage": total, "last_token_usage": total});
    let fork = [
        head,
        ("event_msg", json!({"type": "token_count", "info": info})), // The source's
        started("c"),
        user("Other"),
        assistant("2"),
        used(20),
    ];
    let path = write(home.path(), FORK, &fork, Some(5));

    let session = codex::read(&path).unwrap();
    let expected = [
        ("a-user", "One"),
        ("a-assistant", "1"),
        ("c-user", "Other"),
        ("c-assistant", "2"),
    ];
    assert_eq!(shown(&session), expected);
    let own = Usage {
        input: 19,
        output: 2,
        cache_read: 1,
        cache_write: 0,
    };
    assert_eq!(session.usage, own);
    assert_eq!(session.messages[1].usage.input, 9);

    let since = "2026-12-01T00:00:00Z".parse().unwrap();
    let rows = codex::usage(&[path.clone(), source.clone()], since);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].hour.as_str(), rows[0].responses),
        ("2026-12-01T10", 2)
    );
    assert_eq!(
        (rows[0].model.as_deref(), rows[0].usage.input),
        (Some("m"), 28)
    );

    // The source is packed, then gone
    let packed = zstd::encode_all(&*std::fs::read(&source).unwrap(), 3).unwrap();
    std::fs::remove_file(&source).unwrap();
    std::fs::write(source.with_extension("jsonl.zst"), packed).unwrap();
    assert_eq!(codex::read(&path).unwrap(), session);
    assert_eq!(codex::read(&source).unwrap().messages.len(), 3);
    std::fs::remove_file(source.with_extension("jsonl.zst")).unwrap();
    let alone = codex::read(&path).unwrap();
    assert_eq!((alone.messages.len(), alone.skipped), (2, 1));
}

#[test]
fn responses_count_once() {
    let count = |total: u64, last: u64| {
        let usage = |input: u64| json!({"input_tokens": input, "cached_input_tokens": 1, "output_tokens": 0});
        let info = json!({"total_token_usage": usage(total), "last_token_usage": usage(last)});
        ("event_msg", json!({"type": "token_count", "info": info}))
    };
    let used = json!({"input_tokens": 100, "cache_write_input_tokens": 30, "output_tokens": 5});
    let session = read(&[
        meta(THREAD),
        user("Hi"),
        ("event_msg", json!({"type": "token_count", "info": null})),
        assistant("a"),
        count(5, 5),
        count(5, 5), // Only the rate limit changed
        count(12, 7),
        // A newer version goes on with records, each before its event
        ("token_usage_record", json!({"usage": used})),
        count(112, 100),
    ]);
    let expected = Usage {
        input: 80,
        output: 5,
        cache_read: 2,
        cache_write: 30,
    };
    assert_eq!(session.usage, expected);
    assert_eq!(session.messages[1].usage, expected);
}

#[test]
fn lists_current_files() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(
        codex::rollouts(home.path(), true).unwrap(),
        Vec::<PathBuf>::new()
    );
    let first = write(
        home.path(),
        THREAD,
        &[meta(THREAD), user("One\nand more")],
        None,
    );
    write(home.path(), FORK, &[meta(FORK)], None); // Never used
    // Taken back to an earlier turn: a new file of the same thread
    let newer = path(home.path(), &format!("{THREAD}_{FORK}"));
    let newer = newer.with_file_name(
        newer
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .replace("T10-00-00", "T11-00-00"),
    );
    std::fs::write(&newer, text_of(&[meta(THREAD), user("Again")], None)).unwrap();
    std::fs::write(home.path().join("sessions/2026/notes.txt"), "x").unwrap();

    let paths = codex::rollouts(home.path(), true).unwrap();
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[0], newer);
    let infos = codex::thread_infos(&paths, Some("/work"), None);
    assert_eq!(infos.len(), 1);
    assert_eq!(
        (infos[0].id.as_str(), infos[0].title.as_deref()),
        (THREAD, Some("Again"))
    );
    assert_eq!(
        infos[0].updated_at,
        Some("2026-12-01T10:00:01Z".parse().unwrap())
    );
    assert!(codex::thread_infos(&paths, Some("/other"), None).is_empty());

    let index = home.path().join("session_index.jsonl");
    let named = |name: &str| json!({"id": THREAD, "thread_name": name, "updated_at": ""});
    std::fs::write(index, format!("{}\n{}\n", named("Old"), named("New"))).unwrap();
    assert_eq!(
        codex::thread_infos(&paths, None, None)[0].title.as_deref(),
        Some("New")
    );
    assert_eq!(codex::read(&first).unwrap().title.as_deref(), Some("New"));
}

#[test]
fn a_broken_line_hides_no_other() {
    let home = tempfile::tempdir().unwrap();
    let path = path(home.path(), THREAD);
    let text = text_of(&[meta(THREAD), user("One"), assistant("1")], None);
    let half = line(3, "response_item", &assistant("cut").1)
        .to_string()
        .replace("cut", "\\ud83d");
    std::fs::write(&path, format!("{text}{half}\nnot json\n{{\"type\": 1}}\n")).unwrap();
    let filter = MessageFilter {
        role: Some(Role::Assistant),
        ..MessageFilter::default()
    };
    let batch = codex::read_many(&[path.clone(), home.path().join("gone.jsonl")], &filter);
    assert_eq!(batch.errors.len(), 1);
    assert_eq!(batch.sessions[0].skipped, 1);
    assert_eq!(
        shown(&batch.sessions[0]),
        [("rollout-1-assistant", "1\n\u{fffd}")]
    );
    let (found, message) =
        codex::find_message(std::slice::from_ref(&path), "rollout-1-user").unwrap();
    assert_eq!((found, message.text.as_str()), (path.clone(), "One"));
    assert_eq!(codex::find_message(&[path], "x"), None);
}

#[test]
fn a_thread_taken_back_goes_on_in_a_new_file() {
    let used = |input: u64| {
        let usage = json!({"input_tokens": input, "output_tokens": 0});
        ("token_usage_record", json!({"usage": usage}))
    };
    let home = tempfile::tempdir().unwrap();
    let turn = |id: &'static str, input| [started(id), user(id), assistant("ok"), used(input)];
    let first = [
        vec![meta(THREAD)],
        turn("a", 10).into(),
        turn("b", 5).into(),
    ]
    .concat();
    let first = write(home.path(), THREAD, &first, Some(0));
    let mut head = meta(THREAD);
    head.1["history_base"] = json!({"thread_id": THREAD, "end_ordinal_exclusive": 5});
    let next = [vec![head], turn("c", 1).into()].concat();
    let next = write(home.path(), &format!("{THREAD}_{FORK}"), &next, Some(5));

    let session = codex::read(&next).unwrap();
    let ids: Vec<&str> = session.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["a-user", "a-assistant", "c-user", "c-assistant"]);
    assert_eq!(session.usage.input, 16);
    let since = "2026-12-01T00:00:00Z".parse().unwrap();
    for paths in [vec![next.clone()], vec![next, first]] {
        let rows = codex::usage(&paths, since);
        assert_eq!((rows[0].responses, rows[0].usage.input), (3, 16));
    }
}

#[test]
fn a_rollout_based_on_itself_is_read_once() {
    let home = tempfile::tempdir().unwrap();
    let mut head = meta(THREAD);
    head.1["history_base"] = json!({"thread_id": THREAD, "end_ordinal_exclusive": 9});
    let path = write(home.path(), THREAD, &[head, user("Hi")], Some(0));
    let session = codex::read(&path).unwrap();
    assert_eq!((session.messages.len(), session.skipped), (1, 1));
}

#[test]
fn a_subagent_doesnt_have_its_parents_lines() {
    let home = tempfile::tempdir().unwrap();
    let mut head = meta(THREAD);
    head.1["subagent_history_start_ordinal"] = json!(3);
    let used = |input: u64| {
        (
            "token_usage_record",
            json!({"usage": {"input_tokens": input}}),
        )
    };
    let lines = [
        head,
        user("The parent's"),
        used(7),
        (
            "response_item",
            json!({"type": "agent_message", "content": [{"text": "Its own"}]}),
        ),
        used(2),
    ];
    let path = write(home.path(), THREAD, &lines, Some(0));
    let session = codex::read(&path).unwrap();
    assert_eq!(session.title.as_deref(), Some("Its own"));
    assert_eq!(session.messages[0].author, Some(tracestore::Author::Agent));
    assert_eq!((session.messages.len(), session.usage.input), (1, 2));
    let paths = [path];
    let infos = codex::thread_infos(&paths, None, None);
    assert_eq!(infos[0].title.as_deref(), Some("Its own"));
    let rows = codex::usage(&paths, "2026-12-01T00:00:00Z".parse().unwrap());
    assert_eq!(rows[0].usage.input, 2);
}

#[test]
fn outputs_without_a_call_are_prompts_or_notices() {
    let said = |namespace: &str, text: &str| {
        let output = json!({"type": "function_call_output", "namespace": namespace,
            "name": "x", "output": text});
        ("response_item", output)
    };
    let lines = [
        meta(THREAD),
        started("a"),
        said("agent", "Agent name: /root"),
        said("codex_app", "From another thread"),
    ];
    assert_eq!(shown(&read(&lines)), [("a-user", "From another thread")]);
    let home = tempfile::tempdir().unwrap();
    let path = write(home.path(), THREAD, &lines, None);
    // Packed after it was listed
    let packed = zstd::encode_all(&*std::fs::read(&path).unwrap(), 3).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::write(path.with_extension("jsonl.zst"), packed).unwrap();
    let infos = codex::thread_infos(&[path], None, None);
    assert_eq!(infos[0].title.as_deref(), Some("From another thread"));
}
