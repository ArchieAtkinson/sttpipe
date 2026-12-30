from __future__ import annotations

from collections.abc import Callable
from typing import Any

from voice_bridge.wtype import Key, Step, Text

MARKER_TAIL = [Key("Escape"), Key("s", ("ctrl",)), Text("i")]


def text_steps(text: str) -> list[Step]:
    """Steps that type text, using Return for newlines (no insert preparation)."""
    steps: list[Step] = []
    parts = text.split("\n")
    for index, part in enumerate(parts):
        if part:
            steps.append(Text(part))
        if index < len(parts) - 1:
            steps.append(Key("Return"))
    return steps


def type_steps(text: str) -> list[Step]:
    """Steps that type text, using Return for newlines."""
    return text_steps(text)


def marker_steps(number: int) -> list[Step]:
    return [Text(f"[M{number}] "), *MARKER_TAIL]


def delete_steps(count: int) -> list[Step]:
    return [Key("BackSpace") for _ in range(count)] if count > 0 else []


class HelixEditor:
    def __init__(self, injector: Any) -> None:
        self.injector = injector

    def set_error_callback(self, callback: Callable[[Exception], None]) -> None:
        forward = getattr(self.injector, "set_error_callback", None)
        if forward is not None:
            forward(callback)

    def insert(self, text: str, *, prepare: bool = False) -> None:
        # `prepare` is kept for protocol compatibility; Helix is already in
        # insert mode when text is streamed.
        self.injector.send(text_steps(text))

    def delete(self, count: int) -> None:
        if count > 0:
            self.injector.send(delete_steps(count))

    def marker(self, number: int) -> None:
        self.injector.send(marker_steps(number))

    def command(self, name: str, args: dict[str, Any]) -> bool:
        if name == "jumplist":
            self.injector.send([Key("Escape"), Key("s", ("ctrl",)), Text("i")])
            return True
        return False
