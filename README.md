# tracestore

Fast readers for the conversations coding agents keep on disk, written in Rust, with Python
bindings. So far:

| Agent | Where | Module |
| --- | --- | --- |
| Antigravity (app and `agy`) | `~/.gemini/antigravity`, `~/.gemini/antigravity-cli` | `antigravity` |
| Claude Code | `~/.claude/projects/<project>/<session>.jsonl` | `claude` |
| Codex | `~/.codex/sessions/<year>/<month>/<day>/rollout-*.jsonl` | `codex` |
| OpenCode 2 | `~/.local/share/opencode/opencode.db` | `opencode` |
| Zed | `~/.local/share/zed/threads/threads.db` | `zed` |

All read into the same classes: a `Session` with `Message`s, whose `parts` are text, thinking,
tool calls, tool results and files. The module `sessions` has the sessions of all agents at once:
it finds, searches, reads and counts them in one form. There is no index, cache or database of
its own, and the agents' files are only read.

## Install

```bash
uv add tracestore      # or: pip install tracestore
cargo add tracestore
```

## All agents at once

```python
from datetime import UTC, datetime, timedelta

from tracestore import sessions

found = sessions.find(text="race condition", folder="/home/me/work", limit=10, timeout=30)
for session in found.results:  # The last active first
    print(session.updated_at, session.agent, session.id, session.title)
    for match in session.matches:
        print("  ", match.role, match.excerpt)
for agent, place, message in found.errors:
    print("Can't read", agent, place, message)

messages = sessions.read(found.results[0]).messages
week = datetime.now(UTC) - timedelta(days=7)
tokens = sessions.usage(week).results  # By hour, agent and model
```

The same in Rust:

```rust
use tracestore::sessions::{self, Filter};

let filter = Filter { text: Some("race condition".into()), limit: Some(10), ..Filter::default() };
let found = sessions::find(&tracestore::stores(), &filter);
let session = sessions::read(&found.results[0])?;
```

- **Filters**: IDs, folder (with those in it), time, text, role, with or without subagents; `offset`
  and `limit`. The text is looked for in what was said and thought and in the title, with `tools`
  also in the names, arguments and results of tools. `ß` and `ss`, or a ligature and its letters,
  aren't seen as the same here.
- **`stopped`** says why there can be more: `limit`, `timeout`. The results are all there are up to
  there.
- **An agent that isn't there is absent**, a store or session that can't be read is in `errors`.
- **`message_count` reads the sessions** that are returned: with a `limit` that is quick, for a
  list of everything take `count=False`.

### jq over all sessions

