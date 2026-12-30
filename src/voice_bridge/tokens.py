from __future__ import annotations

import re
from collections.abc import Sequence

from voice_bridge.plugin_api import SttToken, Token

_PIECE_RE = re.compile(r"\s*\S+\s*|\s+")


def split_delta(delta: str) -> list[str]:
    return [piece for piece in _PIECE_RE.findall(delta) if piece]


class TokenBuilder:
    """Build word tokens with sample spans from committed text and STT rows."""

    def __init__(self, segment: int, tag: str, start_sample: int) -> None:
        self._segment = segment
        self._tag = tag
        self._start_sample = start_sample
        self._raw = ""
        self._cursor = 0
        self._last_sample = start_sample

    def feed(
        self,
        delta: str,
        stt_tokens: Sequence[SttToken],
        audio_end_sample: int,
    ) -> list[Token]:
        self._raw += delta
        concat = "".join(token.text for token in stt_tokens)
        rows: list[tuple[int, int, SttToken]] = []
        offset = 0
        for token in stt_tokens:
            end = offset + len(token.text)
            rows.append((offset, end, token))
            offset = end

        result: list[Token] = []
        for piece in split_delta(delta):
            needle = piece.strip()
            match_start = -1
            match_end = -1
            if needle:
                index = concat.find(needle, self._cursor)
                if index != -1:
                    match_start = index
                    match_end = index + len(needle)
                    self._cursor = match_end

            t0: int | None = None
            t1: int | None = None
            if match_start != -1:
                overlapping = [
                    token
                    for (row_start, row_end, token) in rows
                    if row_end > match_start and row_start < match_end
                ]
                t0_values = [token.t0_ms for token in overlapping if token.t0_ms is not None]
                t1_values = [token.t1_ms for token in overlapping if token.t1_ms is not None]
                if t0_values and t1_values:
                    t0 = self._start_sample + min(t0_values) * 16
                    t1 = self._start_sample + max(t1_values) * 16

            if t0 is None or t1 is None:
                t0 = self._last_sample
                t1 = max(t0, audio_end_sample)
            self._last_sample = t1
            result.append(
                Token(
                    text=piece,
                    segment=self._segment,
                    tag=self._tag,
                    t0_sample=t0,
                    t1_sample=t1,
                )
            )
        return result
