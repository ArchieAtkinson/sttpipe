from __future__ import annotations

import copy
from dataclasses import dataclass
from typing import Any

from voice_bridge.plugin_api import Token


@dataclass(frozen=True)
class TimelineEvent:
    name: str
    at_sample: int
    data: dict[str, Any]


class Timeline:
    def __init__(self) -> None:
        self.events: list[TimelineEvent] = []
        self.tokens: list[Token] = []

    def event(self, name: str, at_sample: int, /, **data: Any) -> None:
        self.events.append(TimelineEvent(name, at_sample, data))

    def token(self, token: Token) -> None:
        self.tokens.append(token)

    def payload(self) -> dict[str, Any]:
        return {
            "events": [
                {
                    "name": e.name,
                    "at_sample": e.at_sample,
                    "at_ms": e.at_sample / 16.0,
                    "data": copy.deepcopy(e.data),
                }
                for e in self.events
            ],
            "tokens": [
                {
                    "text": t.text,
                    "segment": t.segment,
                    "tag": t.tag,
                    "t0_sample": t.t0_sample,
                    "t1_sample": t.t1_sample,
                    "t0_ms": None if t.t0_sample is None else t.t0_sample / 16.0,
                    "t1_ms": None if t.t1_sample is None else t.t1_sample / 16.0,
                }
                for t in self.tokens
            ],
        }
