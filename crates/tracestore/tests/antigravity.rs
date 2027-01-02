use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Value, json};
use tracestore::{Content, MessageFilter, Part, Role, UrlKind, Usage, antigravity};

fn step(at: usize, kind: &str, more: &Value) -> Value {
    let mut step = json!({"step_index": at, "type": kind, "status": "DONE",
        "created_at": format!("2026-12-01T10:00:{at:02}Z")});
    let step_fields = step.as_object_mut().unwrap();
    step_fields.extend(more.as_object().unwrap().clone());
    step
}

fn user(at: usize, text: &str) -> Value {
    let content = format!("<USER_REQUEST>\n{text}\n</USER_REQUEST>\n<META>\nx\n</META>");
    step(at, "USER_INPUT", &json!({"content": content}))
}

fn transcript(root: &Path, id: &str, name: &str, steps: &[Value]) -> PathBuf {
    let logs = root.join("brain").join(id).join(".system_generated/logs");
    std::fs::create_dir_all(&logs).unwrap();
    let path = logs.join(name);
    let lines: String = steps.iter().map(|step| format!("{step}\n")).collect();
    std::fs::write(&path, lines).unwrap();
    path
}

fn index(root: &Path) -> Connection {
    std::fs::create_dir_all(root).unwrap();
    let connection = Connection::open(root.join("conversation_summaries.db")).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE conversation_summaries (conversation_id text, title text, preview text,
             step_count integer, last_modified_time datetime, workspace_uris text,
             parent_conversation_id text, nesting_depth integer, agent_name text)",
        )
        .unwrap();
    connection
}

fn add(index: &Connection, id: &str, title: &str, hour: u32, parent: &str) {
    index
        .execute(
            "INSERT INTO conversation_summaries VALUES (?, ?, 'The\nstart', 3, ?, ?, ?, 0, '')",
            (
                id,
                title,
                format!("2026-12-01 {hour}:00:00.123456789+00:00"),
                r#"["file:///work/a%20b"]"#,
                parent,
            ),
        )
        .unwrap();
}

