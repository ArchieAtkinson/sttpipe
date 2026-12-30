from __future__ import annotations

import json
import os
import shlex
import subprocess
import sys
import threading
from collections.abc import Callable, Mapping, Sequence
from typing import Any

from voice_bridge.plugin_api import Action


def _require_str(item: dict[str, Any], key: str) -> str:
    value = item.get(key)
    if not isinstance(value, str):
        raise ValueError(f"hook action field {key!r} must be a string")
    return value


def _require_count(item: dict[str, Any], key: str) -> int:
    value = item.get(key)
    if not isinstance(value, int) or isinstance(value, bool) or value < 0:
        raise ValueError(f"hook action field {key!r} must be a non-negative integer")
    return value


def _require_args(item: dict[str, Any], key: str) -> dict[str, Any]:
    value = item.get(key)
    if not isinstance(value, dict):
        raise ValueError(f"hook action field {key!r} must be an object")
    return value


def parse_actions(text: str) -> list[Action]:
    try:
        raw = json.loads(text)
    except json.JSONDecodeError as exc:
        raise ValueError(f"invalid hook action JSON: {exc}") from exc
    if not isinstance(raw, list):
        raise ValueError("hook actions must be a JSON list")
    actions: list[Action] = []
    for item in raw:
        if not isinstance(item, dict):
            raise ValueError("each hook action must be an object")
        op = item.get("op")
        if not isinstance(op, str):
            raise ValueError("hook action field 'op' must be a string")
        if op == "append":
            actions.append(Action(kind="append", text=_require_str(item, "text")))
        elif op == "remove":
            actions.append(Action(kind="remove", count=_require_count(item, "count")))
        elif op == "replace":
            actions.append(
                Action(
                    kind="replace",
                    count=_require_count(item, "count"),
                    text=_require_str(item, "text"),
                )
            )
        elif op == "trigger":
            actions.append(
                Action(
                    kind="trigger",
                    command=_require_str(item, "command"),
                    args=_require_args(item, "args"),
                )
            )
        elif op == "command":
            actions.append(
                Action(
                    kind="command",
                    command=_require_str(item, "name"),
                    args=_require_args(item, "args"),
                )
            )
        else:
            raise ValueError(f"unknown hook action op: {op!r}")
    return actions


def _stderr_log(message: str) -> None:
    print(f"voice-bridge: {message}", file=sys.stderr, flush=True)


class HookRunner:
    def __init__(
        self,
        hooks: Mapping[str, Sequence[str]],
        timeout_s: float,
        on_actions: Callable[[list[Action]], None],
        log: Callable[[str], None] | None = None,
    ) -> None:
        self.hooks = hooks
        self.timeout_s = timeout_s
        self._on_actions = on_actions
        self._log = log or _stderr_log
        self._threads: list[threading.Thread] = []
        self._threads_lock = threading.Lock()
        self._closed = False

    def fire(self, event: str, payload: dict[str, Any]) -> None:
        with self._threads_lock:
            if self._closed:
                return
            for command in self.hooks.get(event, ()):
                thread = threading.Thread(
                    target=self._run,
                    args=(command, payload),
                    daemon=True,
                )
                self._threads.append(thread)
                thread.start()

    def _run(self, command: str, payload: dict[str, Any]) -> None:
        thread = threading.current_thread()
        try:
            argv = shlex.split(command)
            if not argv:
                raise ValueError("empty hook command")
            argv[0] = os.path.expanduser(argv[0])
            completed = subprocess.run(
                argv,
                input=json.dumps(payload).encode("utf-8"),
                capture_output=True,
                timeout=self.timeout_s,
            )
            if completed.returncode != 0:
                self._log(
                    f"hook command failed ({completed.returncode}): {command}"
                )
                return
            text = completed.stdout.decode("utf-8", errors="replace")
            actions = parse_actions(text)
            self._on_actions(actions)
        except subprocess.TimeoutExpired:
            self._log(f"hook command timed out: {command}")
        except Exception as exc:
            self._log(f"hook command failed: {command}: {exc}")
        finally:
            with self._threads_lock:
                if thread in self._threads:
                    self._threads.remove(thread)

    def close(self) -> None:
        with self._threads_lock:
            self._closed = True
            threads = list(self._threads)
        for thread in threads:
            thread.join(self.timeout_s + 0.5)