`query` runs a [jq](https://jqlang.org) filter on each of the sessions that the same filters let
through, the last active first:

```python
from tracestore import sessions

failed = '.messages[].parts[] | select(.type == "tool_result" and .is_error) | .name'
found = sessions.query(failed, folder="/home/me/work", limit=100)
for outputs in found.results:
    print(outputs.session.agent, outputs.session.id, outputs.values)
```

In Rust it needs the feature `jq` (`cargo add tracestore --features jq`), and gives JSON:

```rust
use tracestore::{Jq, Limits, sessions::{self, Filter}};

let jq = Jq::new(".messages | length")?;
let filter = Filter { limit: Some(100), ..Filter::default() };
let found = sessions::query(&tracestore::stores(), &jq, &filter, &Limits::default());
```

The input is a session like this one. In Rust all types can be made such JSON (`Serialize`).

```json
{
  "agent": "claude",
  "id": "0b9f...",
  "path": "/home/me/.claude/projects/-home-me-work/0b9f....jsonl",
  "title": "Fix the login",
  "cwd": "/home/me/work",
  "started_at": "2026-12-24T09:00:00Z",
  "updated_at": "2026-12-24T09:05:12.5Z",
  "is_subagent": false,
  "message_count": 3,
  "usage": {"input": 10, "output": 200, "cache_read": 0, "cache_write": 0},
  "skipped": 0,
  "messages": [
    {
      "id": "u1",
      "role": "user",
      "author": "person",
      "timestamp": "2026-12-24T09:00:00Z",
      "text": "What is wrong here?",
      "parts": [
        {
          "type": "content",
          "items": [
            {"type": "text", "text": "What is wrong here?"},
            {"type": "binary", "media_type": "image/png", "size": 48213}
          ]
        }
      ]
    },
    {
      "id": "a1",
      "parent_id": "u1",
      "role": "assistant",
      "author": "agent",
      "timestamp": "2026-12-24T09:00:04Z",
      "model": "claude-opus-5-6",
      "stop_reason": "tool_use",
      "usage": {"input": 10, "output": 200, "cache_read": 0, "cache_write": 0},
      "text": "<thinking>\nThe form, probably.\n</thinking>\nLet me look.",
      "parts": [
        {"type": "thinking", "text": "The form, probably."},
        {"type": "text", "text": "Let me look."},
        {"type": "tool_call", "id": "t1", "name": "Read", "args": {"file_path": "/home/me/work/login.py"}}
      ]
    },
    {
      "id": "u2",
      "role": "user",
      "author": "program",
      "text": "",
      "parts": [
        {
          "type": "tool_result",
          "call_id": "t1",
          "name": "Read",
          "content": [{"type": "text", "text": "def login(): ..."}],
          "is_error": false
        }
      ]
    }
  ]
}
```

- A message's `text` is what was said and thought, without tool calls and their results.
- `author` says who wrote it, when known. A `user` message can be from a `person`, another
  `agent` or the `program` (a task notice or compaction summary, for instance).
  `.messages[] | select(.author == "person")` finds Claude Code's typed and queued prompts.
  For SDK prompts and older prompts without a known author, JSON leaves out `author`
  and Python gives `None`.
- What isn't known is left out, as are the signatures of thoughts. `matches` is there if there was a
  text to look for. Other content is `{"type": "url", "kind": "image", "url": ...}` and
  `{"type": "file_ref", "id": ...}`. Of files there are only the type and the size; their data is in
  the classes (`read`).
- `args` are the arguments as a value; a string if the agent stored something that isn't JSON.
- **An error in one session** ends only its own outputs and is in `errors`. A filter that can't be
  compiled is a `ValueError` (`JqError`) with the line and column.
- **Limits**: 1000 outputs, 1 MiB of them, a minute; `stopped` says which one ended it. A filter that
  loops or calls itself without end is stopped, too.
- What can't be stopped is a filter that asks for more memory than there is in one step
  (`"x" * 10000000000000`) or nests values a million levels deep: that ends the process. Run filters
  of people you don't trust in one of its own.
- The filters are those of [jaq](https://github.com/01mf02/jaq), nearly all of jq 1.8. `env`, `input`,
  `debug`, `stderr`, `halt` and modules aren't there.

### Sessions as ACP messages

`replay` has a session as the notifications (`session/update`) that an agent sends in version 2 of
the [Agent Client Protocol](https://agentclientprotocol.com) when a client asks for the history
(`session/resume` with `replayFrom: start`). So a client can show an old session without the agent.

```python
from tracestore import sessions

[session] = sessions.find(text="race condition", limit=1).results
for notification in sessions.replay(session):
    print(notification["sessionId"], notification["update"]["sessionUpdate"])
```

In Rust it needs the feature `acp`, and gives the types of the crate `agent-client-protocol-schema`:

```rust
use tracestore::{acp, sessions};

let updates = acp::replay(&session, sessions::read(&session)?);
```

- Messages and thoughts come whole. A tool call comes twice, when it is made and with its result; one
  without a result is `cancelled`. At the end are the size of the context (Claude Code and Codex),
  `replay_complete` and the state `idle`.
- `rawInput` and `rawOutput` are always there. The file, search and command tools of Claude Code and
  Codex have a kind, a title, locations and diffs, too. The line numbers of the diffs are counted from
  1, as the agents don't store the real ones, and a file that was overwritten looks like a new one.
- The time, model, tokens and stop reason of a message, for which ACP has no place, are in `_meta`:
  `tracestore/timestamp`, `tracestore/model`, `tracestore/usage`, `tracestore/stopReason`,
  `tracestore/endedAt` (of a tool's result).

### Places

`sessions.stores()` has the places, in which each agent itself looks. Other ones (a backup, the
folder of another user) can be given instead: `find(stores=[Store("claude", "backup/.claude")])`.

| Agent | Place | Moved by | Resume with the session's `id` |
| --- | --- | --- | --- |
| Antigravity | `~/.gemini/antigravity`, `-cli`, `-ide` | | `agy --conversation <id>` |
| Claude Code | `~/.claude` | `CLAUDE_CONFIG_DIR` | `claude --resume <id>`, in the session's folder; not subagents |
| Codex | `~/.codex` | `CODEX_HOME` | `codex resume <id>`; archived ones after `codex unarchive <id>` |
| OpenCode | `~/.local/share/opencode/opencode.db`, on all systems | `XDG_DATA_HOME`, `OPENCODE_DB` | `opencode --session <id>` |
| Zed | `threads/threads.db` in `~/.local/share/zed`, `~/Library/Application Support/Zed`, `%LOCALAPPDATA%\Zed` | `XDG_DATA_HOME` (Linux) | only in Zed itself |

## One agent

```python
from pathlib import Path

from tracestore import ToolCall, claude, codex, zed

paths = list(Path("~/.claude/projects").expanduser().glob("*/*.jsonl"))

for info in claude.session_infos(paths, limit=10):  # The last active first
    print(info.updated_at, info.cwd, info.title, info.message_count)

session = claude.read(paths[0])
for message in session.messages:
    for part in message.parts:
        match part:
            case ToolCall(name=name, args=args):
                print(name, args)

for found in claude.read_many(paths, mentions="race condition").sessions:
    print(found.key)

rollouts = codex.rollouts(Path("~/.codex").expanduser())
for thread in codex.thread_infos(rollouts, limit=10):
    print(thread.updated_at, thread.cwd, thread.title)

db = Path("~/.local/share/zed/threads/threads.db").expanduser()
threads = zed.threads(db, limit=20)
batch = zed.read_many(db, [thread.id for thread in threads])
```

Every function blocks, with the interpreter released: call it in a thread from async code
(`asyncio.to_thread`). Times must have a time zone. Python >= 3.14, free-threaded builds too.

| | `claude` | `codex` | `antigravity` | `opencode` | `zed` |
| --- | --- | --- | --- | --- | --- |
| Takes | paths | paths | folders, paths | the database | the database |
| One session | `read` | `read` | `read` | `read` | `read` |
| Several, filtered by text, role, time | `read_many` | `read_many` | `read_many` | `read_many` | `read_many` |
| List | `session_infos`, `by_start` | `rollouts`, `thread_infos` | `conversations`, `conversation`, `scan` | `sessions` | `threads` |
| Token usage | `usage` (by hour, model) | `usage` (by hour, model) | `usage` (by hour, model) | `usage` (by hour, model) | `usage` (by thread) |
| A message by ID | `find_message` | `find_message` | `find_message` | `find_message` | `find_message` |
| A message and those before it | `ancestry` | | | | |
| Transcripts with a text anywhere | `containing` | | | | |

In Rust:

```rust
use tracestore::{MessageFilter, claude};

let session = claude::read("session.jsonl".as_ref())?;
let filter = MessageFilter { contains: Some("TODO".into()), ..Default::default() };
let batch = claude::read_many(&paths, &filter);
```

## What you get

- **The whole conversation.** For Claude Code, `sessions` follows the links back across
  compactions, with the summaries and each message where it was said. `claude.read` and
  `claude.read_many` start at the last compaction with its summary and the messages it kept.
  Both leave out rewound branches and put parallel tool calls and their results back in order.
  Codex' and OpenCode's
  sessions are read as these show them: with what is from before a compaction, without turns that
  were taken back, and without what the agent sends the model in the user's name (instructions,
  the environment, notices). A fork of a Codex thread has the turns of its source.
  Antigravity doesn't say which call a tool's result is for: they are matched by their order.
- **One broken line, message or thread hides no other.** Broken lines are counted
  (`Session.skipped`), sessions that can't be read are in `Batch.errors`.
- **Token counts as stored.** `Usage.input` leaves out what was read from or written to the
  cache. A response counts once, although it can be on several lines, and in the session it was
  made in, not in forks of it.
- **Tool arguments as stored**, integers and floats apart.
