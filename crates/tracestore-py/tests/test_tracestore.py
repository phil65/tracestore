"""The bindings: classes, conversions and errors. What is read is tested in Rust."""

import base64
import json
import sqlite3
import threading
from contextlib import closing
from datetime import UTC, datetime
from typing import TYPE_CHECKING, Any

import pytest
import tracestore
from tracestore import Store, antigravity, claude, codex, opencode, sessions, zed

if TYPE_CHECKING:
    from pathlib import Path

PNG = b"\x89PNG\r\n\x1a\n" + b"\0" * 16


def _line(role: str, uuid: str, parent: str | None, content: Any, **message: Any) -> str:
    entry = {
        "type": role,
        "uuid": uuid,
        "parentUuid": parent,
        "sessionId": "s",
        "cwd": "/work",
        "timestamp": "2026-12-01T10:00:00.250Z",
        "message": {"role": role, "content": content, **message},
    }
    return json.dumps(entry) + "\n"


@pytest.fixture
def transcript(tmp_path: Path) -> Path:
    image = {
        "type": "image",
        "source": {
            "type": "base64",
            "media_type": "image/png",
            "data": base64.b64encode(PNG).decode(),
        },
    }
    args = {"n": 1, "x": 1.5, "none": None, "list": [True, "ü"]}
    call = {"type": "tool_use", "id": "c", "name": "grep", "input": args}
    result = {"type": "tool_result", "tool_use_id": "c", "content": "found", "is_error": True}
    usage = {
        "input_tokens": 1,
        "output_tokens": 2,
        "cache_read_input_tokens": 3,
        "cache_creation_input_tokens": 4,
    }
    path = tmp_path / "s.jsonl"
    path.write_text(
        _line("user", "u1", None, [{"type": "text", "text": "Look"}, image])
        + _line("assistant", "a1", "u1", [call], id="m1", type="message", model="opus", usage=usage)
        + _line("user", "u2", "a1", [result]),
        encoding="utf-8",
    )
    return path


@pytest.fixture
def database(tmp_path: Path) -> Path:
    path = tmp_path / "threads.db"
    user = {"User": {"id": "u", "content": [{"Text": "Hello"}]}}
    thread = {
        "title": "T",
        "updated_at": "2026-12-01T10:00:00Z",
        "model": {"provider": "anthropic", "model": "opus"},
        "cumulative_token_usage": {"input_tokens": 5},
        "messages": [user],
    }
    rows = [("a", json.dumps(thread)), ("b", "{broken")]
    with closing(sqlite3.connect(path)) as db:
        db.execute(
            "CREATE TABLE threads"
            " (id TEXT, summary TEXT, updated_at TEXT, data_type TEXT, data BLOB)"
        )
        db.executemany(
            "INSERT INTO threads VALUES (?, 'T', '2026-12-01T10:00:00Z', 'json', ?)",
            [(thread_id, data.encode()) for thread_id, data in rows],
        )
        db.commit()
    return path


def test_a_transcripts_messages(transcript: Path) -> None:
    session = claude.read(transcript)
    assert session.key == str(transcript)
    prompt, answer, returned = session.messages
    assert (prompt.author, answer.author, returned.author) == (None, "agent", "program")
    assert (prompt.id, prompt.parent_id, prompt.role) == ("u1", None, "user")
    assert prompt.timestamp == datetime(2026, 12, 1, 10, 0, 0, 250_000, tzinfo=UTC)
    text, content = prompt.parts
    assert isinstance(text, tracestore.Text)
    assert text.text == "Look"
    assert isinstance(content, tracestore.Content)
    [image] = content.items
    assert isinstance(image, tracestore.Binary)
    assert (image.media_type, image.data) == ("image/png", PNG)
    [call] = answer.parts
    match call:
        case tracestore.ToolCall(call_id, name, args):
            assert (call_id, name) == ("c", "grep")
            assert args["n"] == 1
            assert args["list"] == [True, "ü"]
            assert args["none"] is None
        case _:
            pytest.fail(repr(call))
    assert (answer.model, answer.parent_id) == ("opus", "u1")
    usage = answer.usage
    assert (usage.input, usage.output, usage.cache_read, usage.cache_write) == (1, 2, 3, 4)
    [result] = returned.parts
    assert isinstance(result, tracestore.ToolResult)
    assert (result.name, result.content, result.is_error) == ("grep", ["found"], True)
    assert repr(result).startswith("ToolResult(call_id='c', name='grep'")


