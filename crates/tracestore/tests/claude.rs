use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tracestore::sessions::{self, Filter};
use tracestore::{
    Agent, Author, Content, MessageFilter, Part, Role, Session, Store, UrlKind, claude,
};

fn time(second: u32) -> String {
    format!("2026-12-01T10:{:02}:{:02}.000Z", second / 60, second % 60)
}

fn line(kind: &str, id: &str, parent: Option<&str>, second: u32, content: Value) -> Value {
    let mut message = json!({"role": kind, "content": content});
    if kind == "assistant" {
        message["id"] = json!(format!("msg_{id}"));
        message["type"] = json!("message");
        message["model"] = json!("claude-opus-5-5");
        message["usage"] = json!({"input_tokens": 1, "output_tokens": 2,
            "cache_read_input_tokens": 3, "cache_creation_input_tokens": 4});
    }
    json!({"type": kind, "uuid": id, "parentUuid": parent, "timestamp": time(second),
        "cwd": "/work", "sessionId": "s", "message": message})
}

fn user(id: &str, parent: Option<&str>, second: u32, text: &str) -> Value {
    line("user", id, parent, second, json!(text))
}

fn answer(id: &str, parent: Option<&str>, second: u32, text: &str) -> Value {
    line(
        "assistant",
        id,
        parent,
        second,
        json!([{"type": "text", "text": text}]),
    )
}

fn write(dir: &Path, name: &str, lines: &[Value]) -> PathBuf {
    let path = dir.join(format!("{name}.jsonl"));
    let text: Vec<String> = lines
        .iter()
        .map(|l| l.as_str().map_or_else(|| l.to_string(), str::to_owned))
        .collect();
    fs::write(&path, text.join("\n") + "\n").unwrap();
    path
}

fn read(lines: &[Value]) -> Session {
    let dir = tempfile::tempdir().unwrap();
    claude::read(&write(dir.path(), "s", lines)).unwrap()
}

fn ids(session: &Session) -> Vec<&str> {
    session.messages.iter().map(|m| m.id.as_str()).collect()
}

#[test]
fn who_wrote_a_message() {
    use Author::{Agent, Person, Program};

    let cases = [
        (
            json!({"origin": {"kind": "human"}, "promptSource": "typed"}),
            Some(Person),
        ),
        (
            json!({"origin": {"kind": "human"}, "promptSource": "queued"}),
            Some(Person),
        ),
        (
            json!({"origin": {"kind": "human"}, "promptSource": "sdk"}),
            None,
        ),
        (
            json!({"origin": {"kind": "task-notification"}, "promptSource": "system"}),
            Some(Program),
        ),
        (
            json!({"origin": {"kind": "peer"}, "promptSource": "system", "isMeta": true}),
            Some(Agent),
        ),
        (
            json!({"origin": {"kind": "auto-continuation"}, "promptSource": "system"}),
            Some(Program),
        ),
        (json!({"isMeta": true}), Some(Program)),
        (json!({"isCompactSummary": true}), Some(Program)),
        (json!({"origin": {"kind": "human"}}), None),
        (
            json!({"origin": false, "promptSource": "typed", "isCompactSummary": 1}),
            None,
        ),
        (json!({"origin": {"kind": []}, "promptSource": {}}), None),
        (json!({}), None),
    ];
    let mut lines = Vec::new();
    let mut parent = None;
    for (at, (fields, _)) in cases.iter().enumerate() {
        let id = at.to_string();
        let mut line = user(
            &id,
            parent.as_deref(),
            0,
            "<command-name>/test</command-name>",
        );
        line.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        lines.push(line);
        parent = Some(id);
    }
    lines.push(answer("a", parent.as_deref(), 1, "reply"));
    let session = read(&lines);
    assert_eq!(session.messages.len(), lines.len());
    for (message, (_, expected)) in session.messages.iter().zip(cases) {
        assert_eq!(message.role, Role::User);
        assert_eq!(message.author, expected);
        assert_eq!(json!(message).get("author").is_some(), expected.is_some());
    }
    assert_eq!(session.messages.last().unwrap().author, Some(Agent));
}

