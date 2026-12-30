import subprocess
import threading
import time

import pytest
from voice_bridge.wtype import AsyncInjector, Key, Text, WtypeInjector


def test_sends_keys_and_text_in_order():
    calls, sleeps = [], []
    inj = WtypeInjector(binary="wtype", delay_s=0.02, run=lambda argv, check: calls.append(argv), sleep=sleeps.append)
    inj.send([Key("Escape"), Text("mip"), Key("s", ("ctrl",)), Text("d")])
    assert calls == [
        ["wtype", "-k", "Escape"],
        ["wtype", "--", "mip"],
        ["wtype", "-M", "ctrl", "-k", "s", "-m", "ctrl"],
        ["wtype", "--", "d"],
    ]
    assert sleeps == [0.02, 0.02, 0.02]


def test_empty_text_is_skipped():
    calls, sleeps = [], []
    inj = WtypeInjector(run=lambda argv, check: calls.append(argv), sleep=sleeps.append)
    inj.send([Text(""), Text("x")])
    assert calls == [["wtype", "--", "x"]]
    assert sleeps == []


def test_failure_propagates():
    def boom(argv, check):
        raise subprocess.CalledProcessError(1, argv)

    with pytest.raises(subprocess.CalledProcessError):
        WtypeInjector(run=boom, sleep=lambda s: None).send([Key("Escape")])


class BlockingInjector:
    def __init__(self):
        self.sent = []
        self.started = threading.Event()
        self.release = threading.Event()

    def send(self, steps):
        self.sent.append(list(steps))
        if len(self.sent) == 1:
            self.started.set()
            assert self.release.wait(2)


def _wait_for(predicate, timeout=2.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.01)
    raise AssertionError("condition not met")


def test_async_injector_coalesces_queued_text_and_keeps_order():
    inner = BlockingInjector()
    inj = AsyncInjector(inner)
    inj.start()
    try:
        inj.send([Key("Escape"), Text("i"), Text("Hello")])
        assert inner.started.wait(2)
        inj.send([Text(" dear")])
        inj.send([Text(" reader")])
        inj.send([Key("Escape"), Text("x")])
        inj.send([Text(" tail")])
        inner.release.set()
        _wait_for(lambda: len(inner.sent) == 4)
        assert inner.sent == [
            [Key("Escape"), Text("i"), Text("Hello")],
            [Text(" dear reader")],
            [Key("Escape"), Text("x")],
            [Text(" tail")],
        ]
    finally:
        inj.close()


def test_async_injector_reports_failure_once():
    errors = []

    class Boom:
        def send(self, steps):
            raise RuntimeError("wtype missing")

    inj = AsyncInjector(Boom())
    inj.set_error_callback(errors.append)
    inj.start()
    try:
        inj.send([Text("a")])
        inj.send([Text("b")])
        _wait_for(lambda: len(errors) == 1)
        time.sleep(0.05)
        assert len(errors) == 1
    finally:
        inj.close()