#[test]
fn answers_until_the_next_prompt_are_one_message() {
    let root = tempfile::tempdir().unwrap();
    let used = |input: u64, more: Value| {
        let mut fields = json!({"model": "gemini", "input_tokens": input,
            "cache_read_tokens": 2, "output_tokens": 1});
        fields
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        fields
    };
    let calls = json!([{"name": "view", "args": {"n": 1.0}}, {"name": "run"}]);
    let image = json!([{"mime_type": "image/png", "uri": "/a.png"}]);
    let path = transcript(
        root.path(),
        "c",
        "transcript_full.jsonl",
        &[
            user(0, "Fix it"),
            step(
                1,
                "PLANNER_RESPONSE",
                &used(10, json!({"thinking": "Hm", "tool_calls": calls})),
            ),
            step(2, "GENERIC", &json!({"content": "seen", "media": image})),
            step(
                3,
                "GENERIC",
                &json!({"content": "", "error": "no", "exit_code": 1}),
            ),
            step(4, "GENERIC", &json!({"content": "late"})),
            step(5, "ERROR_MESSAGE", &json!({"error": "busy"})),
            step(6, "PLANNER_RESPONSE", &used(20, json!({"content": "Done"}))),
            step(
                7,
                "CHECKPOINT",
                &json!({"content": "So far", "input_tokens": 5}),
            ),
            step(8, "PLANNER_RESPONSE", &used(1, json!({"status": "ERROR"}))),
        ],
    );
    let session = antigravity::read(&path).unwrap();
    let shown: Vec<_> = session
        .messages
        .iter()
        .map(|m| (m.id.as_str(), m.role, m.text.as_str()))
        .collect();
    let expected = [
        ("c:0", Role::User, "Fix it"),
        ("c:1", Role::Assistant, "<thinking>\nHm\n</thinking>\nDone"),
        ("c:7", Role::User, "So far"),
        ("c:8", Role::Assistant, ""),
    ];
    assert_eq!(shown, expected);
    assert_eq!(session.messages[0].author, None);
    assert_eq!(
        session.messages[2].author,
        Some(tracestore::Author::Program)
    );
    assert_eq!(session.title.as_deref(), Some("Fix it"));
    let answer = &session.messages[1];
    assert_eq!(answer.parent_id.as_deref(), Some("c:0"));
    assert_eq!(answer.model.as_deref(), Some("gemini"));
    let call = |id: &str, name: &str, args: &str| Part::ToolCall {
        id: id.into(),
        name: name.into(),
        args: args.into(),
    };
    let result = |id: &str, name: &str, content: Vec<Content>, is_error| Part::ToolResult {
        call_id: id.into(),
        name: name.into(),
        content,
        is_error,
    };
    let text = |text: &str| Content::Text(text.into());
    let picture = Content::Url {
        kind: UrlKind::Image,
        url: "/a.png".into(),
        media_type: Some("image/png".into()),
    };
    let expected = [
        Part::Thinking {
            text: "Hm".into(),
            signature: None,
        },
        call("step1-call0", "view", r#"{"n":1.0}"#),
        call("step1-call1", "run", "{}"),
        result("step1-call0", "view", vec![text("seen"), picture], false),
        result("step1-call1", "run", vec![text("no")], true),
        call("step4-result", "unknown", "{}"),
        result("step4-result", "unknown", vec![text("late")], false),
        Part::Text("Done".into()),
    ];
    assert_eq!(answer.parts, expected);
    let usage = |input, cache_read, output| Usage {
        input,
        output,
        cache_read,
        cache_write: 0,
    };
    assert_eq!(answer.usage, usage(30, 4, 2));
    assert_eq!(session.usage, usage(36, 6, 3));
    assert_eq!(session.messages[3].stop_reason.as_deref(), Some("error"));

    let since = "2026-12-01T10:00:02Z".parse().unwrap();
    // A file that is gone doesn't hide the others
    let rows = antigravity::usage(&[path.with_file_name("gone"), path.clone()], since);
    let rows: Vec<_> = rows
        .iter()
        .map(|row| (row.model.as_deref(), row.responses, row.usage))
        .collect();
    let expected = [
        (Some("gemini"), 2, usage(21, 4, 2)),
        (None, 1, usage(5, 0, 0)),
    ];
    assert_eq!(rows, expected);
    let scan = antigravity::scan(&[path.clone(), root.path().join("none")]);
    let (first, second) = (scan[0].as_ref().unwrap(), scan[1].as_ref());
    assert_eq!((first.steps, first.messages, second), (9, 5, None));
    assert_eq!(first.started_at, session.started_at);

    let roots = [root.path().to_owned()];
    let (id, found) = antigravity::find_message(&roots, "c:7").unwrap().unwrap();
    assert_eq!((id.as_str(), found.text.as_str()), ("c", "So far"));
    for unknown in ["c:2", "d:0", "c", "../c:0"] {
        assert_eq!(antigravity::find_message(&roots, unknown).unwrap(), None);
    }
    let filter = MessageFilter {
        mentions: Some("FIX".into()),
        ..MessageFilter::default()
    };
    let batch = antigravity::read_many(&[path, root.path().join("none")], &filter);
    assert_eq!((batch.sessions.len(), batch.errors.len()), (1, 1));
}

#[test]
fn each_conversation_is_listed_once() {
    let home = tempfile::tempdir().unwrap();
    let (app, cli) = (home.path().join("app"), home.path().join("cli"));
    let first = index(&app);
    add(&first, "both", "Old title", 15, "");
    add(&first, "empty", "", 11, "");
    add(&first, "../bad", "x", 11, "");
    let second = index(&cli);
    add(&second, "both", "Title", 12, "");
    add(&second, "child", "Task", 13, "both");
    transcript(&cli, "both", "transcript.jsonl", &[user(0, "x")]);
    let full = transcript(&cli, "both", "transcript_full.jsonl", &[user(0, "x")]);
    transcript(
        &app,
        "sdk",
        "transcript.jsonl",
        &[user(0, "Through the SDK")],
    );
    let task = step(0, "SYSTEM_MESSAGE", &json!({"content": "Do it"}));
    transcript(&app, "sdk-child", "transcript.jsonl", &[task]);

    let roots = [app.clone(), cli.clone(), home.path().join("none")];
    let listing = antigravity::conversations(&roots);
    assert!(listing.errors.is_empty());
    let find = |id: &str| listing.conversations.iter().find(|c| c.id == id).unwrap();
    assert_eq!(listing.conversations.len(), 5);
    let order: Vec<&str> = listing
        .conversations
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(order[2..], ["child", "both", "empty"]); // The others were written just now
    let both = find("both");
    assert_eq!(both.title.as_deref(), Some("Title"));
    assert_eq!(both.transcript.as_ref(), Some(&full));
    #[cfg(not(windows))]
    assert_eq!(both.folders, ["/work/a b"]);
    let child = find("child");
    assert_eq!(
        (child.is_subagent, child.parent_id.as_deref()),
        (true, Some("both"))
    );
    let empty = find("empty");
    assert_eq!(
        (empty.title.as_deref(), &empty.transcript),
        (Some("The start"), &None)
    );
    let sdk = find("sdk");
    assert_eq!(
        (sdk.title.as_deref(), sdk.is_subagent),
        (Some("Through the SDK"), false)
    );
    assert!(sdk.transcript.is_some() && find("sdk-child").is_subagent);
    for id in order {
        assert_eq!(
            antigravity::conversation(&roots, id).as_ref(),
            Some(find(id))
        );
    }
    assert_eq!(antigravity::conversation(&roots, "../bad"), None);

    drop(first);
    std::fs::write(
        app.join("conversation_summaries.db"),
        "no database ".repeat(99),
    )
    .unwrap();
    let listing = antigravity::conversations(&roots);
    assert_eq!((listing.conversations.len(), listing.errors.len()), (4, 1));
}

#[test]
fn an_index_with_other_columns() {
    let home = tempfile::tempdir().unwrap();
    let connection = Connection::open(home.path().join("conversation_summaries.db")).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE conversation_summaries (conversation_id, last_modified_time);
             INSERT INTO conversation_summaries VALUES ('a', '0001-01-01 00:00:00+00:00'), (7, 7);",
        )
        .unwrap();
    let listing = antigravity::conversations(&[home.path().to_owned()]);
    assert_eq!(listing.conversations.len(), 1);
    assert_eq!(listing.conversations[0].updated_at, None);
}