def test_lists_and_searches_transcripts(transcript: Path) -> None:
    paths = [transcript, transcript.with_name("missing.jsonl")]
    [info] = claude.session_infos(paths)
    assert (info.path, info.cwd, info.message_count) == (transcript, "/work", 3)
    assert claude.session_infos(paths, cwd="/other") == []
    assert dict(claude.by_start(paths)) == {
        transcript: datetime(2026, 12, 1, 10, 0, 0, 250_000, tzinfo=UTC),
        paths[1]: None,
    }
    [(broken, _)] = claude.read_many(paths).errors
    assert broken == str(paths[1])
    assert claude.containing(paths, '"a1"') == [transcript]
    found = claude.find_message(paths, "a1")
    assert found is not None
    assert (found[0], found[1].id) == (transcript, "a1")
    assert claude.find_message(paths, "nope") is None
    assert [m.id for _, m in claude.ancestry(paths, "a1")] == ["u1", "a1"]
    [row] = claude.usage(paths, datetime(2026, 1, 1, tzinfo=UTC))
    assert (row.hour, row.model, row.responses, row.usage.output) == ("2026-12-01T10", "opus", 1, 2)
    [session] = claude.read_many(paths, mentions="LOOK").sessions
    assert len(session.messages) == 3
    [session] = claude.read_many(paths, contains="Look", role="user").sessions
    assert [m.id for m in session.messages] == ["u1"]
    assert claude.read_many(paths, contains="look").sessions == []


def test_threads(database: Path) -> None:
    assert {(t.id, t.title) for t in zed.threads(database)} == {("a", "T"), ("b", "T")}
    assert zed.threads(database, since=datetime(2026, 12, 2, tzinfo=UTC)) == []
    batch = zed.read_many(database, ["a", "b", "missing"])
    [session] = batch.sessions
    assert (session.key, session.messages[0].text) == ("a", "Hello")
    [(broken, message)] = batch.errors
    assert broken == "b"
    assert message
    assert zed.read(database, "missing") is None
    [row] = zed.usage(database)
    assert (row.id, row.model, row.message_count, row.usage.input) == ("a", "anthropic:opus", 1, 5)
    found = zed.find_message(database, "u")
    assert found is not None
    assert found[0] == "a"


def test_codex_threads(tmp_path: Path) -> None:
    folder = tmp_path / "sessions/2026/12/01"
    folder.mkdir(parents=True)
    thread = "01a00000-0000-7000-8000-000000000001"
    path = folder / f"rollout-2026-12-01T10-00-00-{thread}.jsonl"
    text = [{"type": "input_text", "text": "Look"}]
    lines: list[tuple[str, dict[str, Any]]] = [
        ("session_meta", {"id": thread, "cwd": "/work", "timestamp": "2026-12-01T10:00:00Z"}),
        ("event_msg", {"type": "task_started", "turn_id": "t"}),
        ("turn_context", {"model": "gpt"}),
        ("response_item", {"type": "message", "role": "user", "content": text}),
        ("response_item", {"type": "function_call", "name": "f", "arguments": "[1]"}),
        ("token_usage_record", {"usage": {"input_tokens": 3, "output_tokens": 1}}),
    ]
    time = "2026-12-01T10:00:00.250Z"
    dumped = [json.dumps({"timestamp": time, "type": t, "payload": p}) for t, p in lines]
    path.write_text("\n".join(dumped), encoding="utf-8")

    assert codex.rollouts(tmp_path) == [path]
    assert codex.rollouts(tmp_path / "none", archived=False) == []
    [info] = codex.thread_infos([path], cwd="/work", limit=1)
    assert (info.id, info.path, info.title, info.parent_id) == (thread, path, "Look", None)
    assert repr(info).startswith("CodexThread(")
    session = codex.read(path)
    assert [m.id for m in session.messages] == ["t-user", "t-assistant"]
    [call] = session.messages[1].parts
    assert isinstance(call, tracestore.ToolCall)
    assert call.args == {"arguments": "[1]"}
    assert codex.read_many([path], mentions="look").sessions[0].key == str(path)
    found = codex.find_message([path], "t-user")
    assert found is not None
    assert (found[0], found[1].text) == (path, "Look")
    [row] = codex.usage([path], datetime(2026, 1, 1, tzinfo=UTC))
    assert (row.model, row.responses, row.usage.input) == ("gpt", 1, 3)


