"""Antigravity's conversations: of the desktop app and of the ``agy`` CLI.

They are in ``~/.gemini/antigravity`` and ``~/.gemini/antigravity-cli``, each with an index
(``conversation_summaries.db``) and a transcript for each conversation. All answers of the
model between two prompts are one message. Message IDs are ``<conversation ID>:<step>``.
"""

from typing import TYPE_CHECKING, Literal

from tracestore import _tracestore

if TYPE_CHECKING:
    from collections.abc import Sequence
    from datetime import datetime
    from os import PathLike

    from tracestore._tracestore import (
        Batch,
        ConversationInfo,
        Message,
        Session,
        TranscriptScan,
        UsageRow,
    )

    type StrPath = str | PathLike[str]

_native = _tracestore.antigravity


def conversations(
    roots: Sequence[StrPath],
) -> tuple[list[ConversationInfo], list[tuple[str, str]]]:
    """The conversations in these folders, the last updated first, each once.

    Also those of subagents, those that no index has (run with the SDK) and those without a
    transcript. Second, the indexes that couldn't be read, with why.
    """
    return _native.conversations(roots)


def conversation(roots: Sequence[StrPath], id: str) -> ConversationInfo | None:  # noqa: A002
    """A conversation by its ID. None if there is none."""
    return _native.conversation(roots, id)


def read(path: StrPath) -> Session:
    """Read a transcript.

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
    """Read several transcripts in parallel (see :func:`tracestore.claude.read_many`)."""
    return _native.read_many(
        paths, mentions=mentions, contains=contains, role=role, since=since, until=until
    )


def find_message(roots: Sequence[StrPath], id: str) -> tuple[str, Message] | None:  # noqa: A002
    """A message by its ID, with its conversation's.

    Raises:
        OSError: If the conversation's transcript can't be read
    """
    return _native.find_message(roots, id)


def scan(paths: Sequence[StrPath]) -> list[TranscriptScan | None]:
    """Counts and times of transcripts, without converting them. None for one without steps."""
    return _native.scan(paths)


def usage(paths: Sequence[StrPath], since: datetime) -> list[UsageRow]:
    """The tokens used since a time, by hour and model. What a compaction used has no model.

    Files that can't be read are left out.
    """
    return _native.usage(paths, since)
