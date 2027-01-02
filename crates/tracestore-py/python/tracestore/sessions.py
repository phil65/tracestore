"""The sessions of all agents at once, in one form.

A store is a place with the sessions of an agent: :func:`stores` has the agents' own. What can't
be read, a store or a session, is in ``errors`` next to what the others have.
"""

from typing import TYPE_CHECKING, Any, Literal

from tracestore import _tracestore

if TYPE_CHECKING:
    from collections.abc import Collection, Iterable, Sequence
    from datetime import datetime
    from os import PathLike

    from tracestore._tracestore import (
        Agent,
        AgentSession,
        AgentUsage,
        Found,
        Outputs,
        Session,
        Store,
    )

    type StrPath = str | PathLike[str]

_native = _tracestore.sessions


def stores(agents: Collection[Agent] | None = None) -> list[Store]:
    """The agents' own places on this computer, without those of agents that aren't there.

    The environment variables that move them count: ``CLAUDE_CONFIG_DIR``, ``CODEX_HOME``,
    ``OPENCODE_DB`` and, for OpenCode and Zed, ``XDG_DATA_HOME``.

    Args:
        agents: Only those of these
    """
    return [store for store in _native.stores() if agents is None or store.agent in agents]


def find(
    *,
    stores: Iterable[Store] | None = None,
    ids: Sequence[str] = (),
    folder: StrPath | None = None,
    since: datetime | None = None,
    until: datetime | None = None,
    text: str | None = None,
    role: Literal["user", "assistant"] | None = None,
    tools: bool = False,
    subagents: bool = False,
    offset: int = 0,
    limit: int | None = None,
    count: bool = True,
    timeout: float | None = None,
) -> Found[AgentSession]:
    """The sessions that match, the last active first.

    What can rule out a session without reading it comes first. Sessions are only read until
    the limit is reached.

    Args:
        stores: Where to look, by default in :func:`stores`
        ids: Only these sessions, subagents among them
        folder: Only sessions started in this folder or one in it
        since: Only sessions that were active since; with a text, those that have it in a
            message from this time on
        until: The same for the time before
        text: Only sessions with this text, in any case: in what was said and thought, or in
            the title. ``matches`` has the first messages with it
        role: Look for the text in the messages of this one only
        tools: Look for the text in the names, arguments and results of tools, too
        subagents: Also the sessions of subagents
        offset: Leave out this many of the sessions found
        limit: At most this many after those
        count: Count the messages, which reads the sessions that are returned. With a text,
            they are always counted
        timeout: Stop after these seconds, with what was found until then
    """
    filters = dict(
        ids=ids,
        folder=folder,
        since=since,
        until=until,
        text=text,
        role=role,
        tools=tools,
        subagents=subagents,
        offset=offset,
        limit=limit,
        timeout=timeout,
    )
    return _native.find(_places(stores), filters, count)


def query(
    jq: str,
    *,
    stores: Iterable[Store] | None = None,
    ids: Sequence[str] = (),
    folder: StrPath | None = None,
    since: datetime | None = None,
    until: datetime | None = None,
    text: str | None = None,
    role: Literal["user", "assistant"] | None = None,
    tools: bool = False,
    subagents: bool = False,
    offset: int = 0,
    limit: int | None = None,
    timeout: float = 60,
    outputs: int = 1000,
    size: int = 1 << 20,
) -> Found[Outputs]:
    """Run a jq filter on each session that matches, the last active first.

    Its input is a session as JSON: the fields of :class:`AgentSession`, and ``messages``,
    ``usage`` and ``skipped`` of :class:`Session`. Parts of messages are objects with a ``type``
    (``text``, ``thinking``, ``tool_call``, ``tool_result``, ``content``), and so is the content of
    results and prompts (``text``, ``binary`` with its ``size``, ``url``, ``file_ref``). What isn't
    known is left out.

    Sessions without an output are left out. An error in one session ends only its own outputs,
    and is in ``errors``.

    Args:
        jq: The filter. ``env``, ``input``, ``debug``, ``halt`` and modules aren't there
        stores: As for :func:`find`, like all others up to ``offset``
        ids: Only these sessions, subagents among them
        folder: Only sessions started in this folder or one in it
        since: Only sessions that were active since
        until: Only sessions that were active before
        text: Only sessions with this text
        role: Look for the text in the messages of this one only
        tools: Look for the text in the names, arguments and results of tools, too
        subagents: Also the sessions of subagents
        offset: Leave out this many of the sessions
        limit: Look at no more sessions than this
        timeout: Stop after these seconds, with the outputs until then
        outputs: Stop after this many outputs
        size: Stop when the outputs are larger than this, in bytes of JSON

    Raises:
        ValueError: If the filter can't be compiled, with the place
    """
    filters = dict(
        ids=ids,
        folder=folder,
        since=since,
        until=until,
        text=text,
        role=role,
        tools=tools,
        subagents=subagents,
        offset=offset,
        limit=limit,
        timeout=timeout,
    )
    return _native.query(_places(stores), jq, filters, outputs, size)


def read(session: AgentSession) -> Session:
    """Read the whole session, including what came before a compaction.

    Raises:
        OSError: If it can't be read, or isn't there any more
    """
    return _native.read(session)


def replay(session: AgentSession) -> list[dict[str, Any]]:
    """A session as messages of the Agent Client Protocol (ACP), version 2.

    These are the parameters of the ``session/update`` notifications that an agent sends for
    ``session/resume`` with ``replayFrom: start``: messages and thoughts, tool calls with their
    results, then ``replay_complete`` and the state ``idle``. The file, search and command tools
    of Claude Code and Codex have a kind, a title, locations and diffs. The time, model and tokens
    of a message are in ``_meta`` (``tracestore/timestamp`` and so on).

    Raises:
        OSError: If it can't be read, or isn't there any more
    """
    return _native.replay(session)


def usage(since: datetime, *, stores: Iterable[Store] | None = None) -> Found[AgentUsage]:
    """The tokens used since a time, subagents included, by hour, agent and model.

    Zed only stores what a thread used in all: that counts in the hour the thread was last
    updated, with no number of responses.
    """
    return _native.usage(_places(stores), since)


def _places(given: Iterable[Store] | None) -> list[Store]:
    return _native.stores() if given is None else list(given)
