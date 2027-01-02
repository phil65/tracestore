use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Value, json};
use tracestore::{Content, MessageFilter, Part, Role, Session, Usage, opencode};

const HASH: &str = "8f434346648f6b96df89dda901c5176b10a6d83961dd3c1ac88b59b2dc327aa4";
const GONE: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const START: i64 = 1_796_119_200_000; // 2026-12-01T10:00:00Z

fn database(dir: &Path) -> (PathBuf, Connection) {
    let path = dir.join("opencode.db");
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, title TEXT, directory TEXT NOT NULL,
               parent_id TEXT, fork_session_id TEXT, model TEXT, revert TEXT,
               time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, time_archived INTEGER,
               cost REAL NOT NULL DEFAULT 0, tokens_input INTEGER NOT NULL DEFAULT 0,
               tokens_output INTEGER NOT NULL DEFAULT 0,
               tokens_reasoning INTEGER NOT NULL DEFAULT 0,
               tokens_cache_read INTEGER NOT NULL DEFAULT 0,
               tokens_cache_write INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
               type TEXT NOT NULL, seq INTEGER NOT NULL, time_created INTEGER NOT NULL,
               data TEXT NOT NULL);",
        )
        .unwrap();
    (path, connection)
}

fn add_session(connection: &Connection, id: &str, created: i64) {
    connection
        .execute(
            "INSERT INTO session_v2 (id, title, directory, model, time_created, time_updated, cost,
             tokens_input, tokens_output, tokens_reasoning)
             VALUES (?1, 'T', '/work', '{\"id\":\"opus\",\"providerID\":\"anthropic\"}', ?2, ?2, 0.5, 7, 2, 3)",
            (id, created),
        )
        .unwrap();
}

fn add(connection: &Connection, session: &str, messages: &[(&str, &str, Value)]) {
    for (at, (id, kind, data)) in messages.iter().enumerate() {
        let data = data
            .as_str()
            .map_or_else(|| data.to_string(), str::to_owned);
        let at = i64::try_from(at).unwrap();
        connection
            .execute(
                "INSERT INTO session_message VALUES (?, ?, ?, ?, ?, ?)",
                (id, session, kind, at, START + at * 1000, data),
            )
            .unwrap();
    }
}

fn shown(session: &Session) -> Vec<(&str, &str)> {
    let messages = session.messages.iter();
    messages.map(|m| (m.id.as_str(), m.text.as_str())).collect()
}

fn answer(content: &Value) -> Value {
    json!({"model": {"id": "opus", "providerID": "anthropic"}, "content": content, "finish": "stop",
        "tokens": {"input": 1, "output": 2, "reasoning": 3, "cache": {"read": 4, "write": 5}}})
}

