from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from voice_bridge.config import Config
from voice_bridge.parser import Action

_REGEX_SPECIAL = frozenset("\\.+*?()|[]{}^$")


@dataclass(frozen=True)
class Key:
    name: str
    mods: tuple[str, ...] = ()


@dataclass(frozen=True)
class Text:
    text: str


Step = Key | Text


def escape_regex(value: str) -> str:
    return "".join("\\" + ch if ch in _REGEX_SPECIAL else ch for ch in value)


def _quote_path(path: Path) -> str:
    raw = str(path.expanduser())
    if any(ch.isspace() for ch in raw) or '"' in raw:
        escaped = raw.replace("\\", "\\\\").replace('"', '\\"')
        return f'"{escaped}"'
    return raw


def _arg(action: Action, key: str) -> str:
    value = action.args.get(key, "").strip()
    if not value:
        raise ValueError(f"missing argument {key!r} for action {action.name}")
    return value


def _search(target: str) -> Text:
    return Text(f"/(?i){escape_regex(target)}")


def render_action(action: Action, config: Config) -> list[Step]:
    name = action.name
    if name == "delete_paragraph":
        return [Key("Escape"), Text("map"), Text("d"), Text("i")]
    if name == "move_selection":
        where = action.args.get("where", "").lower()
        if where == "top":
            return [Key("Escape"), Text("d"), Text("gg"), Text("P"), Text("k"), Text("o")]
        if where == "bottom":
            return [Key("Escape"), Text("d"), Text("ge"), Text("o"), Key("Escape"), Text("p"), Text("k"), Text("o")]
        raise ValueError(f"unknown move target: {where!r}")
    if name == "goto_heading":
        return [Key("Escape"), _search(_arg(action, "target")), Key("Return"), Text("gl"), Text("a")]
    if name == "insert_at_heading":
        return [Key("Escape"), _search(_arg(action, "target")), Key("Return"), Text("o")]
    if name == "goto_top":
        return [Key("Escape"), Text("gg"), Text("i")]
    if name == "goto_bottom":
        return [Key("Escape"), Text("ge"), Text("gl"), Text("a")]
    if name == "replace":
        old = _arg(action, "old")
        new = _arg(action, "new")
        return [
            Key("Escape"),
            Key("s", ("ctrl",)),
            Text("%"),
            Text(f"s{escape_regex(old)}"),
            Key("Return"),
            Text("c"),
            Text(new),
            Key("Escape"),
            Key("o", ("ctrl",)),
            Key("o", ("ctrl",)),
            Text("i"),
        ]
    if name == "new_paragraph":
        return [Key("Escape"), Text("o")]
    if name == "undo":
        return [Key("Escape"), Text("u"), Text("i")]
    if name == "redo":
        return [Key("Escape"), Text("U"), Text("i")]
    if name == "save":
        return [Key("Escape"), Text(":w"), Key("Return"), Text("i")]
    if name == "open_pad":
        return [
            Key("Escape"),
            Text(f":open {_quote_path(config.pad_path)}"),
            Key("Return"),
            Key("Escape"),
            Text("ge"),
            Text("gl"),
            Text("a"),
        ]
    raise ValueError(f"unknown action: {name}")
