use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Value, json};
use tracestore::{Content, MessageFilter, Part, Role, Session, zed};

fn database(dir: &Path, threads: &[(&str, Value)]) -> PathBuf {
    let path = dir.join("threads.db");
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE threads (id TEXT PRIMARY KEY, summary TEXT NOT NULL,
             updated_at TEXT NOT NULL, data_type TEXT NOT NULL, data BLOB NOT NULL)",
        )
        .unwrap();
    for (at, (id, document)) in threads.iter().enumerate() {
        let text = document
            .as_str()
            .map_or_else(|| document.to_string(), str::to_owned);
        let (kind, data) = if at % 2 == 0 {
            ("zstd", zstd::encode_all(text.as_bytes(), 3).unwrap())
        } else {
            ("json", text.into_bytes())
        };
        let updated = format!("2026-12-0{}T10:00:00.123456789Z", at + 1);
        connection
            .execute(
                "INSERT INTO threads VALUES (?, ?, ?, ?, ?)",
                (id, format!("Title {id}"), updated, kind, data),
            )
            .unwrap();
    }
    path
}

fn thread(messages: Value) -> Value {
    json!({"title": "T", "version": "0.3.0", "updated_at": "2026-12-01T10:00:00Z",
        "model": {"provider": "anthropic", "model": "opus"},
        "cumulative_token_usage": {"input_tokens": 5, "output_tokens": 7},
        "messages": messages})
}

fn read(messages: Value) -> Session {
    let dir = tempfile::tempdir().unwrap();
    let db = database(dir.path(), &[("t", thread(messages))]);
    zed::read(&db, "t").unwrap().unwrap()
}

#[test]
fn nested_messages() {
    let session = read(json!([
        {"User": {"id": "u", "content": [
            {"Text": "look"},
            {"Mention": {"uri": {"File": {"abs_path": "/a.py"}}, "content": "code"}},
            {"Mention": {"uri": "PastedImage", "content": "p"}},
            {"Image": {"source": "R0lGODlh", "size": null}},
        ]}},
        "Resume",
        {"Agent": {"content": [
            {"Thinking": {"text": "hm", "signature": null}},
            {"RedactedThinking": "x"},
            {"ToolUse": {"id": "c1", "name": "grep", "raw_input": "", "input": {"q": 1}}},
        ], "tool_results": {
            "c1": {"tool_use_id": "c1", "tool_name": "grep", "is_error": true,
                "content": [{"Text": "a"}, {"Text": "b"}], "output": {"results": []}},
            "c2": {"tool_use_id": "c2", "tool_name": "ls", "content": null, "output": "raw"},
            "c3": {"tool_use_id": "c3", "tool_name": "ls", "content": {"Text": "one"}},
        }}},
        {"Compaction": {"Summary": "so far"}},
        {"Compaction": {"ProviderNative": {"provider": "openai", "items": []}}},
        {"Hologram": {}},
    ]));
    let ids: Vec<_> = session.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["u", "t_2", "t_3"]);
    assert_eq!(session.skipped, 1);
    let user = &session.messages[0];
    assert_eq!(
        user.text,
        "look\n[File: /a.py]\ncode\n[Pasted Image]\np\n[image]"
    );
    let Part::Content(items) = &user.parts[0] else {
        panic!()
    };
    let gif = Content::Binary {
        media_type: "image/gif".into(),
        data: b"GIF89a".to_vec(),
    };
    assert_eq!(items[3], gif);
    let agent = &session.messages[1];
    assert_eq!(agent.model.as_deref(), Some("anthropic:opus"));
    assert_eq!(
        agent.text,
        "<thinking>\nhm\n</thinking>\n<redacted_thinking/>\n[Tool: grep]"
    );
    let results: Vec<_> = agent
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::ToolResult {
                content, is_error, ..
            } => Some((content.clone(), *is_error)),
            _ => None,
        })
        .collect();
    let text = |text: &str| vec![Content::Text(text.into())];
    assert_eq!(
        results,
        [
            (text("ab"), true),
            (text("raw"), false),
            (text("one"), false)
        ]
    );
    assert_eq!(session.messages[2].role, Role::User);
    assert_eq!(
        session.messages[2].author,
        Some(tracestore::Author::Program)
    );
    assert_eq!(
        session.messages[2].text,
        format!("{}so far", zed::COMPACTION_PREAMBLE)
    );
}

