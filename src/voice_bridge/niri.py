from __future__ import annotations

import re
import shlex
from collections.abc import Iterator
from pathlib import Path

from voice_bridge.formatting import TAGS

_INCLUDE_RE = re.compile(
    r'^\s*include\s+(?:(optional)=(true|false)\s+)?"([^"]+)"\s*$'
)


def _strip_comments(text: str) -> str:
    out: list[str] = []
    i = 0
    in_string = False
    while i < len(text):
        char = text[i]
        nxt = text[i + 1] if i + 1 < len(text) else ""
        if in_string:
            out.append(char)
            if char == "\\" and nxt:
                out.append(nxt)
                i += 2
                continue
            if char == '"':
                in_string = False
            i += 1
            continue
        if char == '"':
            in_string = True
            out.append(char)
            i += 1
            continue
        if char == "/" and nxt == "/":
            while i < len(text) and text[i] != "\n":
                i += 1
            continue
        if char == "/" and nxt == "*":
            depth = 1
            i += 2
            while i < len(text) and depth:
                if text.startswith("/*", i):
                    depth += 1
                    i += 2
                elif text.startswith("*/", i):
                    depth -= 1
                    i += 2
                else:
                    if text[i] == "\n":
                        out.append("\n")
                    i += 1
            continue
        out.append(char)
        i += 1
    return "".join(out)


def _read_with_includes(path: Path, stack: frozenset[Path] = frozenset()) -> str:
    path = path.resolve()
    if path in stack:
        return ""
    try:
        text = _strip_comments(path.read_text(encoding="utf-8"))
    except OSError:
        return ""
    next_stack = stack | {path}
    out: list[str] = []
    for line in text.splitlines(keepends=True):
        match = _INCLUDE_RE.match(line.rstrip("\r\n"))
        if match is None:
            out.append(line)
            continue
        optional = match.group(2) == "true"
        target = Path(match.group(3)).expanduser()
        if not target.is_absolute():
            target = path.parent / target
        if target.exists():
            out.append(_read_with_includes(target, next_stack))
        elif not optional:
            continue
    return "".join(out)


def _skip_string(text: str, index: int) -> int:
    index += 1
    while index < len(text):
        if text[index] == "\\":
            index += 2
        elif text[index] == '"':
            return index + 1
        else:
            index += 1
    return index


def _braced(text: str, open_index: int) -> tuple[str, int]:
    depth = 1
    index = open_index + 1
    start = index
    while index < len(text):
        char = text[index]
        if char == '"':
            index = _skip_string(text, index)
            continue
        if char == "{":
            depth += 1
        elif char == "}":
            depth -= 1
            if depth == 0:
                return text[start:index], index + 1
        index += 1
    return text[start:], len(text)


def _top_level_blocks(text: str, name: str) -> Iterator[str]:
    index = 0
    while index < len(text):
        char = text[index]
        if char.isspace() or char == ";":
            index += 1
            continue
        if char == '"':
            index = _skip_string(text, index)
            continue
        start = index
        while index < len(text) and not text[index].isspace() and text[index] not in "{};":
            index += 1
        token = text[start:index]
        while index < len(text) and text[index].isspace():
            index += 1
        if index < len(text) and text[index] == "{":
            body, index = _braced(text, index)
            if token == name:
                yield body
            continue
        while index < len(text) and text[index] not in ";\n":
            if text[index] == '"':
                index = _skip_string(text, index)
            else:
                index += 1
        if index < len(text) and text[index] == ";":
            index += 1


def _statement(text: str, index: int) -> tuple[str, int]:
    start = index
    while index < len(text):
        char = text[index]
        if char == '"':
            index = _skip_string(text, index)
            continue
        if char in ";\n}":
            break
        index += 1
    statement = text[start:index]
    if index < len(text) and text[index] == ";":
        index += 1
    return statement, index