#[test]
fn leaves_out_what_was_rewound() {
    let session = read(&[
        user("u1", None, 0, "one"),
        answer("a1", Some("u1"), 1, "first"),
        user("u2", Some("a1"), 2, "rewound"),
        answer("a2", Some("u2"), 3, "gone"),
        user("u3", Some("a1"), 4, "instead"),
    ]);
    assert_eq!(ids(&session), ["u1", "a1", "u3"]);
    assert_eq!(session.usage.output, 4); // it was used all the same
    assert_eq!(session.title.as_deref(), Some("one"));
}

#[test]
fn follows_links_through_other_lines() {
    let attachment = |id: &str, parent: &str| json!({"type": "attachment", "uuid": id, "parentUuid": parent, "timestamp": time(1)});
    let session = read(&[
        user("u1", None, 0, "one"),
        attachment("x1", "u1"),
        attachment("x2", "x1"),
        answer("a1", Some("x2"), 2, "first"),
    ]);
    assert_eq!(ids(&session), ["u1", "a1"]);
}

#[test]
fn all_messages_if_the_thread_is_broken() {
    let session = read(&[
        user("u1", None, 0, "one"),
        answer("a1", Some("lost"), 1, "first"),
    ]);
    assert_eq!(ids(&session), ["u1", "a1"]);
}

#[test]
fn links_in_a_circle_end() {
    let session = read(&[
        user("u1", Some("a1"), 0, "one"),
        answer("a1", Some("u1"), 1, "first"),
        json!({"type": "attachment", "uuid": "x", "parentUuid": "y"}),
        json!({"type": "attachment", "uuid": "y", "parentUuid": "x"}),
        user("u2", Some("x"), 2, "two"),
    ]);
    assert_eq!(session.messages.len(), 3);
}

#[test]
fn starts_at_a_compaction_with_the_messages_it_kept() {
    let session = read(&[
        user("u1", None, 0, "old"),
        answer("a1", Some("u1"), 1, "kept"),
        json!({"type": "system", "subtype": "compact_boundary", "uuid": "b", "parentUuid": null,
            "timestamp": time(2), "compactMetadata":
                {"preservedMessages": {"anchorUuid": "sum", "uuids": ["a1"]}}}),
        user("sum", Some("b"), 3, "summary"),
        user("u2", Some("sum"), 4, "next"),
    ]);
    assert_eq!(ids(&session), ["sum", "a1", "u2"]);
}

#[test]
fn sessions_follow_compactions_but_claude_reads_the_current_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store {
        agent: Agent::Claude,
        path: dir.path().to_owned(),
    };
    let stores = &[store];
    let project = dir.path().join("projects").join("work");
    fs::create_dir_all(&project).unwrap();
    let boundary = |id, parent, anchor, kept| {
        json!({"type": "system", "subtype": "compact_boundary", "uuid": id,
            "parentUuid": null, "logicalParentUuid": parent, "entrypoint": "cli",
            "compactMetadata": {"preservedMessages": {"anchorUuid": anchor, "uuids": kept}}})
    };
    let path = write(
        &project,
        "s",
        &[
            user("u1", None, 0, "First prompt"),
            user("gone", Some("u1"), 1, "rewound"),
            user("u2", Some("u1"), 2, "An early needle"),
            answer("a1", Some("u2"), 3, "kept"),
            json!({"type": "attachment", "uuid": "x", "parentUuid": "a1"}),
            boundary("b1", "x", "s1", json!(["a1"])),
            user("s1", Some("b1"), 4, "first summary"),
            answer("bad", Some("s1"), 5, "withdrawn"),
            json!({"type": "system", "uuid": "r", "parentUuid": "bad",
            "subtype": "model_refusal_fallback", "retractedMessageUuids": ["bad"]}),
            answer("a2", Some("r"), 6, "second answer"),
            boundary("b2", "a2", "s2", json!(["a1", "a2"])),
            user("s2", Some("b2"), 7, "second summary"),
            user("u3", Some("s2"), 8, "last"),
        ],
    );
    let current = claude::read(&path).unwrap();
    assert_eq!(ids(&current), ["s2", "a1", "a2", "u3"]);
    let batch = claude::read_many(&[path], &MessageFilter::default());
    assert_eq!(batch.sessions, [current]);

    let listed = sessions::find(stores, &Filter::default());
    let session = &listed.results[0];
    assert_eq!(session.message_count, Some(7));
    assert_eq!(session.title.as_deref(), Some("First prompt"));
    let whole = sessions::read(session).unwrap();
    assert_eq!(whole.title, session.title);
    assert_eq!(ids(&whole), ["u1", "u2", "a1", "s1", "a2", "s2", "u3"]);
    let filter = Filter {
        text: Some("needle".into()),
        ..Filter::default()
    };
    let found = sessions::find(stores, &filter);
    let hit = &found.results[0];
    assert_eq!(hit.message_count, session.message_count);
    assert_eq!(hit.matches[0].message_id, "u2");
    assert_eq!(hit.matches[0].excerpt, "An early needle");
    #[cfg(feature = "jq")]
    {
        let jq = tracestore::Jq::new("[.messages[].id]").unwrap();
        let result = sessions::query(stores, &jq, &filter, &tracestore::Limits::default());
        assert_eq!(&result.results[0].session, hit);
        assert_eq!(
            result.results[0].values[0].get(),
            json!(ids(&whole)).to_string()
        );
    }
    // Both sides of the compaction, even the withdrawn answer, used tokens.
    let usage = sessions::usage(stores, time(0).parse().unwrap());
    assert_eq!(usage.results[0].responses, 3);
    assert_eq!(usage.results[0].usage, whole.usage);
}

