from __future__ import annotations

import subprocess
import time
from collections.abc import Callable, Sequence
from typing import Any

from voice_bridge.wtype import Key


class ClipboardPaster:
    """Paste text into the focused app via the clipboard + Shift+Insert.

    On Wayland/Ghostty this reaches Helix as a bracketed paste, which Helix
    inserts literally regardless of normal/insert mode. The previous clipboard
    text is restored after a short delay.
    """

    def __init__(
        self,
        injector: Any,
        copy_cmd: Sequence[str] = ("wl-copy",),
        paste_cmd: Sequence[str] = ("wl-paste", "--no-newline"),
        restore_delay_s: float = 0.3,
        run: Callable[..., Any] = subprocess.run,
        sleep: Callable[[float], None] = time.sleep,
    ) -> None:
        self.injector = injector
        self.copy_cmd = tuple(copy_cmd)
        self.paste_cmd = tuple(paste_cmd)
        self.restore_delay_s = restore_delay_s
        self._run = run
        self._sleep = sleep

    def _read(self) -> str | None:
        try:
            result = self._run([*self.paste_cmd], capture_output=True, text=True, timeout=2, check=False)
        except Exception:
            return None
        if result.returncode != 0:
            return None
        return result.stdout

    def _copy(self, text: str) -> None:
        self._run([*self.copy_cmd], input=text, text=True, check=True, timeout=5)

    def paste(self, text: str) -> None:
        previous = self._read()
        self._copy(text)
        self.injector.send([Key("Insert", ("shift",))])
        self._sleep(self.restore_delay_s)
        if previous is not None:
            try:
                self._copy(previous)
            except Exception:
                pass