#[test]
fn messages_of_all_kinds() {
    let dir = tempfile::tempdir().unwrap();
    let (db, connection) = database(dir.path());
    add_session(&connection, "s", START);
    std::fs::create_dir(dir.path().join("blobs")).unwrap();
    std::fs::write(dir.path().join("blobs").join(HASH), b"stored").unwrap();
    let media = |hash: &str| format!("media:{hash}");
    let tool = json!([
        {"type": "reasoning", "text": "Hm"},
        {"type": "text", "text": "Doing"},
        {"type": "tool", "id": "c1", "name": "read", "state": {"status": "completed",
            "input": {"path": "/a"}, "content": [{"type": "text", "text": "x"},
                {"type": "file", "uri": media(HASH), "mime": "image/png"},
                {"type": "file", "uri": media(GONE), "mime": "image/png", "name": "b.png"},
                {"type": "file", "uri": "data:text/plain;base64,aGk=", "mime": "text/plain"}]}},
        {"type": "tool", "id": "c2", "name": "bash", "state": {"status": "error",
            "input": {}, "error": {"type": "x", "message": "denied"}}},
        {"type": "tool", "id": "c3", "name": "bash", "state": {"status": "streaming", "input": "{\"a"}},
    ]);
    add(
        &connection,
        "s",
        &[
            ("m0", "model-switched", json!({"model": {}})),
            (
                "m1",
                "user",
                json!({"text": "Look", "files": [
            {"data": "aGk=", "mime": "text/plain", "name": "a.txt"}, {"uri": media(HASH), "mime": "image/png"}]}),
            ),
            ("m2", "assistant", answer(&tool)),
            ("m3", "synthetic", json!({"text": "For the model"})),
            (
                "m4",
                "shell",
                json!({"command": "ls", "output": {"output": "a\nb"}}),
            ),
            (
                "m5",
                "shell",
                json!({"command": "sleep 9", "metadata": {"background": true}}),
            ),
            ("m6", "skill", json!({"name": "review", "text": "Long"})),
            (
                "m7",
                "compaction",
                json!({"status": "completed", "summary": "So far"}),
            ),
            ("m8", "compaction", json!({"status": "failed", "error": {}})),
            ("m9", "user", json!("{broken")),
            ("m10", "user", json!({"text": "And?"})),
            (
                "m11",
                "assistant",
                json!({"content": [], "error": {"type": "x", "message": "y"}}),
            ),
            ("m12", "idle", json!({"outcome": "failed"})),
        ],
    );
    let session = opencode::read(&db, "s").unwrap().unwrap();
    assert_eq!(
        shown(&session),
        [
            ("m1", "Look\n[a.txt]\n[file]"),
            ("m2", "<thinking>\nHm\n</thinking>\nDoing"),
            ("m4", "$ ls\na\nb"),
            ("m6", "/review"),
            ("m7", "So far"),
            ("m10", "And?"),
            ("m11", ""),
        ]
    );
    assert_eq!(session.skipped, 1);
    assert_eq!(
        session.usage,
        Usage {
            input: 7,
            output: 5,
            ..Usage::default()
        }
    );
    let binary = |media_type: &str, data: &[u8]| Content::Binary {
        media_type: media_type.to_owned(),
        data: data.to_vec(),
    };
    let text = |text: &str| Content::Text(text.to_owned());
    let files = vec![
        text("Look"),
        binary("text/plain", b"hi"),
        binary("image/png", b"stored"),
    ];
    assert_eq!(session.messages[0].parts, [Part::Content(files)]);
    assert_eq!(session.messages[0].author, None);
    assert_eq!(
        session.messages[4].author,
        Some(tracestore::Author::Program)
    );
    let answer = &session.messages[1];
    assert_eq!(answer.role, Role::Assistant);
    assert_eq!(answer.model.as_deref(), Some("anthropic:opus"));
    assert_eq!(answer.stop_reason.as_deref(), Some("stop"));
    let used = Usage {
        input: 1,
        output: 5,
        cache_read: 4,
        cache_write: 5,
    };
    assert_eq!(answer.usage, used);
    assert_eq!(session.messages[6].stop_reason.as_deref(), Some("error"));
    let call = |id: &str, name: &str, args: &str| Part::ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        args: args.to_owned(),
    };
    let result = |id: &str, name: &str, content: Vec<Content>, is_error| Part::ToolResult {
        call_id: id.to_owned(),
        name: name.to_owned(),
        content,
        is_error,
    };
    let returned = vec![
        text("x"),
        binary("image/png", b"stored"),
        text("[media unavailable: b.png (image/png)]"),
        binary("text/plain", b"hi"),
    ];
    assert_eq!(
        answer.parts[2..],
        [
            call("c1", "read", "{\"path\":\"/a\"}"),
            result("c1", "read", returned, false),
            call("c2", "bash", "{}"),
            result("c2", "bash", vec![text("denied")], true),
            call("c3", "bash", "{}"),
        ]
    );
}

#[test]
fn reverted_messages_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let (db, connection) = database(dir.path());
    add_session(&connection, "s", START);
    let say = |text: &str| json!({"text": text});
    add(
        &connection,
        "s",
        &[
            ("a", "user", say("1")),
            ("b", "user", say("2")),
            ("c", "user", say("3")),
        ],
    );
    let revert = |message: &str| {
        let revert = json!({"messageID": message}).to_string();
        connection
            .execute("UPDATE session_v2 SET revert = ?", [revert])
            .unwrap();
        opencode::read(&db, "s").unwrap().unwrap().messages.len()
    };
    assert_eq!(revert("b"), 1);
    assert_eq!(revert("gone"), 3);
}

