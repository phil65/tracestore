use agent_client_protocol_schema::v2::UpdateSessionNotification;
use serde_json::{Value, json};
use tracestore::sessions::{self, Filter};
use tracestore::{Agent, Content, Message, Part, Role, Session, acp};

use crate::common::Home;

fn replayed(home: &Home, agent: Agent) -> Vec<Value> {
    let found = sessions::find(&home.store(agent), &Filter::default());
    let [listed] = &found.results[..] else {
        panic!()
    };
    let session = sessions::read(listed).unwrap();
    checked(acp::replay(listed, session), &listed.id)
}

/// The updates as JSON, which has to be what the types read.
fn checked(notifications: Vec<UpdateSessionNotification>, id: &str) -> Vec<Value> {
    let updates = notifications.into_iter().map(|notification| {
        let mut json = serde_json::to_value(&notification).unwrap();
        assert_eq!(json["sessionId"], id);
        let read: UpdateSessionNotification = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(read, notification);
        json["update"].take()
    });
    updates.collect()
}

#[test]
fn a_session_of_claude() {
    let home = Home::new();
    let updates = replayed(&home, Agent::Claude);
    let kinds = updates.iter().map(|it| it["sessionUpdate"].as_str());
    let expected = [
        "session_info_update",
        "user_message",
        "tool_call_update",
        "tool_call_update",
        "agent_message",
        "usage_update",
        "replay_complete",
        "state_update",
    ];
    assert_eq!(kinds.flatten().collect::<Vec<_>>(), expected);
    assert_eq!(updates[0]["title"], "Find the Needle");
    let prompt = json!({"sessionUpdate": "user_message", "messageId": "u1",
        "content": [{"type": "text", "text": "Find the Needle"}],
        "_meta": {"tracestore/timestamp": "2026-12-01T10:00:00Z"}});
    assert_eq!(updates[1], prompt);

    let call = &updates[2];
    assert_eq!(call["toolCallId"], "t1");
    assert_eq!(
        (&call["name"], &call["kind"]),
        (&json!("Edit"), &json!("edit"))
    );
    assert_eq!(call["status"], "in_progress");
    assert_eq!(call["rawInput"]["new_string"], "x = 1.0\n");
    assert_eq!(call["locations"], json!([{"path": "/work/app/a.py"}]));
    let diff = json!([{"type": "diff",
        "changes": [{"operation": "modify", "path": "/work/app/a.py"}],
        "patch": {"format": "git_patch", "text": "diff --git /work/app/a.py /work/app/a.py\n\
            --- /work/app/a.py\n+++ /work/app/a.py\n@@ -1,1 +1,1 @@\n-x = \"a\"\n+x = 1.0\n"}}]);
    assert_eq!(call["content"], diff);
    assert_eq!(call["_meta"]["tracestore/model"], "claude-opus-5-5");
    assert_eq!(call["_meta"]["tracestore/usage"]["output"], 2);
    let result = json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "name": "Edit",
        "status": "completed", "rawOutput": "edited \"it\"",
        "_meta": {"tracestore/endedAt": "2026-12-01T10:00:02Z"}});
    assert_eq!(updates[3], result);
    assert_eq!(updates[5]["used"], 3);
}

#[test]
fn sessions_of_the_others() {
    let home = Home::new();
    let updates = replayed(&home, Agent::Codex);
    let call = updates
        .iter()
        .find(|it| it["name"] == "apply_patch")
        .unwrap();
    let change = &call["content"][0]["changes"][0];
    assert_eq!(change["operation"], "add");
    let path = home.path("work").join("b.py");
    assert_eq!(change["path"], json!(path));
    for agent in [Agent::Antigravity, Agent::OpenCode, Agent::Zed] {
        assert!(replayed(&home, agent).len() > 3);
    }
}

#[test]
fn everything_has_a_place() {
    let home = Home::new();
    let found = sessions::find(&home.store(Agent::Claude), &Filter::default());
    let message = |role, parts| Message {
        id: "m".into(),
        parent_id: None,
        role,
        author: None,
        timestamp: None,
        model: None,
        stop_reason: None,
        usage: tracestore::Usage::default(),
        text: String::new(),
        parts,
    };
    let binary = |media_type: &str| Content::Binary {
        media_type: media_type.into(),
        data: b"hi".to_vec(),
    };
    let call = |id: &str| Part::ToolCall {
        id: id.into(),
        name: "Write".into(),
        args: r#"{"file_path": "/a", "content": "x"}"#.into(),
    };
    let thinking = Part::Thinking {
        text: "Hm".into(),
        signature: None,
    };
    let failed = Part::ToolResult {
        call_id: "failed".into(),
        name: "Write".into(),
        content: vec![Content::Text("no".into()), binary("image/png")],
        is_error: true,
    };
    let session = Session {
        messages: vec![
            message(
                Role::Assistant,
                vec![
                    thinking,
                    Part::Text("a".into()),
                    call("failed"),
                    Part::Text("b".into()),
                    call("lost"),
                ],
            ),
            message(
                Role::User,
                vec![
                    failed,
                    Part::Text("c".into()),
                    Part::Content(vec![binary("application/pdf")]),
                ],
            ),
        ],
        ..Session::default()
    };
    let listed = &found.results[0];
    let mut nameless = session.clone();
    nameless.messages.iter_mut().for_each(|it| it.id.clear());
    let updates = checked(acp::replay(listed, nameless), &listed.id);
    let ids = updates.iter().filter_map(|it| it["messageId"].as_str());
    let expected = ["message", "message-2", "message-3", "message-4"];
    assert_eq!(ids.collect::<Vec<_>>(), expected);

    let updates = checked(acp::replay(listed, session), &listed.id);
    // No ID is there twice
    let ids = updates.iter().filter_map(|it| it["messageId"].as_str());
    assert_eq!(ids.collect::<Vec<_>>(), ["m", "m-2", "m-3", "m-4"]);
    let status = updates.iter().filter_map(|it| it["status"].as_str());
    let expected = ["in_progress", "cancelled", "failed"];
    assert_eq!(status.collect::<Vec<_>>(), expected);
    // What went wrong replaces the change that wasn't made
    let failed = updates.iter().find(|it| it["status"] == "failed").unwrap();
    assert_eq!(failed["content"][0]["content"]["text"], "no");
    assert_eq!(failed["content"][1]["content"]["data"], "aGk=");
    let size = json!({"type": "binary", "media_type": "image/png", "size": 2});
    assert_eq!(failed["rawOutput"][1], size);
    let prompt = updates.iter().find(|it| it["messageId"] == "m-4").unwrap();
    assert_eq!(prompt["content"][1]["resource"]["blob"], "aGk=");
}