#[test]
fn a_broken_logical_link_keeps_the_current_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("projects").join("work");
    fs::create_dir_all(&project).unwrap();
    let stores = &[Store {
        agent: Agent::Claude,
        path: dir.path().to_owned(),
    }];
    for parent in [Value::Null, json!("missing"), json!("a1"), json!("sum")] {
        let path = write(
            &project,
            "s",
            &[
                user("u1", None, 0, "old"),
                answer("a1", Some("lost"), 1, "kept"),
                json!({"type": "system", "subtype": "compact_boundary", "uuid": "b",
                "parentUuid": null, "logicalParentUuid": parent, "compactMetadata":
                {"preservedMessages": {"anchorUuid": "sum", "uuids": ["a1"]}}}),
                user("sum", Some("b"), 2, "summary"),
                user("u2", Some("sum"), 3, "new"),
            ],
        );
        let found = sessions::find(stores, &Filter::default());
        assert_eq!(found.results[0].message_count, Some(3));
        assert_eq!(
            sessions::read(&found.results[0]).unwrap(),
            claude::read(&path).unwrap()
        );
    }
}

#[test]
fn a_broken_link_loses_only_what_is_before_the_compaction_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("projects").join("work");
    fs::create_dir_all(&project).unwrap();
    let stores = &[Store {
        agent: Agent::Claude,
        path: dir.path().to_owned(),
    }];
    let boundary = |id, parent| {
        json!({"type": "system", "subtype": "compact_boundary", "uuid": id,
            "parentUuid": null, "logicalParentUuid": parent})
    };
    // Missing, and a circle
    for parent in ["missing", "u2"] {
        write(
            &project,
            "s",
            &[
                user("u1", None, 0, "old"),
                boundary("b1", parent),
                user("s1", Some("b1"), 1, "first summary"),
                user("u2", Some("s1"), 2, "between"),
                boundary("b2", "u2"),
                user("s2", Some("b2"), 3, "second summary"),
                user("u3", Some("s2"), 4, "new"),
            ],
        );
        let found = sessions::find(stores, &Filter::default());
        let whole = sessions::read(&found.results[0]).unwrap();
        assert_eq!(ids(&whole), ["s1", "u2", "s2", "u3"], "{parent}");
    }
}

#[test]
fn starts_over_where_agentpool_did() {
    let session = read(&[
        user("u1", None, 0, "old"),
        json!({"type": "system", "subtype": "compact_boundary", "uuid": "b", "parentUuid": null,
            "entrypoint": "agentpool", "timestamp": time(1)}),
    ]);
    assert!(session.messages.is_empty());
}

