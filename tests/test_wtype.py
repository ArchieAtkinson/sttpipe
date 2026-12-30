import subprocess
import pytest
from voice_bridge.macros import Key, Text
from voice_bridge.wtype import WtypeInjector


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
    assert sleeps == [0.02, 0.02, 0.02, 0.02]


def test_empty_text_is_skipped():
    calls, sleeps = [], []
    inj = WtypeInjector(run=lambda argv, check: calls.append(argv), sleep=sleeps.append)
    inj.send([Text(""), Text("x")])
    assert calls == [["wtype", "--", "x"]]
    assert sleeps == [0.025]


def test_failure_propagates():
    def boom(argv, check):
        raise subprocess.CalledProcessError(1, argv)

    with pytest.raises(subprocess.CalledProcessError):
        WtypeInjector(run=boom, sleep=lambda s: None).send([Key("Escape")])
