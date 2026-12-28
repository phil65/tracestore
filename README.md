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

- **The conversation as it is now.** A Claude Code transcript is a tree in a log: rewound
  branches are left out, a compaction starts the conversation anew (with the messages it kept),
  and parallel tool calls and their results are put back in order. Codex' and OpenCode's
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
