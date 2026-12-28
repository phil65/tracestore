"""Fast readers (Rust) for the conversations coding agents keep on disk.

Each agent has a module (:mod:`~tracestore.antigravity`, :mod:`~tracestore.claude`,
:mod:`~tracestore.codex`, :mod:`~tracestore.opencode`, :mod:`~tracestore.zed`) whose functions
return the same classes. :mod:`~tracestore.sessions` has the sessions of all of them at once.
Nothing is stored or cached, and the agents' files are only read. Every function blocks, with
the interpreter released: call it in a thread from async code.
"""

from tracestore import antigravity, claude, codex, opencode, sessions, zed
from tracestore._tracestore import (
    AgentSession,
    AgentUsage,
    Batch,
    Binary,
    CodexThread,
    Content,
    ConversationInfo,
    FileRef,
    Found,
    Match,
    Message,
    OpenCodeSession,
    Outputs,
    Session,
    SessionInfo,
    Store,
    Text,
    Thinking,
    ThreadInfo,
    ThreadUsage,
    ToolCall,
    ToolResult,
    TranscriptScan,
    Url,
    Usage,
    UsageRow,
)

type Part = Text | Thinking | ToolCall | ToolResult | Content
"""A piece of a message."""

type ContentItem = str | Binary | Url | FileRef
"""Something in a prompt or a tool's result."""

__all__ = [
    "AgentSession",
    "AgentUsage",
    "Batch",
    "Binary",
    "CodexThread",
    "Content",
    "ContentItem",
    "ConversationInfo",
    "FileRef",
    "Found",
    "Match",
    "Message",
    "OpenCodeSession",
    "Outputs",
    "Part",
    "Session",
    "SessionInfo",
    "Store",
    "Text",
    "Thinking",
    "ThreadInfo",
    "ThreadUsage",
    "ToolCall",
    "ToolResult",
    "TranscriptScan",
    "Url",
    "Usage",
    "UsageRow",
    "antigravity",
    "claude",
    "codex",
    "opencode",
    "sessions",
    "zed",
]
