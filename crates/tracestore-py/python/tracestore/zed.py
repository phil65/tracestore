"""Zed's agent threads: ``~/.local/share/zed/threads/threads.db`` (read-only)."""

from typing import TYPE_CHECKING, Literal

from tracestore import _tracestore

if TYPE_CHECKING:
    from collections.abc import Sequence
    from datetime import datetime
    from os import PathLike

    from tracestore._tracestore import Batch, Message, Session, ThreadInfo, ThreadUsage

    type StrPath = str | PathLike[str]

_native = _tracestore.zed


def threads(
    db: StrPath, *, since: datetime | None = None, limit: int | None = None
) -> list[ThreadInfo]:
    """The threads, the last updated first. An empty list if there is no database.

    Raises:
        OSError: If the database can't be read (that goes for every function here)
    """
    return _native.threads(db, since=since, limit=limit)


def read(db: StrPath, id: str) -> Session | None:  # noqa: A002
    """Read a thread, None if there is none with this ID."""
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
    """Read several threads in parallel (see :func:`tracestore.claude.read_many`).

    Without a filter, threads without messages are among them.
    """
    return _native.read_many(
        db, ids, mentions=mentions, contains=contains, role=role, since=since, until=until
    )


def find_message(
    db: StrPath,
    id: str,  # noqa: A002
    *,
    thread: str | None = None,
) -> tuple[str, Message] | None:
    """A message by its ID, with its thread's. Only ``thread`` is searched if given."""
    return _native.find_message(db, id, thread=thread)


def usage(db: StrPath, *, since: datetime | None = None) -> list[ThreadUsage]:
    """What the threads used that were updated since a time (all without one)."""
    return _native.usage(db, since=since)
