# AGENTS.md (`tracestore`)

## Overview

Readers for the conversations that coding agents keep on disk, for Rust and Python. Made to
replace the parsing in agentpool's storage providers (`agentpool_storage/claude_provider`,
`zed_provider`), where `trace_messages.py` turns the messages into `ChatMessage`s. The README is
the user documentation.

Decided by the owner: **readers only, no database or index**. What the readers don't know about
belongs in the consumer: pydantic-ai types, model name normalisation, which files there are.

## Layout

- `crates/tracestore/`: the library.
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
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test -p tracestore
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
- The interpreter is released while reading (`py.detach`).
- **A prefilter on raw JSON only uses what a match implies**: escapes can hide a text. IDs are
  searched raw only if no writer escapes them (`with_id`); `containing` is the raw search itself.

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
| Zed threads | <https://github.com/zed-industries/zed> (`crates/agent/src/db.rs`, `thread.rs`) | `.repodeck.toml`, reads 0.1.0 and 0.2.0 | `zed.rs` | `DbThread::VERSION` |

## Releasing

One version for both crates: `[workspace.package] version` in `Cargo.toml`.
Bump, `cargo update -w`, commit, tag `vX.Y.Z`, push, publish a GitHub release for the tag: that
runs `release_python.yml` (PyPI, Trusted Publishing) and `release_crates.yml` (crates.io, OIDC).
Releasing needs the owner's OK. agentpool depends on this package: check its storage tests first.
