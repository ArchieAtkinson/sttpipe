from __future__ import annotations

from dataclasses import dataclass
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


class EditorPlugin(Protocol):
    def insert(self, text: str, *, prepare: bool) -> None: ...

    def delete(self, count: int) -> None: ...

    def marker(self, number: int) -> None: ...

    def command(self, name: str, args: dict[str, Any]) -> bool: ...
