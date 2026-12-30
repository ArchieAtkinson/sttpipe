import os
import shutil
import time

import pexpect
import pytest

from voice_bridge.wtype import Key, Text

pytestmark = [
    pytest.mark.integration,
    pytest.mark.skipif(shutil.which("helix") is None, reason="helix is not on PATH"),
]

MARKER_STEPS = [Text("[M1]"), Key("Escape"), Key("s", ("ctrl",)), Text("i")]


def _drain(child):
    while True:
        try:
            data = child.read_nonblocking(65536, timeout=0.05)
        except Exception:
            return
        if not data:
            return


def _send(child, step):
    if isinstance(step, Key):
        if step.name == "Escape":
            child.send("\x1b")
        elif step.name == "Return":
            child.send("\r")
        elif step.mods == ("ctrl",) and len(step.name) == 1:
            child.send(chr(ord(step.name.lower()) - ord("a") + 1))
        else:
            raise AssertionError(f"unsupported key: {step!r}")
    else:
        child.send(step.text)
    time.sleep(0.4 if isinstance(step, Key) and step.name == "Escape" else 0.1)
    _drain(child)


def run_helix_marker(tmp_path, initial, pre, steps, post):
    doc = tmp_path / "doc.md"
    doc.write_text(initial, encoding="utf-8")
    for name in ("home", "xdg", "data", "cache", "state"):
        (tmp_path / name).mkdir(exist_ok=True)
    env = os.environ.copy()
    env.update(
        {
            "TERM": "xterm-256color",
            "HOME": str(tmp_path / "home"),
            "XDG_CONFIG_HOME": str(tmp_path / "xdg"),
            "XDG_DATA_HOME": str(tmp_path / "data"),
            "XDG_CACHE_HOME": str(tmp_path / "cache"),
            "XDG_STATE_HOME": str(tmp_path / "state"),
        }
    )
    child = pexpect.spawn("helix", ["doc.md"], cwd=tmp_path, env=env, encoding="utf-8", dimensions=(40, 120), timeout=15)
    try:
        child.expect("doc.md")
        time.sleep(0.4)
        _drain(child)
        child.send(pre)
        time.sleep(0.3)
        _drain(child)
        for step in steps:
            _send(child, step)
        child.send(post)
        time.sleep(0.3)
        _drain(child)
        child.send("\x1b")
        time.sleep(0.2)
        _drain(child)
        child.send(":wq\r")
        child.expect(pexpect.EOF)
    finally:
        child.close(force=True)
    return doc.read_text(encoding="utf-8")


def test_marker_macro_inserts_token_and_keeps_insert_position(tmp_path):
    result = run_helix_marker(tmp_path, "Hello\n", pre="A", steps=MARKER_STEPS, post="Z")
    assert result == "Hello[M1]Z\n"
