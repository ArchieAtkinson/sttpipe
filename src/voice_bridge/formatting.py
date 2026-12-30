from __future__ import annotations

TAGS = ("prose", "comment", "thought")


def format_block(text: str, tag: str) -> str:
    if tag not in TAGS:
        raise ValueError(f"unknown tag: {tag!r}")
    body = text.strip()
    if not body:
        return ""
    if tag == "prose":
        return body
    if tag == "thought":
        return "*" + body.replace("*", "\\*") + "*"
    return "<!-- " + body.replace("--", "- -") + " -->"


def format_chunk(text: str, tag: str, paragraph_end: bool = False) -> str:
    block = format_block(text, tag)
    if not block:
        return ""
    return block + ("\n\n" if paragraph_end else " ")


class IncrementalFormatter:
    """Formats a growing, append-only text prefix so it can be typed live.

    ``feed`` returns only text that is stable once more input arrives. Leading
    and trailing whitespace is held back, and comment ``-`` characters are
    held until the next character shows whether they begin ``--``. Call
    ``finish`` at the segment boundary to flush held text and close the tag
    wrapper. The concatenation of every ``feed`` result and ``finish`` equals
    ``format_block(full_text, tag)``.
    """

    _OPEN = {"prose": "", "thought": "*", "comment": "<!-- "}
    _CLOSE = {"prose": "", "thought": "*", "comment": " -->"}

    def __init__(self, tag: str) -> None:
        if tag not in TAGS:
            raise ValueError(f"unknown tag: {tag!r}")
        self.tag = tag
        self.content = False
        self._pending_ws = ""
        self._pending_dash = False
        self._done = False

    def _body_char(self, char: str) -> str:
        if self.tag == "thought":
            return "\\*" if char == "*" else char
        if self.tag == "comment":
            if self._pending_dash:
                self._pending_dash = False
                if char == "-":
                    return "- -"
                return "-" + char
            if char == "-":
                self._pending_dash = True
                return ""
        return char

    def feed(self, delta: str) -> str:
        if self._done:
            raise RuntimeError("incremental formatter already finished")
        out: list[str] = []
        for char in delta:
            if not self.content:
                if char.isspace():
                    continue
                out.append(self._OPEN[self.tag])
                out.append(self._body_char(char))
                self.content = True
                continue
            if char.isspace():
                if self._pending_dash:
                    out.append("-")
                    self._pending_dash = False
                self._pending_ws += char
                continue
            if self._pending_ws:
                out.append(self._pending_ws)
                self._pending_ws = ""
            out.append(self._body_char(char))
        return "".join(out)

    def discard_pending_whitespace(self) -> None:
        """Drop held trailing whitespace before feeding a final suffix."""
        self._pending_ws = ""

    def finish(self) -> str:
        if self._done:
            return ""
        self._done = True
        self._pending_ws = ""
        if not self.content:
            self._pending_dash = False
            return ""
        out: list[str] = []
        if self._pending_dash:
            out.append("-")
            self._pending_dash = False
        out.append(self._CLOSE[self.tag])
        return "".join(out)
