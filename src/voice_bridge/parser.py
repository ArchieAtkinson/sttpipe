from __future__ import annotations

import re
from dataclasses import dataclass, field
from typing import Callable


@dataclass(frozen=True)
class Action:
    name: str
    args: dict[str, str] = field(default_factory=dict)


_FILLERS = re.compile(r"^(?:(?:um+|uh+|erm+|okay|ok|so|hey)[,\s]+)+", re.IGNORECASE)
_TRAILING = re.compile(r"[.?!]+$")


def normalize_utterance(text: str) -> str:
    text = text.replace("\u2019", "'").replace("\u2018", "'")
    text = re.sub(r"\s+", " ", text).strip()
    text = _FILLERS.sub("", text)
    text = _TRAILING.sub("", text)
    return text.strip()


def _no_args(name: str) -> Callable[[re.Match[str]], Action]:
    return lambda match: Action(name)


def _strip_group(index: int, name: str, key: str) -> Callable[[re.Match[str]], Action | None]:
    def build(match: re.Match[str]) -> Action | None:
        value = match.group(index).strip()
        if not value:
            return None
        return Action(name, {key: value})

    return build


def _move_selection(match: re.Match[str]) -> Action:
    return Action("move_selection", {"where": match.group(1).lower()})


def _replace(match: re.Match[str]) -> Action | None:
    old = match.group(1).strip()
    new = match.group(2).strip()
    if not old or not new:
        return None
    return Action("replace", {"old": old, "new": new})


_TEMPLATES: list[tuple[re.Pattern[str], Callable[[re.Match[str]], Action | None]]] = [
    (re.compile(r"(?:delete|remove|kill)\s+(?:(?:the|this|that)\s+)?paragraph", re.IGNORECASE), _no_args("delete_paragraph")),
    (
        re.compile(
            r"(?:move|take|put)\s+(?:(?:this|that|the)\s+)?selection\s+(?:to\s+)?(?:the\s+)?(top|bottom)"
            r"(?:\s+of\s+(?:the\s+)?(?:file|page|document))?",
            re.IGNORECASE,
        ),
        _move_selection,
    ),
    (
        re.compile(r"(?:go|jump|move)\s+to\s+(?:the\s+)?(?:heading|section)\s+(.+)", re.IGNORECASE),
        _strip_group(1, "goto_heading", "target"),
    ),
    (
        re.compile(r"(?:insert|type|write|add)\s+(?:at|under|after)\s+(?:the\s+)?(?:heading|section)\s+(.+)", re.IGNORECASE),
        _strip_group(1, "insert_at_heading", "target"),
    ),
    (
        re.compile(r"go\s+to\s+(?:the\s+)?(?:top|start)\s+of\s+(?:the\s+)?(?:file|page|document)", re.IGNORECASE),
        _no_args("goto_top"),
    ),
    (
        re.compile(r"go\s+to\s+(?:the\s+)?(?:bottom|end)\s+of\s+(?:the\s+)?(?:file|page|document)", re.IGNORECASE),
        _no_args("goto_bottom"),
    ),
    (re.compile(r"replace\s+(.+?)\s+with\s+(.+)", re.IGNORECASE), _replace),
    (re.compile(r"new\s+paragraph", re.IGNORECASE), _no_args("new_paragraph")),
    (re.compile(r"undo(?:\s+that)?", re.IGNORECASE), _no_args("undo")),
    (re.compile(r"redo(?:\s+that)?", re.IGNORECASE), _no_args("redo")),
    (re.compile(r"save(?:\s+(?:the\s+)?file)?", re.IGNORECASE), _no_args("save")),
    (re.compile(r"(?:open|show)\s+(?:the\s+)?pad", re.IGNORECASE), _no_args("open_pad")),
]


def parse_command(text: str) -> Action | None:
    normalized = normalize_utterance(text)
    if not normalized:
        return None
    for pattern, build in _TEMPLATES:
        match = pattern.fullmatch(normalized)
        if match is not None:
            return build(match)
    return None
