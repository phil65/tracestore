from datetime import datetime
from pathlib import Path
from typing import Any, Literal, final

antigravity: Any
claude: Any
codex: Any
opencode: Any
zed: Any

@final
class Text:
    __match_args__ = ("text",)
    @property
    def text(self) -> str: ...

@final
class Thinking:
    __match_args__ = ("text", "signature")
    @property
    def text(self) -> str: ...
    @property
    def signature(self) -> str | None: ...

@final
class ToolCall:
    __match_args__ = ("id", "name", "args")
    @property
    def id(self) -> str: ...
    @property
    def name(self) -> str: ...
    @property
    def args(self) -> dict[str, Any]: ...

@final
class ToolResult:
    """The result of a tool call. ``name`` is empty if the call isn't known."""

    __match_args__ = ("call_id", "name", "content", "is_error")
    @property
    def call_id(self) -> str: ...
    @property
    def name(self) -> str: ...
    @property
    def content(self) -> list[str | Binary | Url | FileRef]: ...
    @property
    def is_error(self) -> bool: ...

@final
class Content:
    """A prompt, or a piece of one, that isn't only text."""

    __match_args__ = ("items",)
    @property
    def items(self) -> list[str | Binary | Url | FileRef]: ...

@final
class Binary:
    """A file, decoded."""

    __match_args__ = ("media_type", "data")
    @property
    def media_type(self) -> str: ...
    @property
    def data(self) -> bytes: ...

@final
class Url:
    __match_args__ = ("kind", "url", "media_type")
    @property
    def kind(self) -> Literal["image", "audio", "video", "document"]: ...
    @property
    def url(self) -> str: ...
    @property
    def media_type(self) -> str | None:
        """If the agent stored it."""

@final
class FileRef:
    """A file the provider has, of which only the ID is stored."""

    __match_args__ = ("id", "name")
    @property
    def id(self) -> str: ...
    @property
    def name(self) -> str | None: ...

@final
class Usage:
    """Token counts. ``input`` leaves out what was read from or written to the cache."""

    __match_args__ = ("input", "output", "cache_read", "cache_write")
    @property
    def input(self) -> int: ...
    @property
    def output(self) -> int: ...
    @property
    def cache_read(self) -> int: ...
    @property
    def cache_write(self) -> int: ...

@final
class Message:
    """A message. ``text`` is for display; ``timestamp`` is None if it can't be read."""

    @property
    def id(self) -> str: ...
    @property
    def parent_id(self) -> str | None: ...
    @property
    def role(self) -> Literal["user", "assistant"]: ...
    @property
    def timestamp(self) -> datetime | None: ...
    @property
    def model(self) -> str | None: ...
    @property
    def stop_reason(self) -> str | None: ...
    @property
    def usage(self) -> Usage: ...
    @property
    def text(self) -> str: ...
    @property
    def parts(self) -> list[Text | Thinking | ToolCall | ToolResult | Content]: ...

@final
class Session:
    """A conversation with its messages, the oldest first.

    ``key`` is the transcript's path, or the ID in a database. ``usage`` is that of the whole
    session, what was rewound included. ``skipped`` counts lines that couldn't be read.
    """

    @property
    def key(self) -> str: ...
    @property
    def title(self) -> str | None: ...
    @property
    def started_at(self) -> datetime | None: ...
    @property
    def updated_at(self) -> datetime | None: ...
    @property
    def messages(self) -> list[Message]: ...
    @property
    def usage(self) -> Usage: ...
    @property
    def skipped(self) -> int: ...

@final
class Batch:
    """Several sessions, and ``(session, message)`` for each that couldn't be read."""

    @property
    def sessions(self) -> list[Session]: ...
    @property
    def errors(self) -> list[tuple[str, str]]: ...

