#[cfg(feature = "acp")]
mod acp;
mod common;
#[cfg(feature = "jq")]
mod query;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use common::{CODEX, FORK, Home};
use tracestore::sessions::{self, AgentSession, Filter, Found, MATCHES, Stopped};
use tracestore::{Agent, Role, Store};

fn ids(found: &Found) -> Vec<&str> {
    found.results.iter().map(|it| it.id.as_str()).collect()
}

fn text(text: &str) -> Filter {
    Filter {
        text: Some(text.to_owned()),
        ..Filter::default()
    }
}

#[test]
fn lists_all_agents_the_last_active_first() {
    let home = Home::new();
    let found = sessions::find(&home.stores(), &Filter::default());
    assert_eq!((&found.errors[..], found.stopped), (&[][..], None));
    assert_eq!(ids(&found), ["z", "ses_1", "conv", CODEX, "s1"]);
    let counts: Vec<_> = found.results.iter().map(|it| it.message_count).collect();
    assert_eq!(counts, [Some(1), Some(1), Some(2), Some(2), Some(4)]);
    for session in &found.results {
        let read = sessions::read(session).unwrap();
        assert_eq!(Some(read.messages.len() as u64), session.message_count);
        assert!(session.started_at <= session.updated_at);
    }
    let [zed, _, antigravity, codex, claude] = &found.results[..] else {
        panic!("{found:?}")
    };
    assert_eq!(zed.cwd.as_deref(), Some("/b")); // The first in Zed's order
    let elsewhere = antigravity.cwd.as_ref().map(PathBuf::from);
    assert_eq!(elsewhere, Some("/elsewhere".into()));
    assert_eq!(
        antigravity.started_at.unwrap().to_string(),
        "2026-12-03T10:00:00Z"
    );
    assert_eq!(codex.title.as_deref(), Some("Look at the code"));
    let expected = AgentSession {
        agent: Agent::Claude,
        id: "s1".into(),
        path: Some(home.path("claude/projects/-work-app/s1.jsonl")),
        title: Some("Find the Needle".into()),
        cwd: Some(home.path("work/app").to_string_lossy().into_owned()),
        started_at: Some("2026-12-01T10:00:00Z".parse().unwrap()),
        updated_at: Some("2026-12-01T10:00:03Z".parse().unwrap()),
        parent_id: None,
        is_subagent: false,
        message_count: Some(4),
        matches: Vec::new(),
    };
    assert_eq!(claude, &expected);
}

#[test]
fn pages() {
    let home = Home::new();
    let page = |offset, limit, text: Option<&str>| {
        let filter = Filter {
            offset,
            limit: Some(limit),
            count: false,
            text: text.map(str::to_owned),
            ..Filter::default()
        };
        let found = sessions::find(&home.stores(), &filter);
        let ids: Vec<String> = ids(&found).into_iter().map(str::to_owned).collect();
        (ids, found.stopped)
    };
    let more = Some(Stopped::Limit);
    assert_eq!(page(0, 2, None), (vec!["z".into(), "ses_1".into()], more));
    assert_eq!(page(4, 9, None), (vec!["s1".into()], None));
    assert_eq!(page(9, 9, None), (vec![], None));
    assert_eq!(page(0, 0, None), (vec![], more));
    assert_eq!(page(1, 1, Some("the")), (vec!["s1".into()], None));
    assert_eq!(page(0, 1, Some("the")), (vec![CODEX.into()], more));
    assert_eq!(page(0, 0, Some("the")), (vec![], more));
}