def _spawn_statements(body: str) -> Iterator[tuple[str, str]]:
    index = 0
    while index < len(body):
        char = body[index]
        if char.isspace() or char == ";":
            index += 1
            continue
        if char == '"':
            index = _skip_string(body, index)
            continue
        start = index
        while index < len(body) and not body[index].isspace() and body[index] not in "{};":
            index += 1
        token = body[start:index]
        if index < len(body) and body[index] == "{":
            _, index = _braced(body, index)
            continue
        statement, index = _statement(body, index)
        if token in ("spawn", "spawn-sh"):
            yield token, statement


def _label(arguments: list[str]) -> str | None:
    while len(arguments) >= 2 and arguments[0] == "--config":
        arguments = arguments[2:]
    if not arguments:
        return None
    command = arguments[0]
    if command == "session-toggle":
        return "talk"
    if command == "tag" and len(arguments) >= 2 and arguments[1] in TAGS:
        return arguments[1]
    if command == "end-paragraph":
        return "paragraph"
    if command == "marker":
        return "marker"
    return None


def _unwrap_command(argv: list[str], depth: int = 0) -> list[str] | None:
    if depth > 4 or not argv:
        return None
    while argv and "=" in argv[0] and not argv[0].startswith("-"):
        argv = argv[1:]
    if not argv:
        return None
    name = Path(argv[0]).name
    if name == "voice-bridge":
        return argv[1:]
    if name in ("sh", "bash", "zsh") and len(argv) >= 3 and argv[1] == "-c":
        return _shell_command(argv[2], depth + 1)
    if name == "exec":
        return _unwrap_command(argv[1:], depth + 1)
    if name == "env":
        rest = argv[1:]
        while rest and (rest[0].startswith("-") or "=" in rest[0]):
            rest = rest[1:]
        return _unwrap_command(rest, depth + 1)
    if name == "direnv" and len(argv) >= 2 and argv[1] == "exec":
        rest = argv[2:]
        while rest and rest[0].startswith("-"):
            rest = rest[1:]
        if rest:
            rest = rest[1:]
        return _unwrap_command(rest, depth + 1)
    return None


def _shell_command(script: str, depth: int) -> list[str] | None:
    try:
        lexer = shlex.shlex(script, posix=True, punctuation_chars=";&|")
        lexer.whitespace_split = True
        tokens = list(lexer)
    except ValueError:
        return None
    segments: list[list[str]] = [[]]
    for token in tokens:
        if token and set(token) <= set(";&|"):
            segments.append([])
        else:
            segments[-1].append(token)
    for segment in segments:
        arguments = _unwrap_command(segment, depth + 1)
        if arguments is not None:
            return arguments
    return None


def _bind_label(body: str) -> str | None:
    for action, statement in _spawn_statements(body):
        try:
            tokens = shlex.split(statement, posix=True)
        except ValueError:
            continue
        if action == "spawn":
            arguments = _unwrap_command(tokens)
        elif tokens:
            arguments = _shell_command(tokens[0], 0)
        else:
            arguments = None
        if arguments is None:
            continue
        label = _label(arguments)
        if label is not None:
            return label
    return None


def parse_niri_binds(text: str) -> tuple[tuple[str, str], ...]:
    binds: dict[str, str] = {}
    for block in _top_level_blocks(_strip_comments(text), "binds"):
        index = 0
        while index < len(block):
            char = block[index]
            if char.isspace() or char == ";":
                index += 1
                continue
            start = index
            while index < len(block) and block[index] not in "{};":
                if block[index] == '"':
                    index = _skip_string(block, index)
                else:
                    index += 1
            header = block[start:index].strip()
            if index >= len(block):
                break
            if block[index] != "{":
                index += 1
                continue
            body, index = _braced(block, index)
            keys = header.split()[0] if header else ""
            if not keys or keys.startswith("/-"):
                continue
            label = _bind_label(body)
            if label is None:
                continue
            binds.pop(keys, None)
            binds[keys] = label
    return tuple(binds.items())


def read_niri_binds(path: Path) -> tuple[tuple[str, str], ...]:
    return parse_niri_binds(_read_with_includes(Path(path).expanduser()))
