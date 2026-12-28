use std::time::Duration;

use crate::common::{CODEX, Home};
use serde_json::{Value, json};
use tracestore::sessions::{self, Filter, Found, Outputs, Stopped};
use tracestore::{Agent, Jq, Limits, claude};

fn query(home: &Home, jq: &str, filter: &Filter) -> Found<Outputs> {
    let jq = Jq::new(jq).unwrap();
    sessions::query(&home.stores(), &jq, filter, &Limits::default())
}

fn values(found: &Found<Outputs>) -> Vec<Value> {
    let values = found.results.iter().flat_map(|it| &it.values);
    let values = values.map(|value| serde_json::from_str(value.get()).unwrap());
    values.collect()
}

#[test]
fn the_input_is_the_session_as_json() {
    let home = Home::new();
    let path = home.claude("s2", 9, "Hello");
    let filter = Filter {
        ids: vec!["s2".into()],
        text: Some("hello".into()),
        ..Filter::default()
    };
    let found = query(&home, ".", &filter);
    let session = claude::read(&path).unwrap();
    let mut expected = serde_json::to_value(&found.results[0].session).unwrap();
    assert_eq!(expected["message_count"], 4);
    assert_eq!(expected["matches"][0]["excerpt"], "Hello");
    expected["usage"] = json!(session.usage);
    expected["skipped"] = json!(0);
    expected["messages"] = json!(session.messages);
    assert_eq!(values(&found), [expected]);
}

#[test]
fn asks_all_agents() {
    let home = Home::new();
    let calls = r#".messages[].parts[] | select(.type == "tool_call") | .name"#;
    let found = query(&home, calls, &Filter::default());
    assert_eq!((&found.errors, found.stopped), (&vec![], None));
    let agents = found.results.iter().map(|it| it.session.agent);
    // The last active first, without those that have no output
    let agents: Vec<Agent> = agents.collect();
    assert!(agents.is_sorted_by_key(|agent| {
        let all = [
            Agent::Zed,
            Agent::OpenCode,
            Agent::Antigravity,
            Agent::Codex,
            Agent::Claude,
        ];
        all.iter().position(|it| it == agent)
    }));
    assert!(values(&found).contains(&json!("apply_patch")));
    assert!(values(&found).contains(&json!("Edit")));

    let newest = Filter {
        limit: Some(2),
        ..Filter::default()
    };
    let found = query(&home, ".agent", &newest);
    assert_eq!(values(&found), ["zed", "opencode"]);
    assert_eq!(found.stopped, Some(Stopped::Limit));
}

#[test]
fn a_text_picks_whole_sessions() {
    let home = Home::new();
    let filter = Filter {
        text: Some("done".into()),
        ..Filter::default()
    };
    let calls = r#".messages[].parts[] | select(.type == "tool_call") | .name"#;
    assert_eq!(values(&query(&home, calls, &filter)), ["Edit"]);
}

#[test]
fn an_error_hides_no_other_session() {
    let home = Home::new();
    let jq = r#".id, if .agent == "codex" then error("no") else 1 end"#;
    let found = query(&home, jq, &Filter::default());
    assert_eq!(found.results.len(), 5);
    let codex = &found.results[3];
    assert_eq!((codex.session.agent, codex.values.len()), (Agent::Codex, 1));
    let [error] = &found.errors[..] else { panic!() };
    assert_eq!(
        (error.agent, &*error.place, &*error.message),
        (Agent::Codex, CODEX, "no")
    );
}

#[test]
fn limits() {
    let home = Home::new();
    let run = |jq: &str, outputs, bytes| {
        let jq = Jq::new(jq).unwrap();
        let limits = Limits { outputs, bytes };
        let found = sessions::query(&home.stores(), &jq, &Filter::default(), &limits);
        (values(&found).len(), found.stopped)
    };
    assert_eq!(run("1, 2", 3, 99), (3, Some(Stopped::Size)));
    assert_eq!(run("1, 2", 10, 99), (10, None));
    assert_eq!(run("1, 2", 99, 4), (4, Some(Stopped::Size)));
    assert_eq!(run("repeat(1)", 99, 99), (99, Some(Stopped::Size)));
    let short = Filter {
        timeout: Some(Duration::from_millis(500)),
        ..Filter::default()
    };
    let jq = r#"if .agent == "codex" then last(repeat(1)) else 1 end"#;
    let found = query(&home, jq, &short);
    // Those before the endless one
    assert_eq!(found.stopped, Some(Stopped::Timeout));
    assert!(found.results.len() <= 3);
}
