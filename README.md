# tracestore

Fast readers for the conversations coding agents keep on disk, written in Rust, with Python
bindings. So far:

| Agent | Where | Module |
| --- | --- | --- |
| Claude Code | `~/.claude/projects/<project>/<session>.jsonl` | `claude` |
| Zed | `~/.local/share/zed/threads/threads.db` | `zed` |

Both read into the same classes: a `Session` with `Message`s, whose `parts` are text, thinking,
tool calls, tool results and files. There is no index, cache or database of its own, and the
agents' files are only read.

## Install

```bash
uv add tracestore      # or: pip install tracestore
cargo add tracestore
```

## Python

```python
from pathlib import Path

from tracestore import ToolCall, claude, zed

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

db = Path("~/.local/share/zed/threads/threads.db").expanduser()
threads = zed.threads(db, limit=20)
batch = zed.read_many(db, [thread.id for thread in threads])
```

Every function blocks, with the interpreter released: call it in a thread from async code
(`asyncio.to_thread`). Times must have a time zone. Python >= 3.14, free-threaded builds too.

| | `claude` (takes paths) | `zed` (takes the database) |
| --- | --- | --- |
| One session | `read` | `read` |
| Several, filtered by text, role, time | `read_many` | `read_many` |
| List | `session_infos`, `by_start` | `threads` |
| Token usage | `usage` (by hour and model) | `usage` (by thread) |
| A message by ID | `find_message` | `find_message` |
| A message and those before it | `ancestry` | |
| Transcripts with a text anywhere | `containing` | |

## What you get

- **The conversation as it is now.** A Claude Code transcript is a tree in a log: rewound
  branches are left out, a compaction starts the conversation anew (with the messages it kept),
  and parallel tool calls and their results are put back in order.
- **One broken line, message or thread hides no other.** Broken lines are counted
  (`Session.skipped`), sessions that can't be read are in `Batch.errors`.
- **Token counts as stored.** `Usage.input` leaves out what was read from or written to the
  cache. `claude.usage` counts a response once, although it can be on several lines.
- **Tool arguments as stored**, integers and floats apart.

## Rust

```rust
use tracestore::{MessageFilter, claude};

let session = claude::read("session.jsonl".as_ref())?;
let filter = MessageFilter { contains: Some("TODO".into()), ..Default::default() };
let batch = claude::read_many(&paths, &filter);
```
