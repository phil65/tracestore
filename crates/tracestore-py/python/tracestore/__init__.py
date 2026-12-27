"""Fast readers (Rust) for the conversations coding agents keep on disk.

Each agent has a module (:mod:`~tracestore.claude`, :mod:`~tracestore.codex`,
:mod:`~tracestore.opencode`, :mod:`~tracestore.zed`) whose functions return the same classes.
Nothing is stored or cached, and the agents' files are only read. Every function blocks, with
the interpreter released: call it in a thread from async code.
"""

from tracestore import claude, codex, opencode, zed
from tracestore._tracestore import (
    Batch,
    Binary,
    CodexThread,
    Content,
    FileRef,
    Message,
    OpenCodeSession,
    Session,
    SessionInfo,
    Text,
    Thinking,
    ThreadInfo,
    ThreadUsage,
    ToolCall,
    ToolResult,
    Url,
    Usage,
    UsageRow,
)

type Part = Text | Thinking | ToolCall | ToolResult | Content
"""A piece of a message."""

type ContentItem = str | Binary | Url | FileRef
"""Something in a prompt or a tool's result."""

__all__ = [
    "Batch",
    "Binary",
    "CodexThread",
    "Content",
    "ContentItem",
    "FileRef",
    "Message",
    "OpenCodeSession",
    "Part",
    "Session",
    "SessionInfo",
    "Text",
    "Thinking",
    "ThreadInfo",
    "ThreadUsage",
    "ToolCall",
    "ToolResult",
    "Url",
    "Usage",
    "UsageRow",
    "claude",
    "codex",
    "opencode",
    "zed",
]
