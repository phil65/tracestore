"""Codex' threads: ``~/.codex/sessions/<year>/<month>/<day>/rollout-<time>-<thread ID>.jsonl``.

What is read is the thread as Codex shows it: every turn, also from before a compaction, without
those taken back and without the instructions and notices Codex sends in the user's name.

A turn is a prompt (``<turn ID>-user``) and an answer (``<turn ID>-assistant``) with all its tool
calls and results, in order. If more was said during a turn, ``-user-2``, ``-assistant-2`` and so
on follow. Turns of old threads have no ID: theirs is ``rollout-<line>``, unique in the thread.
"""

from typing import TYPE_CHECKING, Literal

from tracestore import _tracestore

if TYPE_CHECKING:
    from collections.abc import Sequence
    from datetime import datetime
    from os import PathLike
    from pathlib import Path

    from tracestore._tracestore import Batch, CodexThread, Message, Session, UsageRow

    type StrPath = str | PathLike[str]

_native = _tracestore.codex


def rollouts(home: StrPath, *, archived: bool = True) -> list[Path]:
    """The current file of every thread, the last created first.

    Args:
        home: Codex' folder, ``~/.codex``
        archived: Also those of archived threads

    Raises:
        OSError: If a folder can't be listed (it is fine if there is none)
    """
    return _native.rollouts(home, archived=archived)


def thread_infos(
    paths: Sequence[StrPath], *, cwd: str | None = None, limit: int | None = None
) -> list[CodexThread]:
    """The threads that have a prompt, the last active first. Only the ends of files are read.

    Args:
        paths: The rollouts
        cwd: Only threads started in this directory
        limit: At most this many
    """
    return _native.thread_infos(paths, cwd=cwd, limit=limit)


def read(path: StrPath) -> Session:
    """Read a thread. A fork has the turns of its source, if that one's file is still there.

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
    """Read several threads in parallel (see :func:`tracestore.claude.read_many`)."""
    return _native.read_many(
        paths, mentions=mentions, contains=contains, role=role, since=since, until=until
    )


def find_message(paths: Sequence[StrPath], id: str) -> tuple[Path, Message] | None:  # noqa: A002
    """A message by its ID, with the rollout it is in: the first of ``paths`` that has it."""
    return _native.find_message(paths, id)


def usage(paths: Sequence[StrPath], since: datetime) -> list[UsageRow]:
    """The tokens used since a time, by hour and model.

    What a fork has from its source counts only there. Files that can't be read are left out.
    """
    return _native.usage(paths, since)
