import json
import os
import re
import shutil
import subprocess
import time
from pathlib import Path

import pexpect
import pytest

ROOT = Path(__file__).resolve().parents[2]
BIN = Path(os.environ.get("VOICE_BRIDGE_BIN", "native/target/release/voice-bridge"))
if not BIN.is_absolute():
    BIN = ROOT / BIN

HELIX = shutil.which("hx")

pytestmark = [
    pytest.mark.integration,
    pytest.mark.skipif(HELIX is None, reason="hx is not on PATH"),
]


def _drain(child):
    while True:
        try:
            data = child.read_nonblocking(65536, timeout=0.05)
        except Exception:
            return
        if not data:
            return


def _send_argv(child, args):
    """Replay one recorded wtype argv call into the Helix PTY."""
    if args and args[0] == "--":
        child.send(args[1])
        time.sleep(0.5)
        _drain(child)
        return
    if "-k" not in args:
        raise AssertionError(f"unsupported wtype argv: {args!r}")
    index = args.index("-k")
    name = args[index + 1]
    mods = []
    for i, arg in enumerate(args):
        if arg == "-M" and i + 1 < len(args):
            mods.append(args[i + 1])
    if name == "Escape":
        child.send("\x1b")
    elif name == "Return":
        child.send("\r")
    elif name == "BackSpace":
        child.send("\x7f")
    elif tuple(mods) == ("ctrl",) and len(name) == 1:
        child.send(chr(ord(name.lower()) - ord("a") + 1))
    else:
        raise AssertionError(f"unsupported key: {args!r}")
    time.sleep(0.35 if name == "Escape" else 0.1)
    _drain(child)


def _lua_literal(value):
    if isinstance(value, dict):
        items = ", ".join(f"{key} = {_lua_literal(item)}" for key, item in value.items())
        return "{" + items + "}"
    if isinstance(value, list):
        return "{" + ", ".join(_lua_literal(item) for item in value) + "}"
    return json.dumps(value, ensure_ascii=False)


def _write_driver(plugin_dir: Path, ops):
    helix_src = (ROOT / "plugins" / "helix.lua").read_text(encoding="utf-8")
    driver = f"""
local helix_src = [==[
{helix_src}
]==]
local helix = assert(load(helix_src))()
return {{
  validate = function()
    helix.on_ops({_lua_literal(ops)})
  end,
}}
"""
    plugin_dir.mkdir(parents=True, exist_ok=True)
    (plugin_dir / "driver.lua").write_text(driver, encoding="utf-8")


