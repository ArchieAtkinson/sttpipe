from types import SimpleNamespace

import pytest
from voice_bridge.clipboard import ClipboardPaster
from voice_bridge.wtype import Key


class FakeInjector:
    def __init__(self):
        self.sent = []

    def send(self, steps):
        self.sent.append(list(steps))


def _runner(previous="old clipboard text", read_rc=0, copy_should_fail=False):
    calls = []

    def run(argv, **kwargs):
        calls.append((argv, kwargs))
        if argv[0] == "wl-paste":
            return SimpleNamespace(returncode=read_rc, stdout=previous if read_rc == 0 else "")
        if argv[0] == "wl-copy":
            if copy_should_fail and kwargs.get("input") == previous:
                raise RuntimeError("copy failed")
            return SimpleNamespace(returncode=0)
        raise AssertionError(argv)

    return calls, run


def test_paste_copies_sends_shift_insert_restores_clipboard():
    calls, run = _runner()
    injector = FakeInjector()
    sleeps = []
    paster = ClipboardPaster(injector, restore_delay_s=0.3, run=run, sleep=sleeps.append)

    paster.paste("[M1]")

    assert calls == [
        (["wl-paste", "--no-newline"], {"capture_output": True, "text": True, "timeout": 2, "check": False}),
        (["wl-copy"], {"input": "[M1]", "text": True, "check": True, "timeout": 5}),
        (["wl-copy"], {"input": "old clipboard text", "text": True, "check": True, "timeout": 5}),
    ]
    assert injector.sent == [[Key("Insert", ("shift",))]]
    assert sleeps == [0.3]


def test_paste_skips_restore_when_clipboard_unreadable():
    calls, run = _runner(read_rc=1)
    injector = FakeInjector()
    paster = ClipboardPaster(injector, run=run, sleep=lambda s: None)
    paster.paste("[M2]")
    assert [argv for argv, _ in calls] == [["wl-paste", "--no-newline"], ["wl-copy"]]
    assert calls[-1][1]["input"] == "[M2]"


def test_paste_swallows_restore_failure():
    calls, run = _runner(copy_should_fail=True)
    injector = FakeInjector()
    paster = ClipboardPaster(injector, run=run, sleep=lambda s: None)
    paster.paste("[M3]")
    assert injector.sent == [[Key("Insert", ("shift",))]]


def test_copy_failure_propagates():
    def run(argv, **kwargs):
        if argv[0] == "wl-paste":
            return SimpleNamespace(returncode=1, stdout="")
        raise RuntimeError("no wl-copy")

    with pytest.raises(RuntimeError, match="no wl-copy"):
        ClipboardPaster(FakeInjector(), run=run, sleep=lambda s: None).paste("[M1]")