#[test]
fn puts_parallel_calls_and_their_results_back() {
    let call = |id: &str, parent: &str, second: u32| {
        let block = json!([{"type": "tool_use", "id": format!("c-{id}"), "name": "Read",
            "input": {"n": 1.0}}]);
        let mut line = line("assistant", id, Some(parent), second, block);
        line["message"]["id"] = json!("msg_same");
        line
    };
    let result = |id: &str, call: &str, second: u32| {
        let block = json!([{"type": "tool_result", "tool_use_id": format!("c-{call}"),
            "content": [{"type": "text", "text": "ok"}], "is_error": call == "a2"}]);
        line("user", id, Some(call), second, block)
    };
    let session = read(&[
        user("u1", None, 0, "read both"),
        call("a1", "u1", 1),
        call("a2", "a1", 2),
        result("r1", "a1", 3),
        result("r2", "a2", 4),
        answer("a3", Some("r2"), 5, "done"),
    ]);
    assert_eq!(ids(&session), ["u1", "a1", "a2", "r1", "r2", "a3"]);
    // The usage of a response is repeated on each of its lines
    assert_eq!(session.usage.output, 4);
    let Part::ToolCall { args, .. } = &session.messages[1].parts[0] else {
        panic!()
    };
    assert_eq!(args, r#"{"n":1.0}"#);
    let Part::ToolResult { name, is_error, .. } = &session.messages[4].parts[0] else {
        panic!()
    };
    assert_eq!((name.as_str(), *is_error), ("Read", true));
}

#[test]
fn reads_files_and_odd_blocks() {
    let session = read(&[line(
        "user",
        "u1",
        None,
        0,
        json!([
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "aGk="}},
            {"type": "image", "source": {"type": "url", "url": "https://x/y.png"}},
            {"type": "document", "title": "Spec", "source": {"type": "file", "file_id": "f1"}},
            {"type": "document", "source": {"type": "text", "data": "notes"}},
            {"type": "hologram", "data": {"a": [1]}},
            "no block",
            {"type": "text", "text": 5},
            {"type": "text", "text": "hi"},
        ]),
    )]);
    let binary = Content::Binary {
        media_type: "image/png".into(),
        data: b"hi".to_vec(),
    };
    let expected = vec![
        Part::Content(vec![binary]),
        Part::Content(vec![Content::Url {
            kind: UrlKind::Image,
            url: "https://x/y.png".into(),
            media_type: None,
        }]),
        Part::Content(vec![Content::FileRef {
            id: "f1".into(),
            name: Some("Spec".into()),
        }]),
        Part::Content(vec![Content::Text("notes".into())]),
        Part::Text("hi".into()),
    ];
    assert_eq!(session.messages[0].parts, expected);
}