@final
class SessionInfo:
    """What a transcript is about. ``message_count`` includes what was rewound."""

    @property
    def path(self) -> Path: ...
    @property
    def title(self) -> str | None: ...
    @property
    def cwd(self) -> str | None: ...
    @property
    def started_at(self) -> datetime | None: ...
    @property
    def updated_at(self) -> datetime | None: ...
    @property
    def message_count(self) -> int: ...

@final
class ThreadInfo:
    @property
    def id(self) -> str: ...
    @property
    def title(self) -> str: ...
    @property
    def created_at(self) -> datetime | None: ...
    @property
    def updated_at(self) -> datetime | None: ...
    @property
    def parent_id(self) -> str | None: ...

@final
class CodexThread:
    """What a thread of Codex' is about. ``title`` is its name, else the first prompt."""

    @property
    def id(self) -> str: ...
    @property
    def path(self) -> Path: ...
    @property
    def title(self) -> str | None: ...
    @property
    def cwd(self) -> str | None: ...
    @property
    def started_at(self) -> datetime | None: ...
    @property
    def updated_at(self) -> datetime | None: ...
    @property
    def parent_id(self) -> str | None: ...
    @property
    def forked_from(self) -> str | None: ...

@final
class OpenCodeSession:
    """A session of OpenCode's.

    ``cost`` is in US dollars; it and ``usage`` leave out what a fork has from its source.
    """

    @property
    def id(self) -> str: ...
    @property
    def title(self) -> str | None: ...
    @property
    def cwd(self) -> str | None: ...
    @property
    def created_at(self) -> datetime | None: ...
    @property
    def updated_at(self) -> datetime | None: ...
    @property
    def archived_at(self) -> datetime | None: ...
    @property
    def parent_id(self) -> str | None: ...
    @property
    def forked_from(self) -> str | None: ...
    @property
    def model(self) -> str | None: ...
    @property
    def usage(self) -> Usage: ...
    @property
    def cost(self) -> float: ...

@final
class UsageRow:
    """The responses of one model in one hour (``2026-12-24T08``, UTC)."""

    @property
    def hour(self) -> str: ...
    @property
    def model(self) -> str | None: ...
    @property
    def responses(self) -> int: ...
    @property
    def usage(self) -> Usage: ...

@final
class ThreadUsage:
    @property
    def id(self) -> str: ...
    @property
    def updated_at(self) -> datetime | None: ...
    @property
    def model(self) -> str | None: ...
    @property
    def message_count(self) -> int: ...
    @property
    def usage(self) -> Usage: ...

@final
class ConversationInfo:
    """A conversation of Antigravity's.

    ``folders`` starts with the working directory. ``transcript`` is the one to read, None if
    there is none (old versions wrote none); ``short_transcript``, with long texts shortened,
    is enough for ``scan`` and ``usage``. If no index has a subagent's conversation, its
    parent isn't known.
    """

    __match_args__ = (
        "id",
        "title",
        "folders",
        "updated_at",
        "parent_id",
        "is_subagent",
        "subagent",
        "steps",
        "transcript",
        "short_transcript",
    )
    @property
    def id(self) -> str: ...
    @property
    def title(self) -> str | None: ...
    @property
    def folders(self) -> list[str]: ...
    @property
    def updated_at(self) -> datetime | None: ...
    @property
    def parent_id(self) -> str | None: ...
    @property
    def is_subagent(self) -> bool: ...
    @property
    def subagent(self) -> str | None: ...
    @property
    def steps(self) -> int: ...
    @property
    def transcript(self) -> Path | None: ...
    @property
    def short_transcript(self) -> Path | None: ...

@final
class TranscriptScan:
    """What a pass over a transcript tells.

    ``messages`` counts the prompts and each of the model's answers, of which a
    :class:`Message` can have several.
    """

    __match_args__ = ("steps", "messages", "started_at", "updated_at")
    @property
    def steps(self) -> int: ...
    @property
    def messages(self) -> int: ...
    @property
    def started_at(self) -> datetime | None: ...
    @property
    def updated_at(self) -> datetime | None: ...