#[test]
fn filters() {
    let home = Home::new();
    let find = |filter: Filter| {
        let found = sessions::find(&home.stores(), &filter);
        ids(&found)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let folder = |folder: PathBuf| {
        find(Filter {
            folder: Some(folder),
            ..Filter::default()
        })
    };
    assert_eq!(folder(home.path("work")), [CODEX, "s1"]);
    assert_eq!(folder(home.path("work/app/")), ["s1"]);
    assert!(folder(home.path("work/ap")).is_empty());
    // Any folder of a project
    assert_eq!(folder("/a".into()), ["z"]);
    assert_eq!(folder("/more".into()), ["conv"]);
    let between = |since: &str, until: &str| {
        find(Filter {
            since: Some(since.parse().unwrap()),
            until: Some(until.parse().unwrap()),
            ..Filter::default()
        })
    };
    // Zed doesn't say when a thread started
    assert_eq!(
        between("2026-12-02T00:00:00Z", "2026-12-03T00:00:00Z"),
        ["z", CODEX]
    );
    let with_subagents = find(Filter {
        subagents: true,
        ..Filter::default()
    });
    assert_eq!(with_subagents.len(), 6);
    let found = sessions::find(
        &home.stores(),
        &Filter {
            ids: vec!["agent-s1".into(), "ses_1".into()],
            ..Filter::default()
        },
    );
    assert_eq!(ids(&found), ["ses_1", "agent-s1"]);
    assert_eq!(found.results[1].parent_id.as_deref(), Some("s1"));
    assert!(found.results[1].is_subagent);
}

#[test]
fn looks_for_a_text() {
    let home = Home::new();
    let found = sessions::find(&home.stores(), &text("the NEEDLE"));
    assert_eq!(ids(&found), ["s1"]);
    let session = &found.results[0];
    assert_eq!(session.message_count, Some(4));
    assert_eq!(session.matches.len(), 1);
    let first = &session.matches[0];
    assert_eq!((first.message_id.as_str(), first.role), ("u1", Role::User));
    assert_eq!(first.excerpt, "Find the Needle");

    let find = |filter: &Filter| sessions::find(&home.stores(), filter).results;
    let by_assistant = Filter {
        role: Some(Role::Assistant),
        ..text("needle")
    };
    assert!(find(&by_assistant).is_empty());
    // In the title only
    let titled = find(&text("question"));
    assert_eq!(
        (titled[0].id.as_str(), titled[0].matches.len()),
        ("conv", 0)
    );
    // Said at another time
    let later = Filter {
        since: Some("2026-12-01T10:00:02Z".parse().unwrap()),
        role: Some(Role::User),
        ..text("needle")
    };
    assert!(find(&later).is_empty());
}

#[test]
fn looks_in_tools_if_asked() {
    let home = Home::new();
    // Stored with escapes, in Codex' case with two layers of them
    for (wanted, id) in [
        ("x = \"a\"", "s1"),
        ("edited \"it\"", "s1"),
        ("b.py\n+X", CODEX),
    ] {
        let mut filter = text(wanted);
        assert!(sessions::find(&home.stores(), &filter).results.is_empty());
        filter.tools = true;
        let found = sessions::find(&home.stores(), &filter);
        assert_eq!(ids(&found), [id], "{wanted}");
        assert_eq!(found.results[0].matches.len(), 1);
    }
}

#[test]
fn a_fork_has_the_text_of_its_source() {
    let home = Home::new();
    home.codex(FORK, 6, Some(CODEX), "Go on");
    let found = sessions::find(&home.store(Agent::Codex), &text("look at"));
    assert_eq!(ids(&found), [FORK, CODEX]);
}

#[test]
fn a_broken_store_hides_nothing() {
    let home = Home::new();
    std::fs::write(home.path("opencode.db"), "no database").unwrap();
    std::fs::write(home.path("gemini/conversation_summaries.db"), "neither").unwrap();
    let mut stores = home.stores();
    stores.push(Store {
        agent: Agent::Claude,
        path: home.path("nowhere"),
    });
    let found = sessions::find(&stores, &Filter::default());
    assert_eq!(ids(&found), ["conv", "z", CODEX, "s1"]); // Now by the transcript's time
    let agents: Vec<_> = found.errors.iter().map(|error| error.agent).collect();
    assert_eq!(agents.len(), 3);
    for agent in [Agent::OpenCode, Agent::Antigravity, Agent::Claude] {
        assert!(agents.contains(&agent));
    }
    let used = sessions::usage(&stores, "2026-12-01T00:00:00Z".parse().unwrap());
    assert_eq!(used.errors.len(), 2); // Antigravity's index isn't needed
    assert!(!used.results.is_empty());
}

#[test]
fn a_broken_session_hides_nothing() {
    let home = Home::new();
    let database = rusqlite::Connection::open(home.path("threads.db")).unwrap();
    database
        .execute("UPDATE threads SET data = 'broken'", [])
        .unwrap();
    for filter in [Filter::default(), text("needle")] {
        let found = sessions::find(&home.stores(), &filter);
        assert!(ids(&found).contains(&"s1"));
        assert_eq!(found.errors.len(), 1);
        assert_eq!(
            (found.errors[0].agent, found.errors[0].place.as_str()),
            (Agent::Zed, "z")
        );
    }
}

#[test]
fn many_sessions_stay_in_order() {
    let home = Home::new();
    for number in 0..100 {
        let prompt = "needle ".repeat(1 + number % 7 * 500);
        home.claude(&format!("n{number:02}"), 1 + number as u32 % 28, &prompt);
    }
    let all = sessions::find(&home.stores(), &text("needle"));
    assert_eq!(all.results.len(), 101);
    assert!(
        all.results
            .is_sorted_by_key(|it| std::cmp::Reverse(it.updated_at))
    );
    let page = Filter {
        offset: 10,
        limit: Some(15),
        ..text("needle")
    };
    let page = sessions::find(&home.stores(), &page);
    assert_eq!(page.results, all.results[10..25]);
    assert_eq!(page.stopped, Some(Stopped::Limit));
    assert!(MATCHES >= all.results[0].matches.len());
}

#[test]
fn gives_up_in_time() {
    let home = Home::new();
    let cancelled = Filter {
        cancel: Some(Arc::new(AtomicBool::new(true))),
        ..Filter::default()
    };
    let found = sessions::find(&home.stores(), &cancelled);
    assert_eq!(
        (found.results.len(), found.stopped),
        (0, Some(Stopped::Cancelled))
    );
    let late = Filter {
        timeout: Some(Duration::ZERO),
        ..text("needle")
    };
    assert_eq!(
        sessions::find(&home.stores(), &late).stopped,
        Some(Stopped::Timeout)
    );
}

#[test]
fn counts_tokens_of_all() {
    let home = Home::new();
    let used = sessions::usage(&home.stores(), "2026-12-01T00:00:00Z".parse().unwrap());
    assert!(used.errors.is_empty());
    let rows: Vec<_> = used
        .results
        .iter()
        .map(|row| {
            (
                row.agent,
                row.hour.as_str(),
                row.responses,
                row.usage.output,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (Agent::Claude, "2026-12-01T10", 1, 2),
            (Agent::Codex, "2026-12-02T10", 1, 3),
            (Agent::Antigravity, "2026-12-03T10", 1, 1),
            (Agent::Zed, "2026-12-05T10", 0, 7),
        ]
    );
}