#[test]
fn odd_steps() {
    let root = tempfile::tempdir().unwrap();
    let calls = json!([{"name": "a"}, {"name": "b"}]);
    let mut steps = vec![
        step(
            0,
            "USER_INPUT",
            &json!({"content": "", "media": [{"uri": "/x.pdf"}, {}]}),
        ),
        user(1, "Explain"),
        step(
            2,
            "PLANNER_RESPONSE",
            &json!({"content": "Hi", "tool_calls": calls}),
        ),
        step(3, "GENERIC", &json!({"exit_code": -15})),
        step(4, "GENERIC", &json!({"exit_code": 0})),
        step(5, "PLANNER_RESPONSE", &json!({"status": "CANCELED"})),
    ];
    let path = transcript(root.path(), "c", "transcript_full.jsonl", &steps);
    let session = antigravity::read(&path).unwrap();
    let file = Content::Url {
        kind: UrlKind::Document,
        url: "/x.pdf".into(),
        media_type: None,
    };
    assert_eq!(session.messages[0].parts, [Part::Content(vec![file])]);
    let answer = &session.messages[2];
    assert_eq!(answer.stop_reason.as_deref(), Some("interrupted"));
    let failed: Vec<bool> = answer
        .parts
        .iter()
        .filter_map(|part| match part {
            Part::ToolResult { is_error, .. } => Some(*is_error),
            _ => None,
        })
        .collect();
    assert_eq!(failed, [true, false]);

    // The short transcript has long prompts without their end
    let cut = "<USER_REQUEST>\nExplain\n<truncated 9 bytes>";
    steps[1] = step(1, "USER_INPUT", &json!({"content": cut}));
    let short = transcript(root.path(), "c", "transcript.jsonl", &steps);
    let info = antigravity::conversation(&[root.path().to_owned()], "c").unwrap();
    assert_eq!(info.title.as_deref(), Some("Explain <truncated 9 bytes>"));

    // Half of a surrogate pair
    let lines = std::fs::read_to_string(&short).unwrap();
    std::fs::write(&short, lines.replace("Explain", "\\ud83d")).unwrap();
    let scan = antigravity::scan(&[short]).pop().flatten().unwrap();
    assert_eq!((scan.steps, scan.messages), (6, 4));
}

#[test]
fn the_transcript_is_the_newer_rows() {
    let home = tempfile::tempdir().unwrap();
    let (old, new) = (home.path().join("old"), home.path().join("new"));
    add(&index(&old), "c", "Old", 10, "");
    add(&index(&new), "c", "New", 12, "");
    transcript(&old, "c", "transcript.jsonl", &[user(0, "x")]);
    let path = transcript(&new, "c", "transcript.jsonl", &[user(0, "x"), user(1, "y")]);
    for roots in [[old.clone(), new.clone()], [new, old]] {
        let info = antigravity::conversation(&roots, "c").unwrap();
        assert_eq!(info.title.as_deref(), Some("New"));
        assert_eq!(info.transcript.as_ref(), Some(&path));
        assert!(antigravity::find_message(&roots, "c:1").unwrap().is_some());
    }
}
