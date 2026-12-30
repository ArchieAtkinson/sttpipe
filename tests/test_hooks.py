import json
import sys
import time

import pytest
from voice_bridge.hooks import HookRunner, parse_actions
from voice_bridge.plugin_api import Action


def test_parse_actions_all_ops():
    raw = json.dumps([
        {"op": "append", "text": "x"},
        {"op": "remove", "count": 2},
        {"op": "replace", "count": 1, "text": "y"},
        {"op": "trigger", "command": "tag", "args": {"name": "thought"}},
        {"op": "command", "name": "jumplist", "args": {}},
    ])
    assert parse_actions(raw) == [
        Action(kind="append", text="x"),
        Action(kind="remove", count=2),
        Action(kind="replace", count=1, text="y"),
        Action(kind="trigger", command="tag", args={"name": "thought"}),
        Action(kind="command", command="jumplist", args={}),
    ]


@pytest.mark.parametrize("bad", ["not json", "{}", '[{"op":"append"}]', '[{"op":"nope"}]'])
def test_parse_actions_rejects_bad_output(bad):
    with pytest.raises(ValueError):
        parse_actions(bad)


def test_hook_runner_sends_payload_and_returns_actions(tmp_path):
    script = tmp_path / "hook.py"
    script.write_text(
        "import json, sys\n"
        "payload = json.load(sys.stdin)\n"
        "assert payload['event'] == 'marker'\n"
        "print(json.dumps([{'op': 'append', 'text': ' [hooked]'}]))\n",
        encoding="utf-8",
    )
    got = []
    done = __import__("threading").Event()
    def on_actions(actions):
        got.extend(actions)
        done.set()
    runner = HookRunner(
        {"marker": (f"{sys.executable} {script}",)},
        timeout_s=2,
        on_actions=on_actions,
    )
    try:
        runner.fire("marker", {"event": "marker", "at_sample": 0})
        assert done.wait(5)
        assert got == [Action(kind="append", text=" [hooked]")]
    finally:
        runner.close()


def test_hook_failures_are_logged_and_ignored(tmp_path):
    logs = []
    bad = tmp_path / "bad.py"
    bad.write_text("print('not json')\n", encoding="utf-8")
    failed = tmp_path / "fail.py"
    failed.write_text("import sys; sys.exit(3)\n", encoding="utf-8")
    slow = tmp_path / "slow.py"
    slow.write_text("import time; time.sleep(5)\n", encoding="utf-8")
    got = []
    runner = HookRunner(
        {
            "marker": (
                f"{sys.executable} {bad}",
                f"{sys.executable} {failed}",
                f"{sys.executable} {slow}",
            )
        },
        timeout_s=0.3,
        on_actions=got.extend,
        log=logs.append,
    )
    try:
        runner.fire("marker", {"event": "marker"})
        runner.close()
        assert got == []
        assert len(logs) == 3
    finally:
        pass


def test_hook_runner_ignores_fire_after_close(tmp_path):
    script = tmp_path / "hook.py"
    script.write_text(
        "import json\nprint(json.dumps([{'op': 'append', 'text': 'x'}]))\n",
        encoding="utf-8",
    )
    got = []
    runner = HookRunner(
        {"marker": (f"{sys.executable} {script}",)},
        timeout_s=2,
        on_actions=got.extend,
    )
    runner.close()
    runner.fire("marker", {"event": "marker"})
    time.sleep(0.2)
    assert got == []
