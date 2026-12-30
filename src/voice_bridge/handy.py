from __future__ import annotations

import subprocess
from collections.abc import Callable
from typing import Any


class HandyClient:
    def __init__(self, binary: str = "handy", run: Callable[..., Any] = subprocess.run) -> None:
        self.binary = binary
        self._run = run

    def _call(self, *args: str) -> None:
        self._run([self.binary, *args], check=True)

    def start(self) -> None:
        self._call("--toggle-transcription")

    def stop(self) -> None:
        self._call("--toggle-transcription")

    def cancel(self) -> None:
        self._call("--cancel")