#[test]
fn parts_in_their_own_table() {
    let dir = tempfile::tempdir().unwrap();
    let (db, connection) = database(dir.path());
    connection
        .execute_batch(
            "CREATE TABLE session_part (message_id TEXT, session_id TEXT, ordinal INTEGER, type TEXT,
               data TEXT, PRIMARY KEY (message_id, ordinal));
             CREATE TABLE blob (hash TEXT PRIMARY KEY, data BLOB);",
        )
        .unwrap();
    add_session(&connection, "s", START);
    let inline = json!([{"type": "text", "text": "last"}]);
    add(&connection, "s", &[("a", "assistant", answer(&inline))]);
    let file = json!({"id": "c", "name": "shot", "state": {"status": "completed", "input": {},
        "content": [{"type": "file", "uri": format!("media:{HASH}"), "mime": "image/png"}]}});
    for (ordinal, kind, data) in [(1, "tool", file), (0, "text", json!({"text": "first"}))] {
        connection
            .execute(
                "INSERT INTO session_part VALUES ('a', 's', ?, ?, ?)",
                (ordinal, kind, data.to_string()),
            )
            .unwrap();
    }
    connection
        .execute("INSERT INTO blob VALUES (?, ?)", (HASH, b"old".to_vec()))
        .unwrap();
    let session = opencode::read(&db, "s").unwrap().unwrap();
    assert_eq!(shown(&session), [("a", "first\nlast")]);
    assert!(
        matches!(&session.messages[0].parts[2], Part::ToolResult { content, .. }
        if matches!(&content[..], [Content::Binary { data, .. }] if data == b"old"))
    );
}

#[test]
fn lists_finds_and_counts() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("none.db");
    assert_eq!(opencode::sessions(&missing, None, None).unwrap(), []);
    assert_eq!(opencode::read(&missing, "s").unwrap(), None);

    let (db, connection) = database(dir.path());
    add_session(&connection, "old", START);
    add_session(&connection, "fork", START + 60_000);
    connection
        .execute(
            "UPDATE session_v2 SET fork_session_id = 'old' WHERE id = 'fork'",
            [],
        )
        .unwrap();
    let content = json!([{"type": "text", "text": "Needle"}]);
    add(&connection, "old", &[("a", "assistant", answer(&content))]);
    add(
        &connection,
        "fork",
        &[
            ("b", "assistant", answer(&content)),
            ("c", "user", json!({"text": "x"})),
        ],
    );

    let infos = opencode::sessions(&db, None, Some(5)).unwrap();
    let ids: Vec<&str> = infos.iter().map(|info| info.id.as_str()).collect();
    assert_eq!(ids, ["fork", "old"]);
    assert_eq!(infos[0].forked_from.as_deref(), Some("old"));
    assert_eq!(infos[1].model.as_deref(), Some("anthropic:opus"));
    assert_eq!(
        (infos[1].usage.output, infos[1].cwd.as_deref()),
        (5, Some("/work"))
    );
    let since = infos[0].updated_at;
    assert_eq!(opencode::sessions(&db, since, None).unwrap().len(), 1);

    let filter = MessageFilter {
        mentions: Some("needle".into()),
        ..MessageFilter::default()
    };
    let batch = opencode::read_many(&db, &["old", "nope", "fork"], &filter).unwrap();
    assert_eq!(batch.sessions.len(), 2);
    let (session, message) = opencode::find_message(&db, "c").unwrap().unwrap();
    assert_eq!((session.as_str(), message.text.as_str()), ("fork", "x"));
    assert_eq!(opencode::find_message(&db, "nope").unwrap(), None);

    // The fork's copy doesn't count
    let rows = opencode::usage(&db, "2026-01-01T00:00:00Z".parse().unwrap()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].hour.as_str(), rows[0].responses),
        ("2026-12-01T10", 1)
    );
}

#[test]
fn another_database_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("other.db");
    let connection = Connection::open(&path).unwrap();
    connection.execute_batch("CREATE TABLE t (x)").unwrap();
    for ids in [&["a"][..], &["a", "b"]] {
        assert!(opencode::read_many(&path, ids, &MessageFilter::default()).is_err());
    }
    assert!(opencode::read(&path, "a").is_err());
}
