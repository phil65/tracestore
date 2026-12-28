//! A home folder in which each agent has a session.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Value, json};
use tempfile::TempDir;
use tracestore::{Agent, Store};

pub const CODEX: &str = "01a00000-0000-7000-8000-000000000001";
pub const FORK: &str = "01a00000-0000-7000-8000-000000000002";

pub struct Home {
    dir: TempDir,
}

pub fn lines(path: &Path, lines: &[Value]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(path, text).unwrap();
}

fn claude_line(id: &str, parent: Option<&str>, time: &str, cwd: &Path, message: Value) -> Value {
    json!({"type": message["role"], "uuid": id, "parentUuid": parent, "timestamp": time,
        "cwd": cwd, "message": message})
}

impl Home {
    /// The sessions, from the last active one on: Zed's (day 5), `OpenCode`'s (4),
    /// Antigravity's (3), Codex' (2), Claude Code's (1), which has a subagent.
    pub fn new() -> Self {
        let home = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        home.claude("s1", 1, "Find the Needle");
        home.codex(CODEX, 2, None, "Look at the code");
        home.antigravity();
        home.opencode();
        home.zed();
        home
    }

    pub fn path(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    pub fn stores(&self) -> Vec<Store> {
        let store = |agent, path| Store {
            agent,
            path: self.path(path),
        };
        vec![
            store(Agent::Antigravity, "gemini"),
            store(Agent::Claude, "claude"),
            store(Agent::Codex, "codex"),
            store(Agent::OpenCode, "opencode.db"),
            store(Agent::Zed, "threads.db"),
        ]
    }

    pub fn store(&self, agent: Agent) -> Vec<Store> {
        let mut stores = self.stores();
        stores.retain(|store| store.agent == agent);
        stores
    }

    /// A prompt, a call with a needle in its arguments, its result and an answer.
    pub fn claude(&self, id: &str, day: u32, prompt: &str) -> PathBuf {
        let path = self.path(&format!("claude/projects/-work-app/{id}.jsonl"));
        let cwd = self.path("work/app");
        let time = |second| format!("2026-12-{day:02}T10:00:{second:02}.000Z");
        let answer = |blocks: Value| {
            json!({"role": "assistant", "id": format!("msg_{id}"), "type": "message",
                "model": "claude-opus-5-5", "content": blocks,
                "usage": {"input_tokens": 1, "output_tokens": 2}})
        };
        let call = json!([{"type": "tool_use", "id": "t1", "name": "Edit",
            "input": {"file_path": "/work/app/a.py", "old_string": "x = \"a\"\n", "new_string": "x = 1.0\n"}}]);
        let result =
            json!([{"type": "tool_result", "tool_use_id": "t1", "content": "edited \"it\""}]);
        lines(
            &path,
            &[
                claude_line(
                    "u1",
                    None,
                    &time(0),
                    &cwd,
                    json!({"role": "user", "content": prompt}),
                ),
                claude_line("a1", Some("u1"), &time(1), &cwd, answer(call)),
                claude_line(
                    "u2",
                    Some("a1"),
                    &time(2),
                    &cwd,
                    json!({"role": "user", "content": result}),
                ),
                claude_line(
                    "a2",
                    Some("u2"),
                    &time(3),
                    &cwd,
                    answer(json!([{"type": "text", "text": "Done"}])),
                ),
            ],
        );
        let subagent = self.path(&format!(
            "claude/projects/-work-app/{id}/subagents/workflows/w/agent-{id}.jsonl"
        ));
        let task = json!({"role": "user", "content": "A task"});
        lines(&subagent, &[claude_line("u", None, &time(2), &cwd, task)]);
        path
    }

    pub fn codex(&self, id: &str, day: u32, base: Option<&str>, prompt: &str) {
        let path =
            format!("codex/sessions/2026/12/{day:02}/rollout-2026-12-{day:02}T10-00-00-{id}.jsonl");
        let base = base.map(|base| json!({"thread_id": base, "end_ordinal_exclusive": 99}));
        let content = |kind: &str, text: &str| json!([{"type": kind, "text": text}]);
        let payloads = [
            (
                "session_meta",
                json!({"id": id, "cwd": self.path("work"), "history_base": base}),
            ),
            (
                "response_item",
                json!({"type": "message", "role": "user", "content": content("input_text", prompt)}),
            ),
            (
                "response_item",
                json!({"type": "custom_tool_call", "call_id": "c1", "name": "apply_patch",
                "input": "*** Begin Patch\n*** Add File: b.py\n+x\n*** End Patch"}),
            ),
            (
                "response_item",
                json!({"type": "custom_tool_call_output", "call_id": "c1", "output": "Exit code: 0"}),
            ),
            (
                "token_usage_record",
                json!({"usage": {"input_tokens": 5, "output_tokens": 3}}),
            ),
        ];
        let line = |(at, (kind, payload)): (usize, (&str, Value))| {
            json!({"timestamp": format!("2026-12-{day:02}T10:00:{at:02}.000Z"), "type": kind,
                "ordinal": at + 100 * usize::from(payload["history_base"].is_object()), "payload": payload})
        };
        let all: Vec<Value> = payloads.into_iter().enumerate().map(line).collect();
        lines(&self.path(&path), &all);
    }

    fn antigravity(&self) {
        let step = |at: u32, kind: &str, content: &str| {
            json!({"step_index": at, "type": kind, "status": "DONE", "content": content,
                "created_at": format!("2026-12-03T10:00:{at:02}Z"), "output_tokens": at})
        };
        let logs = "gemini/brain/conv/.system_generated/logs/transcript_full.jsonl";
        lines(
            &self.path(logs),
            &[
                step(
                    0,
                    "USER_INPUT",
                    "<USER_REQUEST>\nHow does it work?\n</USER_REQUEST>",
                ),
                step(1, "PLANNER_RESPONSE", "Well"),
            ],
        );
        let index = Connection::open(self.path("gemini/conversation_summaries.db")).unwrap();
        index
            .execute_batch(
                "CREATE TABLE conversation_summaries (conversation_id text, title text,
                 last_modified_time datetime, workspace_uris text);
                 INSERT INTO conversation_summaries VALUES
                 ('conv', 'A question', '2026-12-03 10:00:05+00:00', '[\"file:///elsewhere\", \"file:///more\"]');",
            )
            .unwrap();
    }

