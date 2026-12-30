import os
import shutil
import time
from pathlib import Path

import pexpect
import pytest

from voice_bridge.macros import Key, Text, render_action
from voice_bridge.parser import Action

pytestmark = [
    pytest.mark.integration,
    pytest.mark.skipif(shutil.which("helix") is None, reason="helix is not on PATH"),
]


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


def run_helix(tmp_path: Path, initial: str, pre: str = "", steps=(), post: str = "") -> str:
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
        if pre:
            child.send(pre)
            time.sleep(0.3)
        for step in steps:
            _send_step(child, step)
        if post:
            child.send(post)
            time.sleep(0.3)
        child.send("\x1b")
        time.sleep(0.2)
        child.send(":wq\r")
        child.expect(pexpect.EOF)
    finally:
        child.close(force=True)
    return doc.read_text(encoding="utf-8")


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


def test_goto_heading_ends_at_line_end_in_insert(config, tmp_path):
    steps = render_action(Action("goto_heading", {"target": "Morning"}), config)
    result = run_helix(tmp_path, "# Morning\n\nBody.\n", steps=steps, post="Z")
    assert result == "# MorningZ\n\nBody.\n"


def test_insert_at_heading_opens_line_below(config, tmp_path):
    steps = render_action(Action("insert_at_heading", {"target": "Evening"}), config)
    result = run_helix(tmp_path, "# Morning\n\nBody.\n\n## Evening\n", steps=steps, post="X")
    assert result == "# Morning\n\nBody.\n\n## Evening\nX\n"


def test_replace_is_literal_and_returns_to_cursor(config, tmp_path):
    steps = render_action(Action("replace", {"old": "5 dollars", "new": "$10 (approx)"}), config)
    result = run_helix(tmp_path, "First line.\nCost is 5 dollars.\n", pre="2G", steps=steps, post="Z")
    assert result == "First line.\nZCost is $10 (approx).\n"
