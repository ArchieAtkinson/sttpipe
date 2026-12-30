from __future__ import annotations

from collections.abc import Callable
from typing import Any

from voice_bridge.wtype import Key, Step, Text

# Esc from insert mode returns to the same caret; in normal/select mode Esc is a
# no-op there and i enters insert at the caret (or before the selection).
INSERT_PREPARE = [Key("Escape"), Key("Escape"), Text("i")]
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
    """Steps that enter insert mode and type text, using Return for newlines."""
    return [*INSERT_PREPARE, *text_steps(text)]


def marker_steps(number: int) -> list[Step]:
    return [*INSERT_PREPARE, Text(f"[M{number}] "), *MARKER_TAIL]


def delete_steps(count: int) -> list[Step]:
    return [Key("BackSpace") for _ in range(count)] if count > 0 else []


class HelixEditor:
    def __init__(self, injector: Any) -> None:
        self.injector = injector

    def set_error_callback(self, callback: Callable[[Exception], None]) -> None:
        forward = getattr(self.injector, "set_error_callback", None)
        if forward is not None:
            forward(callback)

    def insert(self, text: str, *, prepare: bool) -> None:
        self.injector.send(type_steps(text) if prepare else text_steps(text))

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