#[test]
fn flat_messages() {
    let session = read(json!([
        {"id": 0, "role": "user", "segments": [{"type": "text", "text": "hi"}]},
        {"id": 1, "role": "assistant", "segments": [], "tool_uses":
            [{"id": "c", "name": "ls", "input": {}}]},
        {"id": 2, "role": "user", "segments": [], "tool_results":
            [{"tool_use_id": "c", "is_error": false, "content": {"text": "files"}}]},
        {"id": 3, "role": "user", "segments": []},
    ]));
    assert_eq!(session.messages.len(), 3);
    assert_eq!(session.messages[1].text, "[Tool: ls]");
    let expected = Part::ToolResult {
        call_id: "c".into(),
        name: "ls".into(),
        content: vec![Content::Text("files".into())],
        is_error: false,
    };
    assert_eq!(session.messages[2].parts, [expected]);
}

#[test]
fn a_broken_thread_doesnt_hide_others() {
    let dir = tempfile::tempdir().unwrap();
    let hello = || thread(json!([{"User": {"id": "u", "content": [{"Text": "Hello"}]}}]));
    let db = database(
        dir.path(),
        &[("a", hello()), ("b", json!("{broken")), ("c", hello())],
    );
    let list = zed::threads(&db, None, None).unwrap();
    let ids: Vec<_> = list.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["c", "b", "a"]); // the last updated first
    assert_eq!(
        (list[0].title.as_str(), list[0].created_at),
        ("Title c", None)
    );
    let batch = zed::read_many(&db, &ids, &MessageFilter::default()).unwrap();
    assert_eq!(
        batch
            .sessions
            .iter()
            .map(|s| s.key.as_str())
            .collect::<Vec<_>>(),
        ["c", "a"]
    );
    assert_eq!(batch.errors[0].session, "b");
    assert!(zed::read(&db, "b").is_err());
    let filter = MessageFilter {
        mentions: Some("HELLO".into()),
        ..MessageFilter::default()
    };
    assert_eq!(
        zed::read_many(&db, &["a"], &filter).unwrap().sessions.len(),
        1
    );

    let since = Some("2026-12-03T00:00:00Z".parse().unwrap());
    assert_eq!(zed::threads(&db, since, None).unwrap().len(), 1);
    let usage = zed::usage(&db, None).unwrap();
    assert_eq!(usage.len(), 2);
    assert_eq!((usage[0].message_count, usage[0].usage.output), (1, 7));
    assert_eq!(
        zed::find_message(&db, "u", Some("a")).unwrap().unwrap().0,
        "a"
    );
    assert_eq!(zed::find_message(&db, "u", None).unwrap().unwrap().0, "c");
    assert_eq!(zed::find_message(&db, "nope", None).unwrap(), None);
}

#[test]
fn columns_of_another_type_dont_hide_a_thread() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("threads.db");
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch("CREATE TABLE threads (id, summary, updated_at, data_type, data)")
        .unwrap();
    let document = thread(json!([{"User": {"id": "u", "content": [{"Text": "Hello"}]}}]));
    connection
        .execute(
            "INSERT INTO threads VALUES ('text', NULL, 5, 'json', ?), ('empty', 'E', NULL, NULL, NULL)",
            [document.to_string()], // text, not a blob
        )
        .unwrap();
    let threads = zed::threads(&path, None, None).unwrap();
    assert_eq!(threads.len(), 2);
    let ids: Vec<_> = threads.iter().map(|t| t.id.as_str()).collect();
    let batch = zed::read_many(&path, &ids, &MessageFilter::default()).unwrap();
    assert_eq!(
        batch
            .sessions
            .iter()
            .map(|s| s.key.as_str())
            .collect::<Vec<_>>(),
        ["text"]
    );
    assert_eq!(batch.errors[0].session, "empty");
}

#[test]
fn no_database_has_no_threads() {
    let missing = Path::new("/nonexistent/threads.db");
    assert!(zed::threads(missing, None, None).unwrap().is_empty());
    assert_eq!(zed::read(missing, "t").unwrap(), None);
}
