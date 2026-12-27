"""OpenCode's sessions (version 2): ``~/.local/share/opencode/opencode.db`` (read-only).

What is read is the session as OpenCode shows it: also what is from before a compaction, but not
what was reverted, nor the texts OpenCode adds for the model.
"""

from typing import TYPE_CHECKING, Literal

from tracestore import _tracestore

if TYPE_CHECKING:
    from collections.abc import Sequence
    from datetime import datetime
    from os import PathLike

    from tracestore._tracestore import Batch, Message, OpenCodeSession, Session, UsageRow

    type StrPath = str | PathLike[str]

_native = _tracestore.opencode


def sessions(
    db: StrPath, *, since: datetime | None = None, limit: int | None = None
) -> list[OpenCodeSession]:
    """The sessions, the last updated first. An empty list if there is no database.

    Raises:
        OSError: If the database can't be read (that goes for every function here)
    """
    return _native.sessions(db, since=since, limit=limit)


def read(db: StrPath, id: str) -> Session | None:  # noqa: A002
    """Read a session, None if there is none with this ID."""
    return _native.read(db, id)


def read_many(
    db: StrPath,
    ids: Sequence[str],
    *,
    mentions: str | None = None,
    contains: str | None = None,
    role: Literal["user", "assistant"] | None = None,
    since: datetime | None = None,
    until: datetime | None = None,
) -> Batch:
    """Read several sessions (see :func:`tracestore.claude.read_many`).

    Without a filter, sessions without messages are among them.
    """
    return _native.read_many(
        db, ids, mentions=mentions, contains=contains, role=role, since=since, until=until
    )


def find_message(db: StrPath, id: str) -> tuple[str, Message] | None:  # noqa: A002
    """A message by its ID, with its session's."""
    return _native.find_message(db, id)


def usage(db: StrPath, since: datetime) -> list[UsageRow]:
    """The tokens used since a time, by hour and model.

    What a fork has from its source counts only there.
    """
    return _native.usage(db, since)
