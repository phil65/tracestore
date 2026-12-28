# AGENTS.md (`tracestore`)

## Overview

Readers for the conversations that coding agents keep on disk, for Rust and Python. Made to
replace the parsing in agentpool's storage providers (`agentpool_storage/claude_provider`,
`zed_provider`), where `trace_messages.py` turns the messages into `ChatMessage`s. The README is
the user documentation.

Decided by the owner: **readers only**: no database, index or cache, nothing is written, and no MCP
server or command line program here. What belongs here since December 2026, because several programs
need it (agentpool-mcp in agentpool-rs, agentpool): where the agents keep their files, and one layer
over all of them. What stays in the consumer: pydantic-ai types, model name normalisation.

## Layout

- `crates/tracestore/`: the library.
  - `stores`: the agents and their own places.
  - `sessions/`: all agents at once. `list` (which sessions there are, without reading them),
    `ordered` (work on many in parallel, results in order), `mod` (filter, search, read, tokens),
    `query` (jq over them, feature `jq`).
  - `json`: the types as JSON (`Serialize`), the shape in the README. `jq/`: filters that can be
    stopped, and `value` between our types and jq's.
  - `acp/`: a session as ACP v2 notifications (feature `acp`), with the types of
    `agent-client-protocol-schema`, the crate agentpool-rs uses (keep the major version in step).
    `tools` knows what the tools of Claude Code and Codex do, `patch` makes Git patches of edits.
  - `model`: `Session`, `Message`, `Part`, `Content`, `Usage`, `MessageFilter` (and `Matcher`,
    its prepared form: text is checked before a message is converted).
  - `text`: case-insensitive search as Python's `casefold` does it, times, base64, half surrogates.
  - `de`: deserializers that take a field of another type as missing.
  - `claude/`: `raw` (the lines' shapes), `thread` (which lines are the conversation), `convert`
    (lines to messages), `title`, `info` (lists from the ends of files), `mod` (public functions).
  - `codex/`: `files` (names, folders, packed files, thread names), `raw` (the lines' shapes),
    `context` (user messages that aren't the user's), `thread` (lines to turns, tokens), `mod`.
  - `antigravity/`: `index` (the list of conversations: SQLite index plus the folders of
    transcripts), `transcript` (steps to messages, counts, tokens), `mod`.
  - `opencode`, `zed`: everything of the two; `sqlite` is what the databases' readers share.
  - `tests/`: end to end, on transcripts and databases they write.
- `crates/tracestore-py/`: PyO3 bindings, PyPI `tracestore`. `python/tracestore/<agent>.py`
  hold signatures and docstrings, `_tracestore.pyi` the classes; keep the stubs in step with
  `src/types.rs`. abi3 wheels for CPython >= 3.14 plus free-threaded ones.

## Commands

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test -p tracestore --all-features
cargo check -p tracestore                       # without the features
cd crates/tracestore-py && uv sync && uv run pytest -q
uv sync --reinstall-package tracestore          # after Rust changes
uvx ruff format crates/tracestore-py && uvx ruff check crates/tracestore-py
cd crates/tracestore-py && uvx ty check python tests --python .venv
```

A release build compiles SQLite and takes minutes; debug builds are enough for correctness.

## Invariants

- **The formats belong to others and change.** A field of an unexpected type counts as missing
  (`de`), an unknown message kind is skipped and counted, a broken line, document or column
  hides nothing else. Only a file or database that can't be read is an error.
- **Lists and counts don't parse whole files** where the ends or a jsonlscan query are enough.
  A filter that can rule out a file or message applies before the conversion.
- **Nothing is written**, and a database is opened read-only as the live one it is (the agent may
  be writing, so no `immutable`).
- **All agents at once**: what can fail for one store or session is an error next to the others'
  results. Work goes from the last active session on, in rayon's pool, a few sessions ahead of the
  first unfinished one and with a limit on the bytes in memory (`ordered`): so a limit stops early
  and the result doesn't depend on timing. No blocking and no loops over items in its tasks: a
  thread that waits for a part of a file can run the next task.
- **A jq filter can't run away**: jaq asks `Data::lut` at every step, where the time, the cancel flag
  and the depth of the stack are looked at; it is left by unwinding (so no `panic = "abort"` in
  programs that use it). A native of jaq's that loops without steps has to be replaced (`range`;
  look for others when updating jaq). Not limited: memory, values nested a million levels deep.
- **jq gets what `Serialize` gives** (`the_input_is_the_session_as_json`), without a way over text.
- **An ID is what the agent takes to resume a session**, never a path.
- The interpreter is released while reading (`py.detach`).
- **A prefilter on raw JSON only uses what a match implies**: escapes can hide a text. IDs are
  searched raw only if no writer escapes them (`with_id`); `containing` is the raw search itself.
  `RawText` looks for the longest piece of a text that no writer escapes, and passes a Codex
  thread that has a part of its text in another file.
- **OpenCode's database has secrets** (`credential`, `account`, `env_secret`, ...): only
  `session_v2`, `session_message`, `session_part` and `blob` are read, columns by name.
- **Codex' items are the truth, its events are not**: every version writes `response_item`, which
  events exist changes. Turn IDs, rollbacks and token counts are only in events and records.

## Specs

| Spec | URL | Targets | Code | Update check |
| --- | --- | --- | --- | --- |
| Claude Code transcripts | none published | Claude Code of December 2026 | `claude/` | compare with new transcripts; `clawd-code-sdk` models |
| Antigravity transcripts | none published | Antigravity of December 2026 | `antigravity/` | the index' columns, new step types in transcripts |
| Codex rollouts | <https://github.com/openai/codex> (`codex-rs/history`, `codex-rs/rollout`, `core/src/session/rollout_reconstruction.rs`, `core/src/context/contextual_user_message.rs`) | `.repodeck.toml`, reads 0.42 and later | `codex/` | `RolloutItem`, `ResponseItem`, `RolloutFileName`, `CONTEXTUAL_USER_FRAGMENT_MATCHERS` |
| OpenCode sessions | <https://github.com/anomalyco/opencode> (`packages/core/src/session/{sql,history,blob}.ts`, `packages/schema/src/session-message.ts`) | `.repodeck.toml` | `opencode.rs` | the tables and `SessionMessage.Info` |
| Agent Client Protocol v2 | <https://github.com/agentclientprotocol/agent-client-protocol> (`schema`, `docs/protocol/v2`) | `agent-client-protocol-schema` in `Cargo.toml`, a draft (`unstable_protocol_v2`) | `acp/` | `SessionUpdate`, `ToolCallUpdate`, `Diff` |
| Zed threads | <https://github.com/zed-industries/zed> (`crates/agent/src/db.rs`, `thread.rs`) | `.repodeck.toml`, reads 0.1.0 and 0.2.0 | `zed.rs` | `DbThread::VERSION` |

Where the agents look (`stores.rs`), as checked in December 2026: Claude Code's own help
(`$CLAUDE_CONFIG_DIR or ~/.claude`), `codex-rs/utils/home-dir`, OpenCode's
`packages/cli/src/database-path.ts` and `packages/util/src/global-roots.ts`, Zed's
`crates/paths/src/paths.rs`. `agy` has no variable for its folder.

## Releasing

One version for both crates: `[workspace.package] version` in `Cargo.toml`.
Bump, `cargo update -w`, commit, tag `vX.Y.Z`, push, publish a GitHub release for the tag: that
runs `release_python.yml` (PyPI, Trusted Publishing) and `release_crates.yml` (crates.io, OIDC).
Releasing needs the owner's OK. agentpool depends on this package: check its storage tests first.
