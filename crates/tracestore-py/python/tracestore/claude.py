"""Claude Code's transcripts: ``~/.claude/projects/<project>/<session>.jsonl``."""

from typing import TYPE_CHECKING, Literal

from tracestore import _tracestore

if TYPE_CHECKING:
    from collections.abc import Sequence
    from datetime import datetime
    from os import PathLike
    from pathlib import Path

    from tracestore._tracestore import Batch, Message, Session, SessionInfo, UsageRow

    type StrPath = str | PathLike[str]

_native = _tracestore.claude


def read(path: StrPath) -> Session:
    """Read a session: the conversation as it is now, without what was rewound.

    Raises:
        OSError: If the file can't be read (broken lines are counted in ``skipped``)
    """
    return _native.read(path)


def read_many(
    paths: Sequence[StrPath],
    *,
    mentions: str | None = None,
    contains: str | None = None,
    role: Literal["user", "assistant"] | None = None,
    since: datetime | None = None,
    until: datetime | None = None,
) -> Batch:
    """Read several sessions in parallel, those without a (matching) message left out.

    Args:
        paths: The transcripts; the result has their order
        mentions: Only sessions with a message that has this text, in any case
        contains: Only messages with exactly this in their text
        role: Only messages of this role
        since: Only messages from this time on. Files that weren't modified since aren't read
        until: Only messages up to this time
    """
    return _native.read_many(
        paths, mentions=mentions, contains=contains, role=role, since=since, until=until
    )


def session_infos(
    paths: Sequence[StrPath], *, cwd: str | None = None, limit: int | None = None
) -> list[SessionInfo]:
    """The sessions that have messages, the last active first.

    Only the ends of a transcript are read, but for those returned: their messages are counted.

    Args:
        paths: The transcripts
        cwd: Only sessions started in this directory
        limit: At most this many
    """
    return _native.session_infos(paths, cwd=cwd, limit=limit)


def by_start(paths: Sequence[StrPath]) -> list[tuple[Path, datetime | None]]:
    """The transcripts with messages and when they started, the last started first.

    Those that can't be read are among them, without a time: reading them tells why.
    """
    return _native.by_start(paths)


def containing(paths: Sequence[StrPath], text: str) -> list[Path]:
    """The transcripts that have ``text`` in a line, as it is stored (with JSON's escapes)."""
    return _native.containing(paths, text)


def find_message(paths: Sequence[StrPath], id: str) -> tuple[Path, Message] | None:  # noqa: A002
    """A message by its ID, with the transcript it is in."""
    return _native.find_message(paths, id)


def ancestry(
    paths: Sequence[StrPath],
    id: str,  # noqa: A002
    *,
    start: StrPath | None = None,
) -> list[tuple[Path, Message]]:
    """A message and those it follows, the oldest first, each with its transcript.

    A chain can span transcripts: the first message of a fork follows one of its source.

    Args:
        paths: The transcripts to look in
        id: The message's ID
        start: The transcript to look in first
    """
    return _native.ancestry(paths, id, start=start)


def usage(paths: Sequence[StrPath], since: datetime) -> list[UsageRow]:
    """The tokens used since a time, by hour and model. A response counts once."""
    return _native.usage(paths, since)