#[test]
fn broken_lines_dont_hide_others() {
    let half_an_emoji = r#"{"type":"user","uuid":"u2","parentUuid":"u1","timestamp":"2026-12-01T10:00:01Z","message":{"role":"user","content":"cut \ud83d"}}"#;
    let session = read(&[
        user("u1", None, 0, "one"),
        json!(half_an_emoji),
        json!(r#"{"type":"assistant","uuid":"a1","message":{"content"#),
        user("u3", Some("u2"), 3, "three"),
    ]);
    assert_eq!(ids(&session), ["u1", "u2", "u3"]);
    assert_eq!(session.messages[1].text, "cut \u{fffd}");
    assert_eq!(session.skipped, 1);
}

#[test]
fn filters() {
    let dir = tempfile::tempdir().unwrap();
    let paths = [
        write(
            dir.path(),
            "a",
            &[
                user("u1", None, 0, "An Error"),
                answer("a1", Some("u1"), 9, "ok"),
            ],
        ),
        write(dir.path(), "b", &[user("u2", None, 5, "fine")]),
        dir.path().join("missing.jsonl"),
    ];
    let read = |filter: MessageFilter| {
        let batch = claude::read_many(&paths, &filter);
        assert_eq!(batch.errors.len(), 1);
        batch
            .sessions
            .iter()
            .flat_map(ids)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let none = MessageFilter::default;
    assert_eq!(read(none()), ["u1", "a1", "u2"]);
    assert_eq!(
        read(MessageFilter {
            mentions: Some("error".into()),
            ..none()
        }),
        ["u1", "a1"]
    );
    assert_eq!(
        read(MessageFilter {
            contains: Some("Error".into()),
            ..none()
        }),
        ["u1"]
    );
    assert_eq!(
        read(MessageFilter {
            contains: Some("error".into()),
            ..none()
        }),
        [""; 0]
    );
    assert_eq!(
        read(MessageFilter {
            role: Some(Role::Assistant),
            ..none()
        }),
        ["a1"]
    );
    let at = |second| Some(time(second).parse().unwrap());
    assert_eq!(
        read(MessageFilter {
            since: at(5),
            ..none()
        }),
        ["a1", "u2"]
    );
    assert_eq!(
        read(MessageFilter {
            until: at(5),
            ..none()
        }),
        ["u1", "u2"]
    );
}

#[test]
fn lists_the_last_active_first() {
    let dir = tempfile::tempdir().unwrap();
    let mut elsewhere = user("u3", None, 3, "elsewhere");
    elsewhere["cwd"] = json!("/other");
    // A last line longer than what is read at once, and one after it that is no message
    let long = "x".repeat(200_000);
    let paths = [
        write(
            dir.path(),
            "old",
            &[
                user("u1", None, 0, "old"),
                answer("a1", Some("u1"), 1, "ok"),
            ],
        ),
        write(
            dir.path(),
            "new",
            &[
                json!({"type": "mode", "cwd": "/no", "timestamp": time(0)}),
                user("u2", None, 2, "new"),
                answer("a2", Some("u2"), 90, &long),
                json!({"type": "last-prompt", "timestamp": time(99)}),
            ],
        ),
        write(dir.path(), "other", &[elsewhere]),
        write(dir.path(), "empty", &[json!({"type": "mode"})]),
    ];
    let list = |cwd, limit| {
        let infos = claude::session_infos(&paths, cwd, limit).unwrap();
        infos
            .iter()
            .map(|i| {
                (
                    i.path.file_stem().unwrap().to_string_lossy().into_owned(),
                    i.message_count,
                )
            })
            .collect::<Vec<_>>()
    };
    let row = |name: &str, count| (name.to_owned(), count);
    assert_eq!(
        list(None, None),
        [row("new", 2), row("other", 1), row("old", 2)]
    );
    assert_eq!(list(Some("/work"), Some(1)), [row("new", 2)]);
    assert_eq!(list(Some("/none"), None), []);
    let info = &claude::session_infos(&paths, None, Some(1)).unwrap()[0];
    assert_eq!(info.updated_at, Some(time(90).parse().unwrap()));
    assert_eq!(info.started_at, Some(time(2).parse().unwrap()));
    let starts: Vec<_> = claude::by_start(&paths)
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    assert_eq!(
        starts,
        [paths[2].clone(), paths[1].clone(), paths[0].clone()]
    );
}

#[test]
fn finds_messages_across_transcripts() {
    let dir = tempfile::tempdir().unwrap();
    let paths = [
        write(dir.path(), "fork", &[user("u2", Some("a1"), 5, "go on")]),
        write(
            dir.path(),
            "source",
            &[
                user("u1", None, 0, "one"),
                json!({"type": "attachment", "uuid": "x", "parentUuid": "u1"}),
                answer("a1", Some("x"), 1, "first"),
            ],
        ),
    ];
    let (path, message) = claude::find_message(&paths, "a1").unwrap().unwrap();
    assert_eq!((path, message.text.as_str()), (paths[1].clone(), "first"));
    assert_eq!(claude::find_message(&paths, "x").unwrap(), None);
    assert_eq!(claude::find_message(&paths, "nope").unwrap(), None);
    for start in [None, Some(paths[0].as_path())] {
        let chain = claude::ancestry(&paths, "u2", start).unwrap();
        let ids: Vec<_> = chain.iter().map(|(_, m)| m.id.as_str()).collect();
        assert_eq!(ids, ["u1", "a1", "u2"]);
        assert_eq!(chain[0].0, paths[1]);
    }
}

#[test]
fn usage_counts_a_response_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = answer("a1", None, 0, "a");
    first["message"]["id"] = json!("msg_same");
    let mut last = answer("a2", Some("a1"), 1, "b");
    last["message"]["id"] = json!("msg_same");
    last["message"]["usage"]["output_tokens"] = json!(20);
    let paths = [write(
        dir.path(),
        "s",
        &[first, last, answer("a3", Some("a2"), 2, "c")],
    )];
    let rows = claude::usage(&paths, "2026-01-01T00:00:00Z".parse().unwrap()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].hour.as_str(), rows[0].responses),
        ("2026-12-01T10", 2)
    );
    assert_eq!((rows[0].usage.output, rows[0].usage.cache_read), (22, 6));
    assert_eq!(
        claude::usage(&paths, "2027-01-01T00:00:00Z".parse().unwrap()).unwrap(),
        []
    );
}

