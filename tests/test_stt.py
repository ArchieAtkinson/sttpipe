import base64
import sys
import threading

from voice_bridge.plugin_api import SttToken
from voice_bridge.stt import SttProcess

WORKER = r"""
import base64, json, sys
print(json.dumps({"event": "ready"}), flush=True)
segment = None
seen = 0
for line in sys.stdin:
    cmd = json.loads(line)
    if cmd["cmd"] == "begin":
        segment = cmd["segment"]
        seen = 0
        print(json.dumps({"event": "ready"}), flush=True)
    elif cmd["cmd"] == "audio":
        seen += len(base64.b64decode(cmd["pcm"])) // 4
        print(json.dumps({"event": "update", "segment": segment,
                          "committed": "x" * seen, "tentative": "?",
                          "tokens": [{"text": "x", "t0_ms": 0, "t1_ms": 100}]}), flush=True)
    elif cmd["cmd"] == "end":
        print(json.dumps({"event": "final", "segment": segment,
                          "text": "x" * seen + ".",
                          "tokens": [{"text": "done", "t0_ms": 100, "t1_ms": 200}]}), flush=True)
    elif cmd["cmd"] == "shutdown":
        break
"""

WORKER_NO_TOKENS = r"""
import base64, json, sys
print(json.dumps({"event": "ready"}), flush=True)
segment = None
for line in sys.stdin:
    cmd = json.loads(line)
    if cmd["cmd"] == "begin":
        segment = cmd["segment"]
    elif cmd["cmd"] == "audio":
        print(json.dumps({"event": "update", "segment": segment,
                          "committed": "a", "tentative": ""}), flush=True)
    elif cmd["cmd"] == "end":
        print(json.dumps({"event": "final", "segment": segment,
                          "text": "a"}), flush=True)
    elif cmd["cmd"] == "shutdown":
        break
"""


def test_stt_process_roundtrip_and_base64_audio():
    updates = []
    finals = []
    errors = []
    ready = threading.Event()
    done = threading.Event()

    def on_ready():
        ready.set()

    def on_update(segment, committed, tentative, tokens):
        updates.append((segment, committed, tentative, tokens))

    def on_final(segment, text, tokens):
        finals.append((segment, text, tokens))
        done.set()

    worker = SttProcess([sys.executable, "-c", WORKER], log=lambda _: None)
    worker.start(on_update=on_update, on_final=on_final, on_error=errors.append, on_ready=on_ready)
    try:
        assert ready.wait(2)
        worker.begin(3, {"mode": "cache_aware", "att_right": 6})
        worker.feed(3, b"\0" * (4 * 3))
        worker.feed(3, b"\0" * (4 * 2))
        worker.end(3)
        assert done.wait(3)
        assert errors == []
        assert updates[-1] == (3, "xxxxx", "?", [SttToken("x", 0, 100)])
        assert finals == [(3, "xxxxx.", [SttToken("done", 100, 200)])]
    finally:
        worker.close()


def test_stt_process_missing_tokens_yields_empty_list():
    updates = []
    finals = []
    errors = []
    ready = threading.Event()
    done = threading.Event()

    def on_update(segment, committed, tentative, tokens):
        updates.append((segment, committed, tentative, tokens))

    def on_final(segment, text, tokens):
        finals.append((segment, text, tokens))
        done.set()

    worker = SttProcess([sys.executable, "-c", WORKER_NO_TOKENS], log=lambda _: None)
    worker.start(
        on_update=on_update,
        on_final=on_final,
        on_error=errors.append,
        on_ready=ready.set,
    )
    try:
        assert ready.wait(2)
        worker.begin(1, {"mode": "cache_aware", "att_right": 6})
        worker.feed(1, b"\0" * (4 * 2))
        worker.end(1)
        assert done.wait(3)
        assert errors == []
        assert updates == [(1, "a", "", [])]
        assert finals == [(1, "a", [])]
    finally:
        worker.close()
