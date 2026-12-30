from __future__ import annotations

from voice_bridge.formatting import IncrementalFormatter


class SegmentOutput:
    """Append-only formatted output for one segment, with rewindable edits.

    Tracks which raw character produced each emitted character so trailing
    output can be removed or replaced by re-rendering only the surviving raw
    prefix through a fresh ``IncrementalFormatter``.
    """

    def __init__(self, tag: str) -> None:
        self.tag = tag
        self._formatter = IncrementalFormatter(tag)
        self._raw = ""
        self._emitted = ""
        self._origin: list[int] = []
        self._closed = False

    @property
    def raw(self) -> str:
        return self._raw

    @property
    def emitted(self) -> str:
        return self._emitted

    @property
    def content(self) -> bool:
        return self._formatter.content

    @property
    def closed(self) -> bool:
        return self._closed

    def feed(self, raw_delta: str) -> str:
        if self._closed:
            raise RuntimeError("incremental formatter already finished")
        out: list[str] = []
        for char in raw_delta:
            raw_index = len(self._raw)
            self._raw += char
            produced = self._formatter.feed(char)
            out.append(produced)
            self._emitted += produced
            self._origin.extend([raw_index] * len(produced))
        return "".join(out)

    def finish(self) -> str:
        produced = self._formatter.finish()
        self._closed = True
        if produced:
            last_index = len(self._raw) - 1 if self._raw else 0
            self._emitted += produced
            self._origin.extend([last_index] * len(produced))
        return produced

    def discard_pending_whitespace(self) -> None:
        self._formatter.discard_pending_whitespace()
        self._raw = self._raw.rstrip()

    def remove(self, count: int) -> tuple[int, str]:
        if self._closed:
            raise ValueError("cannot modify closed output")
        if count < 0 or count > len(self._emitted):
            raise ValueError("remove count out of range")
        if count == 0:
            return (0, "")
        cut = len(self._emitted) - count
        keep_raw = "" if cut == 0 else self._raw[: self._origin[cut]]
        new_formatter = IncrementalFormatter(self.tag)
        parts: list[str] = []
        new_origin: list[int] = []
        for raw_index, char in enumerate(keep_raw):
            produced = new_formatter.feed(char)
            parts.append(produced)
            new_origin.extend([raw_index] * len(produced))
        new_emitted = "".join(parts)
        common = 0
        for old_char, new_char in zip(self._emitted, new_emitted):
            if old_char != new_char:
                break
            common += 1
        old_emitted = self._emitted
        self._formatter = new_formatter
        self._raw = keep_raw
        self._emitted = new_emitted
        self._origin = new_origin
        return (len(old_emitted) - common, new_emitted[common:])

    def replace(self, count: int, raw_delta: str) -> tuple[int, str]:
        if self._closed:
            raise ValueError("cannot modify closed output")
        delete_count, retype = self.remove(count)
        appended = self.feed(raw_delta)
        return (delete_count, retype + appended)
