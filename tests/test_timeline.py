from voice_bridge.plugin_api import Token
from voice_bridge.timeline import Timeline


def test_timeline_payload_converts_samples_to_ms():
    timeline = Timeline()
    timeline.event("tag", 16000, name="thought")
    timeline.token(Token("hi ", 2, "thought", 8000, 16000))
    timeline.token(Token("there", 2, "thought"))
    payload = timeline.payload()
    assert payload["events"] == [
        {"name": "tag", "at_sample": 16000, "at_ms": 1000.0, "data": {"name": "thought"}}
    ]
    assert payload["tokens"][0] == {
        "text": "hi ",
        "segment": 2,
        "tag": "thought",
        "t0_sample": 8000,
        "t1_sample": 16000,
        "t0_ms": 500.0,
        "t1_ms": 1000.0,
    }
    assert payload["tokens"][1]["t0_ms"] is None
    assert payload["tokens"][1]["t1_ms"] is None
    payload["events"][0]["data"]["name"] = "changed"
    assert timeline.payload()["events"][0]["data"] == {"name": "thought"}