def test_opencode_sessions(tmp_path: Path) -> None:
    path = tmp_path / "opencode.db"
    assert opencode.sessions(path) == []
    with closing(sqlite3.connect(path)) as db:
        db.execute(
            "CREATE TABLE session_v2 (id, title, directory, parent_id, fork_session_id, model,"
            " revert, time_created, time_updated, time_archived, cost, tokens_input,"
            " tokens_output, tokens_reasoning, tokens_cache_read, tokens_cache_write)"
        )
        db.execute(
            "INSERT INTO session_v2 (id, title, time_created, time_updated, cost)"
            " VALUES ('s', 'T', 1796119200000, 1796119200000, 0.5)"
        )
        db.execute("CREATE TABLE session_message (id, session_id, type, seq, time_created, data)")
        answer = {"content": [{"type": "text", "text": "Hi"}], "tokens": {"input": 3}}
        db.execute(
            "INSERT INTO session_message VALUES ('m', 's', 'assistant', 0, 1796119200000, ?)",
            [json.dumps(answer)],
        )
        db.commit()
    [info] = opencode.sessions(path, limit=1)
    assert (info.id, info.title, info.cost, info.usage.input) == ("s", "T", 0.5, 0)
    assert info.created_at == datetime(2026, 12, 1, 10, tzinfo=UTC)
    assert opencode.read(path, "none") is None
    session = opencode.read(path, "s")
    assert session is not None
    assert session.messages[0].text == "Hi"
    assert len(opencode.read_many(path, ["s"], contains="Hi").sessions) == 1
    found = opencode.find_message(path, "m")
    assert found is not None
    assert found[0] == "s"
    [row] = opencode.usage(path, datetime(2026, 1, 1, tzinfo=UTC))
    assert (row.hour, row.usage.input) == ("2026-12-01T10", 3)


def test_errors(tmp_path: Path, database: Path) -> None:
    with pytest.raises(FileNotFoundError):
        claude.read(tmp_path / "missing.jsonl")
    with pytest.raises(OSError, match="b"):
        zed.read(database, "b")
    not_a_database = tmp_path / "text.db"
    not_a_database.write_text("no database " * 100)
    with pytest.raises(OSError, match="not a database"):
        zed.threads(not_a_database)
    assert zed.threads(tmp_path / "missing.db") == []
    with pytest.raises(ValueError, match="role"):
        claude.read_many([], role="system")  # type: ignore[arg-type]  # ty:ignore[invalid-argument-type]


def test_times_need_a_time_zone(transcript: Path) -> None:
    with pytest.raises((TypeError, ValueError)):
        claude.usage([transcript], datetime(2026, 1, 1))


@pytest.mark.parametrize(
    ("value", "expected"),
    [
        ("18446744073709551615", 2**64 - 1),
        ("1800000", 1_800_000),
        ("1e400", float("inf")),
        ("[" * 200 + "]" * 200, None),
    ],
)
def test_odd_arguments_dont_lose_the_conversation(
    tmp_path: Path, value: str, expected: object
) -> None:
    call = {"type": "tool_use", "id": "c", "name": "n", "input": {"value": "VALUE"}}
    path = tmp_path / "s.jsonl"
    path.write_text(_line("assistant", "a1", None, [call]).replace('"VALUE"', value))
    [message] = claude.read(path).messages
    [part] = message.parts
    assert isinstance(part, tracestore.ToolCall)
    if expected is None:
        assert isinstance(part.args["value"], list)
    else:
        assert part.args["value"] == expected
        assert type(part.args["value"]) is type(expected)


