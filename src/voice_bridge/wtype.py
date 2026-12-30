from __future__ import annotations

import subprocess
import time
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from typing import Any, Protocol


@dataclass(frozen=True)
class Key:
    name: str
    mods: tuple[str, ...] = ()


@dataclass(frozen=True)
class Text:
    text: str


Step = Key | Text


class Injector(Protocol):
    def send(self, steps: Sequence[Step]) -> None: ...


def _argv(binary: str, step: Step) -> list[str] | None:
    if isinstance(step, Key):
        argv = [binary]
        for mod in step.mods:
            argv += ["-M", mod]
        argv += ["-k", step.name]
        for mod in step.mods:
            argv += ["-m", mod]
        return argv
    if not step.text:
        return None
    return [binary, "--", step.text]


class WtypeInjector:
    def __init__(
        self,
        binary: str = "wtype",
        delay_s: float = 0.025,
        run: Callable[..., Any] = subprocess.run,
        sleep: Callable[[float], None] = time.sleep,
    ) -> None:
        self.binary = binary
        self.delay_s = delay_s
        self._run = run
        self._sleep = sleep

    def send(self, steps: Sequence[Step]) -> None:
        for step in steps:
            argv = _argv(self.binary, step)
            if argv is None:
                continue
            self._run(argv, check=True)
            self._sleep(self.delay_s)
