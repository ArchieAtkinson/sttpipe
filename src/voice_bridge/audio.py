from __future__ import annotations

import signal
import subprocess
from collections.abc import Callable, Sequence
from pathlib import Path
from typing import Any, Protocol


class Capture(Protocol):
    def start(self) -> None: ...

    def stop(self) -> Path: ...

    def cancel(self) -> None: ...


class PwCatCapture:
    def __init__(self, cmd: Sequence[str], path: Path, popen: Callable[..., Any] = subprocess.Popen) -> None:
        self.cmd = tuple(cmd)
        self.path = Path(path)
        self._popen = popen
        self._proc: Any = None

    def start(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self._proc = self._popen(
            [*self.cmd, str(self.path)],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

    def _terminate(self) -> None:
        proc, self._proc = self._proc, None
        if proc is None:
            return
        proc.send_signal(signal.SIGINT)
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()

    def stop(self) -> Path:
        self._terminate()
        return self.path

    def cancel(self) -> None:
        self._terminate()
        self.path.unlink(missing_ok=True)
