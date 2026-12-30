import dataclasses
import os
import shutil
import time
from pathlib import Path

import pexpect
import pytest

from voice_bridge.macros import Key, render_action
from voice_bridge.parser import Action

pytestmark = [
    pytest.mark.integration,
    pytest.mark.skipif(shutil.which("helix") is None, reason="helix is not on PATH"),
]


def _drain(child) -> None:
    while True:
        try:
            data = child.read_nonblocking(65536, timeout=0.05)
        except Exception:
            return
        if not data:
            return


def _send_step(child, step):
    if isinstance(step, Key):
        if step.name == "Escape":
            child.send("\x1b")
        elif step.name == "Return":
            child.send("\r")
        elif step.mods == ("ctrl",) and len(step.name) == 1:
            child.send(chr(ord(step.name.lower()) - ord("a") + 1))
        else:
            raise AssertionError(f"unsupported key in fixture helper: {step!r}")
    else:
        child.send(step.text)
    time.sleep(0.4 if isinstance(step, Key) and step.name == "Escape" else 0.08)
    _drain(child)


def run_helix(tmp_path: Path, initial: str, pre: str = "", steps=(), post: str = "", read_path: Path | None = None) -> str:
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
            _send_step(child, step)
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


def test_delete_paragraph_from_normal_mode(config, tmp_path):
    steps = render_action(Action("delete_paragraph"), config)
    result = run_helix(tmp_path, "Alpha one.\nAlpha two.\n\nBeta stays.\n", steps=steps, post="Z")
    assert result == "ZBeta stays.\n"


def test_delete_paragraph_from_insert_mode(config, tmp_path):
    steps = render_action(Action("delete_paragraph"), config)
    result = run_helix(tmp_path, "Alpha one.\nAlpha two.\n\nBeta stays.\n", pre="i", steps=steps, post="Z")
    assert result == "ZBeta stays.\n"


def test_move_selection_to_top(config, tmp_path):
    steps = render_action(Action("move_selection", {"where": "top"}), config)
    result = run_helix(tmp_path, "One.\n\nTwo.\n\nThree.\n", pre="3Gmap", steps=steps, post="Z")
    assert result == "Two.\nZ\n\nOne.\n\nThree.\n"


def test_move_selection_to_bottom(config, tmp_path):
    steps = render_action(Action("move_selection", {"where": "bottom"}), config)
    result = run_helix(tmp_path, "One.\n\nTwo.\n\nThree.\n", pre="3Gmap", steps=steps, post="Z")
    assert result == "One.\n\nThree.\n\nTwo.\nZ\n\n"


def test_goto_heading_ends_at_line_end_in_insert(config, tmp_path):
    steps = render_action(Action("goto_heading", {"target": "Morning"}), config)
    result = run_helix(tmp_path, "# Morning\n\nBody.\n", steps=steps, post="Z")
    assert result == "# MorningZ\n\nBody.\n"


def test_goto_heading_with_regex_metacharacters(config, tmp_path):
    steps = render_action(Action("goto_heading", {"target": "C++ (beta)"}), config)
    result = run_helix(tmp_path, "# C++ (beta)\n\nBody.\n", steps=steps, post="Z")
    assert result == "# C++ (beta)Z\n\nBody.\n"


def test_insert_at_heading_opens_line_below(config, tmp_path):
    steps = render_action(Action("insert_at_heading", {"target": "Evening"}), config)
    result = run_helix(tmp_path, "# Morning\n\nBody.\n\n## Evening\n", steps=steps, post="X")
    assert result == "# Morning\n\nBody.\n\n## Evening\nX\n"


def test_goto_top_ends_at_start_in_insert(config, tmp_path):
    steps = render_action(Action("goto_top"), config)
    result = run_helix(tmp_path, "One.\n\nTwo.\n", pre="2G", steps=steps, post="Z")
    assert result == "ZOne.\n\nTwo.\n"


def test_goto_bottom_ends_at_end_of_file_in_insert(config, tmp_path):
    steps = render_action(Action("goto_bottom"), config)
    result = run_helix(tmp_path, "One.\n\nTwo.\n", steps=steps, post="Z")
    assert result == "One.\n\nTwo.Z\n"


def test_new_paragraph_is_ready_to_type(config, tmp_path):
    steps = render_action(Action("new_paragraph"), config)
    result = run_helix(tmp_path, "One.\n\nTwo.\n", steps=steps, post="Z")
    assert result == "One.\nZ\n\nTwo.\n"


def test_undo_leaves_insert_mode(config, tmp_path):
    steps = render_action(Action("undo"), config)
    result = run_helix(tmp_path, "Alpha.\n\nBeta.\n", pre="ggmapd", steps=steps, post="Z")
    assert result == "ZAlpha.\n\nBeta.\n"


def test_redo_leaves_insert_mode(config, tmp_path):
    steps = render_action(Action("redo"), config)
    result = run_helix(tmp_path, "Alpha.\n\nBeta.\n", pre="ggmapd", steps=steps, post="Z")
    assert result == "ZBeta.\n"


def test_save_leaves_insert_mode(config, tmp_path):
    steps = render_action(Action("save"), config)
    result = run_helix(tmp_path, "One.\n", steps=steps, post="Z")
    assert result == "ZOne.\n"


def test_replace_is_literal_and_returns_to_cursor(config, tmp_path):
    steps = render_action(Action("replace", {"old": "5 dollars", "new": "$10 (approx)"}), config)
    result = run_helix(tmp_path, "First line.\nCost is 5 dollars.\n", pre="2G", steps=steps, post="Z")
    assert result == "First line.\nZCost is $10 (approx).\n"


def test_replace_all_matches_with_metacharacters(config, tmp_path):
    steps = render_action(Action("replace", {"old": "a/b.c", "new": "$5 / 2"}), config)
    result = run_helix(tmp_path, "a/b.c and a/b.c\nSecond a/b.c.\n", steps=steps, post="Z")
    assert result == "Z$5 / 2 and $5 / 2\nSecond $5 / 2.\n"


def test_open_pad_with_spaces_in_path(config, tmp_path):
    pad = tmp_path / "my notes" / "my pad.md"
    pad.parent.mkdir()
    pad.write_text("Pad line.\n", encoding="utf-8")
    cfg = dataclasses.replace(config, pad_path=pad)
    steps = render_action(Action("open_pad"), cfg)
    result = run_helix(tmp_path, "Doc.\n", steps=steps, post="Z", read_path=pad)
    assert result == "Pad line.Z\n"
