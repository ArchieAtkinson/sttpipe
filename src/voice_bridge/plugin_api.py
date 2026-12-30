from __future__ import annotations

from dataclasses import dataclass, field
from typing import Any, Protocol


@dataclass(frozen=True)
class SttToken:
    text: str
    t0_ms: int | None = None
    t1_ms: int | None = None


@dataclass(frozen=True)
class Token:
    text: str
    segment: int
    tag: str
    t0_sample: int | None = None
    t1_sample: int | None = None


@dataclass(frozen=True)
class Action:
    kind: str
    text: str = ""
    count: int = 0
    command: str = ""
    args: dict[str, Any] = field(default_factory=dict)


@dataclass
class TextResult:
    tokens: list[Token] = field(default_factory=list)
    actions: list[Action] = field(default_factory=list)


class TextPlugin(Protocol):
    def feed(self, token: Token) -> TextResult: ...

    def flush(self) -> TextResult: ...


class EditorPlugin(Protocol):
    def insert(self, text: str, *, prepare: bool) -> None: ...

    def delete(self, count: int) -> None: ...

    def marker(self, number: int) -> None: ...

    def command(self, name: str, args: dict[str, Any]) -> bool: ...


@dataclass
class PluginRegistry:
    texts: list[TextPlugin] = field(default_factory=list)
    editors: dict[str, EditorPlugin] = field(default_factory=dict)

    def text(self, plugin: TextPlugin) -> None:
        self.texts.append(plugin)

    def editor(self, name: str, plugin: EditorPlugin) -> None:
        self.editors[name] = plugin
