from __future__ import annotations

import re
from datetime import datetime
from pathlib import Path

_ENTRY = re.compile(r"^- \[M(\d+)\] ")
_HEADER = "# voice-bridge markers\n\n"


class MarkerStore:
    def __init__(self, path: Path) -> None:
        self.path = Path(path)
        self._next = 1
        if self.path.is_file():
            for line in self.path.read_text(encoding="utf-8").splitlines():
                match = _ENTRY.match(line)
                if match:
                    self._next = max(self._next, int(match.group(1)) + 1)

    def next_number(self) -> int:
        number = self._next
        self._next += 1
        return number

    def log(self, number: int, tag: str, text: str, now: datetime | None = None) -> str:
        timestamp = (now or datetime.now()).strftime("%Y-%m-%d %H:%M:%S")
        body = " ".join(text.split()) or "(no utterance)"
        line = f"- [M{number}] {timestamp} [{tag}] \u2014 {body}\n"
        self.path.parent.mkdir(parents=True, exist_ok=True)
        if not self.path.exists():
            self.path.write_text(_HEADER, encoding="utf-8")
        with self.path.open("a", encoding="utf-8") as fh:
            fh.write(line)
        self._next = max(self._next, number + 1)
        return line
