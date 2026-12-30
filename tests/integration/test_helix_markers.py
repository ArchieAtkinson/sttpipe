import os
import shutil
import time

import pexpect
import pytest

from voice_bridge.helix import marker_steps, text_steps, type_steps
from voice_bridge.wtype import Key, Text

pytestmark = [
    pytest.mark.integration,
    pytest.mark.skipif(shutil.which("helix") is None, reason="helix is not on PATH"),
]

PREPARE = [Key("Escape"), Key("Escape"), Text("i")]
MARKER_TAIL = [Key("Escape"), Key("s", ("ctrl",)), Text("i")]


def _drain(child):
    while True:
        try:
            data = child.read_nonblocking(65536, timeout=0.05)
        except Exception:
            return
        if not data:
            return


def _send(child, step):
    if isinstance(step, str):
        child.send(step)
        time.sleep(0.5)
        _drain(child)
        return
    if isinstance(step, Key):
        if step.name == "Escape":
            child.send("\x1b")
        elif step.name == "Return":
            child.send("\r")
        elif step.name == "BackSpace":
            child.send("\x7f")
        elif step.mods == ("ctrl",) and len(step.name) == 1:
            child.send(chr(ord(step.name.lower()) - ord("a") + 1))
        else:
            raise AssertionError(f"unsupported key: {step!r}")
    else:
        child.send(step.text)
    time.sleep(0.35 if isinstance(step, Key) and step.name == "Escape" else 0.1)
    _drain(child)


def run_helix(tmp_path, initial, pre="", steps=(), post="", read_path=None):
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
        if pre:
            child.send(pre)
            time.sleep(0.3)
            _drain(child)
        for step in steps:
            _send(child, step)
        if post:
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
    return (read_path or doc).read_text(encoding="utf-8")


def _two_chunks():
    return [*type_steps("ABC"), *type_steps("DEF")]


def test_prepare_orders_two_typed_chunks_from_normal_mode(tmp_path):
    assert run_helix(tmp_path, "Hello\n", steps=_two_chunks()) == "ABCDEFHello\n"


def test_prepare_orders_two_typed_chunks_from_insert_mode(tmp_path):
    assert run_helix(tmp_path, "Hello\n", pre="A", steps=_two_chunks()) == "HelloABCDEF\n"


def test_prepare_orders_two_typed_chunks_from_insert_mid_line(tmp_path):
    assert run_helix(tmp_path, "HelloWorld\n", pre="lli", steps=_two_chunks()) == "HeABCDEFlloWorld\n"


def test_marker_from_normal_mode(tmp_path):
    assert run_helix(tmp_path, "Hello\n", steps=marker_steps(1), post="Z") == "[M1] ZHello\n"


def test_marker_in_insert_mode(tmp_path):
    assert run_helix(tmp_path, "Hello\n", pre="A", steps=marker_steps(1), post="Z") == "Hello[M1] Z\n"


def test_marker_mid_line_in_insert_mode(tmp_path):
    assert run_helix(tmp_path, "HelloWorld\n", pre="lli", steps=marker_steps(1), post="Z") == "He[M1] ZlloWorld\n"


def test_typed_paragraphs_use_return_steps_from_normal_mode(tmp_path):
    steps = [*type_steps("One.\n\nTwo.\n\n")]
    assert run_helix(tmp_path, "Hello\n", steps=steps) == "One.\n\nTwo.\n\nHello\n"


def test_streamed_chunks_and_marker_keep_order(tmp_path):
    steps = [*type_steps("Hello"), *type_steps(" world."), *type_steps(" "), *marker_steps(1), *type_steps("Next")]
    assert run_helix(tmp_path, "Z\n", steps=steps) == "Hello world. [M1] NextZ\n"


def test_backspace_deletes_typed_character(tmp_path):
    steps = [*type_steps("ab"), Key("BackSpace"), *text_steps("c")]
    assert run_helix(tmp_path, "Hello\n", steps=steps) == "acHello\n"


def test_backspace_deletes_multibyte_character(tmp_path):
    steps = [*type_steps("aé"), Key("BackSpace"), *text_steps("c")]
    assert run_helix(tmp_path, "Hello\n", steps=steps) == "acHello\n"
