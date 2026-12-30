import base64
import sys
import threading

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
                          "committed": "x" * seen, "tentative": "?"}), flush=True)
    elif cmd["cmd"] == "end":
        print(json.dumps({"event": "final", "segment": segment,
                          "text": "x" * seen + "."}), flush=True)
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

    def on_update(segment, committed, tentative):
        updates.append((segment, committed, tentative))

    def on_final(segment, text):
        finals.append((segment, text))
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
        assert updates[-1] == (3, "xxxxx", "?")
        assert finals == [(3, "xxxxx.")]
    finally:
        worker.close()