    fn opencode(&self) {
        let database = Connection::open(self.path("opencode.db")).unwrap();
        let start = 1_796_378_400_000_i64; // 2026-12-04T10:00:00Z
        database
            .execute_batch(&format!(
                "CREATE TABLE session_v2 (id TEXT, title TEXT, directory TEXT, parent_id TEXT,
                   fork_session_id TEXT, model TEXT, revert TEXT, time_created INTEGER,
                   time_updated INTEGER, time_archived INTEGER, cost REAL, tokens_input INTEGER,
                   tokens_output INTEGER, tokens_reasoning INTEGER, tokens_cache_read INTEGER,
                   tokens_cache_write INTEGER);
                 CREATE TABLE session_message (id TEXT, session_id TEXT, type TEXT, seq INTEGER,
                   time_created INTEGER, data TEXT);
                 INSERT INTO session_v2 (id, title, directory, time_created, time_updated)
                   VALUES ('ses_1', 'Greeting', '/work', {start}, {start});
                 INSERT INTO session_message VALUES
                   ('m1', 'ses_1', 'user', 0, {start}, '{{\"text\": \"Hello\"}}');"
            ))
            .unwrap();
    }

    fn zed(&self) {
        let database = Connection::open(self.path("threads.db")).unwrap();
        let document = json!({"title": "T", "version": "0.3.0", "updated_at": "2026-12-05T10:00:00Z",
            "cumulative_token_usage": {"input_tokens": 5, "output_tokens": 7},
            "messages": [{"User": {"id": "z1", "content": [{"Text": "Thread text"}]}}]});
        database
            .execute_batch(
                "CREATE TABLE threads (id TEXT, summary TEXT, updated_at TEXT, data_type TEXT,
                 data BLOB, folder_paths TEXT, folder_paths_order TEXT)",
            )
            .unwrap();
        database
            .execute(
                "INSERT INTO threads VALUES ('z', 'Zed', '2026-12-05T10:00:00Z', 'json', ?, '/a\n/b', '1,0')",
                [document.to_string()],
            )
            .unwrap();
    }
}