#[test]
fn links_lead_through_lines_without_content() {
    let mut empty = answer("a1", Some("u1"), 2, "");
    empty["message"]["content"] = Value::Null;
    let session = read(&[
        user("u1", None, 0, "one"),
        user("rewound", Some("u1"), 1, "gone"),
        empty,
        json!({"type": "system", "subtype": "turn_duration", "timestamp": time(3)}),
        user("u2", Some("a1"), 4, "two"),
    ]);
    assert_eq!(ids(&session), ["u1", "u2"]);
}

#[test]
fn all_messages_if_one_has_no_id() {
    let mut nameless = user("x", Some("u1"), 1, "who?");
    nameless.as_object_mut().unwrap().remove("uuid");
    let session = read(&[
        user("u1", None, 0, "one"),
        nameless,
        user("u2", Some("u1"), 2, "two"),
    ]);
    assert_eq!(session.messages.len(), 3);
}

#[test]
fn finds_results_that_follow_another_or_come_with_text() {
    let call = |id: &str, parent: &str, second| {
        let content = json!([{"type": "tool_use", "id": format!("call_{id}"), "name": "ls",
            "input": {}}]);
        let mut line = line("assistant", id, Some(parent), second, content);
        line["message"]["id"] = json!("same");
        line
    };
    let result = |id: &str, parent: &str, second, call: &str, more: Option<&str>| {
        let mut content =
            vec![json!({"type": "tool_result", "tool_use_id": call, "content": "ok"})];
        content.extend(more.map(|text| json!({"type": "text", "text": text})));
        line("user", id, Some(parent), second, Value::Array(content))
    };
    let session = read(&[
        user("u", None, 0, "go"),
        call("a1", "u", 1),
        call("a2", "a1", 2),
        call("a3", "a2", 3),
        result("r1", "a1", 4, "call_a1", Some("a reminder")),
        result("r2", "r1", 5, "call_a2", None),
        result("r3", "a3", 6, "call_a3", None),
        answer("end", Some("r3"), 7, "done"),
    ]);
    assert_eq!(
        ids(&session),
        ["u", "a1", "a2", "a3", "r1", "r2", "r3", "end"]
    );
}

#[test]
fn usage_goes_by_time_not_by_text() {
    let dir = tempfile::tempdir().unwrap();
    let at = |id: &str, time: &str| {
        let mut line = answer(id, None, 0, "x");
        line["timestamp"] = json!(time);
        line
    };
    let paths = [write(
        dir.path(),
        "s",
        &[
            at("early", "2026-12-01T10:00:00.100Z"),
            at("east", "2026-12-01T11:30:00+02:00"),
            at("west", "2026-12-01T06:00:00-05:00"),
            at("odd", "unknown"),
        ],
    )];
    let since = "2026-12-01T10:00:00.500Z".parse().unwrap();
    let rows = claude::usage(&paths, since).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].hour.as_str(), rows[0].responses),
        ("2026-12-01T11", 1)
    );
}

#[test]
fn ids_with_escapes_and_messages_without_times() {
    let dir = tempfile::tempdir().unwrap();
    let mut nameless = user("a\"b\u{e9}", None, 0, "hi");
    nameless["timestamp"] = Value::Null;
    let odd = write(dir.path(), "odd", &[nameless.clone()]);
    let text = fs::read_to_string(&odd)
        .unwrap()
        .replace('\u{e9}', "\\u00e9");
    fs::write(&odd, text).unwrap();
    let paths = [odd];
    let found = claude::find_message(&paths, "a\"b\u{e9}").unwrap().unwrap();
    assert_eq!(found.1.text, "hi");
    assert_eq!(
        claude::ancestry(&paths, "a\"b\u{e9}", None).unwrap().len(),
        1
    );
    let infos = claude::session_infos(&paths, None, None).unwrap();
    assert_eq!((infos[0].started_at, infos[0].message_count), (None, 1));

    let mut last = user("u3", Some("u2"), 9, "c");
    last["timestamp"] = json!("invalid");
    let lines = [nameless, user("u2", None, 5, "b"), last];
    let paths = [write(dir.path(), "times", &lines)];
    let info = &claude::session_infos(&paths, None, None).unwrap()[0];
    let session = claude::read(&paths[0]).unwrap();
    let expected = Some(time(5).parse().unwrap());
    assert_eq!((info.started_at, info.updated_at), (expected, expected));
    assert_eq!(
        (session.started_at, session.updated_at),
        (expected, expected)
    );
}