def _wait_socket(socket_path: Path, proc, timeout=10.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if socket_path.exists():
            return
        if proc.poll() is not None:
            out, err = proc.communicate()
            raise AssertionError(
                f"voice-bridge exited early ({proc.returncode}): {err.decode(errors='replace')}{out.decode(errors='replace')}"
            )
        time.sleep(0.02)
    raise AssertionError("voice-bridge did not bind its socket")


def _read_calls(log_path: Path):
    if not log_path.exists():
        return []
    calls = []
    for line in log_path.read_text(encoding="utf-8").splitlines():
        if not line:
            continue
        calls.append([part for part in line.split("\x1f") if part])
    return calls


def _run_binary(tmp_path: Path, ops):
    bindir = tmp_path / "bin"
    bindir.mkdir(exist_ok=True)
    wtype = bindir / "wtype"
    wtype_log = tmp_path / "wtype.log"
    wtype.write_text(
        "#!/bin/sh\n"
        f"log='{wtype_log}'\n"
        "sep=$(printf '\\037')\n"
        "{\n"
        "  for arg in \"$@\"; do printf '%s%s' \"$sep\" \"$arg\"; done\n"
        "  printf '\\n'\n"
        "} >> \"$log\"\n",
        encoding="utf-8",
    )
    wtype.chmod(0o755)
    plugin_dir = tmp_path / "plugins"
    _write_driver(plugin_dir, ops)
    socket_path = tmp_path / "run" / "voice-bridge.sock"
    config = tmp_path / "config.toml"
    config.write_text(
        f'plugin_dir = "{plugin_dir}"\n'
        'plugins = ["driver"]\n'
        f'wtype_bin = "{wtype}"\n'
        "key_delay_ms = 0\n"
        f'socket_path = "{socket_path}"\n',
        encoding="utf-8",
    )
    env = os.environ.copy()
    env.update(
        {
            "HOME": str(tmp_path / "home"),
            "XDG_CONFIG_HOME": str(tmp_path / "xdg"),
            "XDG_DATA_HOME": str(tmp_path / "data"),
            "XDG_CACHE_HOME": str(tmp_path / "cache"),
            "XDG_STATE_HOME": str(tmp_path / "state"),
            "XDG_RUNTIME_DIR": str(tmp_path / "run"),
        }
    )
    proc = subprocess.Popen(
        [str(BIN), "--config", str(config), "serve"],
        cwd=tmp_path,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        _wait_socket(socket_path, proc)
        return _read_calls(wtype_log), proc
    except Exception:
        proc.terminate()
        proc.wait(timeout=5)
        raise


def run_helix(tmp_path, initial, pre="", ops=(), post="", read_path=None):
    doc = tmp_path / "doc.md"
    doc.write_text(initial, encoding="utf-8")
    for name in ("home", "xdg", "data", "cache", "state", "run"):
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
    child = pexpect.spawn(HELIX, ["doc.md"], cwd=tmp_path, env=env, encoding="utf-8", dimensions=(40, 120), timeout=15)
    proc = None
    try:
        child.expect("doc.md")
        time.sleep(0.4)
        _drain(child)
        if pre:
            child.send(pre)
            time.sleep(0.3)
            _drain(child)
        calls, proc = _run_binary(tmp_path, list(ops))
        for argv in calls:
            _send_argv(child, argv)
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
        if proc is not None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        child.close(force=True)
    return (read_path or doc).read_text(encoding="utf-8")


def _two_chunks():
    return [
        {"op": "append", "segment": 0, "text": "ABC"},
        {"op": "append", "segment": 0, "text": "DEF"},
    ]


def test_typed_chunks_append_in_insert_mode(tmp_path):
    assert run_helix(tmp_path, "Hello\n", pre="A", ops=_two_chunks()) == "HelloABCDEF\n"


def test_typed_chunks_append_mid_line_in_insert_mode(tmp_path):
    assert run_helix(tmp_path, "HelloWorld\n", pre="lli", ops=_two_chunks()) == "HeABCDEFlloWorld\n"


def test_marker_in_insert_mode(tmp_path):
    steps = [{"op": "command", "name": "type_marker", "args": {"number": 1}}]
    assert run_helix(tmp_path, "Hello\n", pre="A", ops=steps, post="Z") == "Hello[M1] Z\n"


def test_marker_mid_line_in_insert_mode(tmp_path):
    steps = [{"op": "command", "name": "type_marker", "args": {"number": 1}}]
    assert run_helix(tmp_path, "HelloWorld\n", pre="lli", ops=steps, post="Z") == "He[M1] ZlloWorld\n"


def test_typed_paragraphs_use_return_steps_in_insert_mode(tmp_path):
    steps = [{"op": "append", "segment": 0, "text": "One.\n\nTwo.\n\n"}]
    assert run_helix(tmp_path, "Hello\n", pre="i", ops=steps) == "One.\n\nTwo.\n\nHello\n"


def test_streamed_chunks_and_marker_keep_order(tmp_path):
    steps = [
        {"op": "append", "segment": 0, "text": "Hello"},
        {"op": "append", "segment": 0, "text": " world."},
        {"op": "append", "segment": 0, "text": " "},
        {"op": "command", "name": "type_marker", "args": {"number": 1}},
        {"op": "append", "segment": 0, "text": "Next"},
    ]
    assert run_helix(tmp_path, "Z\n", pre="i", ops=steps) == "Hello world. [M1] NextZ\n"


def test_backspace_deletes_typed_character(tmp_path):
    steps = [
        {"op": "append", "segment": 0, "text": "ab"},
        {"op": "replace", "segment": 0, "count": 1, "text": ""},
        {"op": "append", "segment": 0, "text": "c"},
    ]
    assert run_helix(tmp_path, "Hello\n", pre="i", ops=steps) == "acHello\n"


def test_backspace_deletes_multibyte_character(tmp_path):
    steps = [
        {"op": "append", "segment": 0, "text": "aé"},
        {"op": "replace", "segment": 0, "count": 1, "text": ""},
        {"op": "append", "segment": 0, "text": "c"},
    ]
    assert run_helix(tmp_path, "Hello\n", pre="i", ops=steps) == "acHello\n"


def test_default_plugins_marker_log_and_helix_typing(tmp_path):
    bindir = tmp_path / "bin"
    bindir.mkdir(exist_ok=True)
    wtype = bindir / "wtype"
    wtype_log = tmp_path / "wtype.log"
    wtype.write_text(
        "#!/bin/sh\n"
        f"log='{wtype_log}'\n"
        "sep=$(printf '\\037')\n"
        "{\n"
        "  for arg in \"$@\"; do printf '%s%s' \"$sep\" \"$arg\"; done\n"
        "  printf '\\n'\n"
        "} >> \"$log\"\n",
        encoding="utf-8",
    )
    wtype.chmod(0o755)
    stt_worker = bindir / "fake-stt-worker"
    stt_worker.write_text(
        "#!/bin/sh\n"
        "printf '{\"event\":\"ready\"}\\n'\n"
        "while IFS= read -r line; do\n"
        "  case \"$line\" in *'\"shutdown\"'*) exit 0 ;; esac\n"
        "done\n",
        encoding="utf-8",
    )
    stt_worker.chmod(0o755)
    plugin_dir = tmp_path / "plugins"
    plugin_dir.mkdir()
    markers_path = tmp_path / "markers.md"
    (tmp_path / "run").mkdir()
    socket_path = tmp_path / "run" / "voice-bridge.sock"
    config = tmp_path / "config.toml"
    config.write_text(
        f'plugin_dir = "{plugin_dir}"\n'
        f'wtype_bin = "{wtype}"\n'
        f'stt_worker_bin = "{stt_worker}"\n'
        f'markers_path = "{markers_path}"\n'
        "key_delay_ms = 0\n"
        'player_cmd = ["/bin/true"]\n'
        f'socket_path = "{socket_path}"\n',
        encoding="utf-8",
    )
    env = os.environ.copy()
    env.update(
        {
            "HOME": str(tmp_path / "home"),
            "XDG_CONFIG_HOME": str(tmp_path / "xdg"),
            "XDG_DATA_HOME": str(tmp_path / "data"),
            "XDG_CACHE_HOME": str(tmp_path / "cache"),
            "XDG_STATE_HOME": str(tmp_path / "state"),
            "XDG_RUNTIME_DIR": str(tmp_path / "run"),
        }
    )
    proc = subprocess.Popen(
        [str(BIN), "--config", str(config), "serve"],
        cwd=tmp_path,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        _wait_socket(socket_path, proc)
        import socket

        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
            client.settimeout(5)
            client.connect(str(socket_path))
            client.sendall(b'{"cmd":"command","name":"marker"}\n')
            reply = b""
            while not reply.endswith(b"\n"):
                chunk = client.recv(4096)
                if not chunk:
                    break
                reply += chunk
        assert json.loads(reply.decode())["ok"] is True

        deadline = time.time() + 5.0
        while time.time() < deadline:
            if markers_path.exists() and wtype_log.exists():
                calls = _read_calls(wtype_log)
                if calls:
                    break
            time.sleep(0.05)
        text = markers_path.read_text(encoding="utf-8")
        lines = [line for line in text.splitlines() if line.startswith("- [M1] ")]
        assert len(lines) == 1, text
        assert re.match(
            r"^- \[M1\] \d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2} \[prose\] \u2014 \(no utterance\)$",
            lines[0],
        ), lines[0]
        calls = _read_calls(wtype_log)
        assert ["--", "[M1] "] in calls, calls
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