def test_reads_in_several_threads(transcript: Path) -> None:
    results: list[int] = []

    def run() -> None:
        results.extend(len(claude.read(transcript).messages) for _ in range(20))

    threads = [threading.Thread(target=run) for _ in range(4)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    assert results == [3] * 80


def test_antigravity_conversations(tmp_path: Path) -> None:
    logs = tmp_path / "brain" / "c" / ".system_generated" / "logs"
    logs.mkdir(parents=True)
    path = logs / "transcript_full.jsonl"
    media = [{"mime_type": "video/mp4", "uri": "/a.mp4"}]
    at = {"created_at": "2026-12-01T10:00:00Z"}
    steps = [
        {"type": "USER_INPUT", "step_index": 0, "content": "Look", "media": media, **at},
        {"type": "PLANNER_RESPONSE", "step_index": 1, "content": "Hi", "input_tokens": 3, **at},
    ]
    path.write_text("".join(json.dumps(step) + "\n" for step in steps))
    [info], errors = antigravity.conversations([tmp_path])
    assert (info.id, info.title, info.transcript, errors) == ("c", "Look", path, [])
    assert antigravity.conversation([tmp_path], "d") is None
    prompt, answer = antigravity.read(path).messages
    [content] = prompt.parts
    assert isinstance(content, tracestore.Content)
    [text, video] = content.items
    assert isinstance(video, tracestore.Url)
    assert (text, video.kind, answer.parent_id) == ("Look", "video", "c:0")
    assert video.media_type == "video/mp4"
    assert len(antigravity.read_many([path], role="user").sessions[0].messages) == 1
    found = antigravity.find_message([tmp_path], "c:1")
    assert found is not None
    assert (found[0], found[1].text) == ("c", "Hi")
    [scan] = antigravity.scan([path])
    assert scan is not None
    assert (scan.steps, scan.messages) == (2, 2)
    [row] = antigravity.usage([path], datetime(2026, 1, 1, tzinfo=UTC))
    assert (row.model, row.usage.input) == (None, 3)


def test_who_wrote_a_prompt_before_compaction(tmp_path: Path) -> None:
    project = tmp_path / "projects" / "-work"
    project.mkdir(parents=True)
    path = project / "s.jsonl"
    prompt = json.loads(_line("user", "u", None, "Hello"))
    prompt.update(origin={"kind": "human"}, promptSource="typed")
    boundary = {
        "type": "system",
        "subtype": "compact_boundary",
        "uuid": "b",
        "parentUuid": None,
        "logicalParentUuid": "u",
    }
    summary = json.loads(_line("user", "s", "b", "Summary"))
    summary["isCompactSummary"] = True
    path.write_text("".join(json.dumps(it) + "\n" for it in [prompt, boundary, summary]))
    stores = [Store("claude", tmp_path)]
    [session] = sessions.find(stores=stores, text="Hello", role="user").results
    assert session.message_count == 2
    assert [m.author for m in sessions.read(session).messages] == ["person", "program"]
    query = '.messages[] | select(.author == "person") | .id'
    [output] = sessions.query(query, stores=stores).results
    assert output.values == ["u"]
    assert [m.id for m in claude.read(path).messages] == ["s"]
    assert not claude.read_many([path], mentions="Hello").sessions


def test_all_agents(transcript: Path, database: Path, tmp_path: Path) -> None:
    project = tmp_path / "claude" / "projects" / "-work"
    project.mkdir(parents=True)
    transcript.rename(project / "s.jsonl")
    stores = [Store("claude", tmp_path / "claude"), Store("zed", database)]
    found = sessions.find(stores=stores)
    assert found.stopped is None
    [(agent, place, _message)] = found.errors  # A broken thread
    assert (agent, place) == ("zed", "b")
    session, thread = found.results
    assert (session.agent, session.id, session.message_count) == ("claude", "s", 3)
    assert (thread.agent, thread.path) == ("zed", database)
    assert [m.id for m in sessions.read(session).messages] == ["u1", "a1", "u2"]

    found = sessions.find(stores=stores, text="LOOK", folder="/work", limit=1, timeout=60)
    [session] = found.results
    match session.matches:
        case [tracestore.Match(message_id, "user", _, excerpt)]:
            assert (message_id, excerpt) == ("u1", "Look")
        case other:
            pytest.fail(repr(other))
    assert sessions.find(stores=stores, text="found", ids=["s"], tools=True).results
    assert sessions.find(stores=stores, limit=1).stopped == "limit"

    rows = sessions.usage(datetime(2026, 12, 1, tzinfo=UTC), stores=stores).results
    assert [(row.agent, row.usage.input) for row in rows] == [("claude", 1), ("zed", 5)]

    calls = '.messages[].parts[] | select(.type == "tool_call") | {name, args}'
    found = sessions.query(calls, stores=stores, ids=["s"])
    [(name, values)] = [(it.session.id, it.values) for it in found.results]
    args = {"n": 1, "x": 1.5, "none": None, "list": [True, "ü"]}
    assert (name, values) == ("s", [{"name": "grep", "args": args}])
    updates = [it["update"] for it in sessions.replay(found.results[0].session)]
    kinds = [update["sessionUpdate"] for update in updates]
    assert kinds[1:4] == ["user_message", "tool_call_update", "tool_call_update"]
    assert updates[1]["content"][1]["mimeType"] == "image/png"
    assert (updates[2]["rawInput"], updates[3]["status"]) == (args, "failed")
    found = sessions.query("repeat(1)", stores=stores, outputs=3)
    assert ([it.values for it in found.results], found.stopped) == ([[1, 1, 1]], "size")
    assert sessions.query("last(repeat(1))", stores=stores, timeout=0.1).stopped == "timeout"
    with pytest.raises(ValueError, match=r"no filter foo/0 \(line 1, column 5\)"):
        sessions.query(".a |foo", stores=stores)


def test_stores(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    monkeypatch.setenv("CODEX_HOME", str(tmp_path))
    assert not sessions.stores(["codex"])
    (tmp_path / "sessions").mkdir()
    [store] = sessions.stores(["codex"])
    assert (store.agent, store.path) == ("codex", tmp_path)
    with pytest.raises(ValueError, match="no agent"):
        Store("gemini", tmp_path)  # ty: ignore[invalid-argument-type]
    with pytest.raises(ValueError, match="role must be"):
        sessions.find(stores=[store], role="system")  # ty: ignore[invalid-argument-type]
