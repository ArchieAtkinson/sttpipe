import math
from dataclasses import replace

import pytest
from voice_bridge.config import DEFAULT_OVERLAY_BINDS
from voice_bridge.overlay import (
    OFFLINE,
    OverlaySnapshot,
    fetch_snapshot,
    render_snapshot,
    resolve_overlay_binds,
    smooth_meter,
    snapshot_from_reply,
)


def test_recording_reply_becomes_live_snapshot():
    snapshot = snapshot_from_reply(
        {"ok": True, "state": "recording", "tag": "thought", "input_level": 0.42}
    )
    assert snapshot == OverlaySnapshot(True, "recording", "thought", 0.42)
    view = render_snapshot(snapshot)
    assert view.headline == "RECORDING · thought"
    assert view.meter == 0.42
    assert view.style == "recording"


def test_idle_reply_shows_idle_and_an_empty_meter():
    snapshot = snapshot_from_reply(
        {"ok": True, "state": "idle", "tag": "comment", "input_level": 0.8}
    )
    view = render_snapshot(snapshot)
    assert view.headline == "IDLE · comment"
    assert view.meter == 0.0
    assert view.style == "idle"


@pytest.mark.parametrize(
    "reply",
    [
        None,
        [],
        {},
        {"ok": False, "state": "recording", "tag": "prose", "input_level": 0.5},
        {"ok": True, "state": "weird", "tag": "prose", "input_level": 0.5},
        {"ok": True, "state": "recording", "tag": "", "input_level": 0.5},
        {"ok": True, "state": "recording", "input_level": 0.5},
    ],
)
def test_malformed_reply_is_offline(reply):
    assert snapshot_from_reply(reply) == OFFLINE


@pytest.mark.parametrize(
    "raw, expected",
    [("bad", 0.0), (math.nan, 0.0), (math.inf, 0.0), (-1.0, 0.0), (2.0, 1.0), (None, 0.0)],
)
def test_bad_levels_are_clamped_or_zeroed(raw, expected):
    snapshot = snapshot_from_reply(
        {"ok": True, "state": "recording", "tag": "prose", "input_level": raw}
    )
    assert snapshot.input_level == expected


def test_offline_view():
    view = render_snapshot(OFFLINE)
    assert view.headline == "OFFLINE"
    assert view.meter == 0.0
    assert view.style == "offline"


def test_smooth_meter_approaches_target_without_overshoot():
    value = 0.0
    values = []
    for _ in range(40):
        value = smooth_meter(value, 0.8, 0.016)
        values.append(value)
        assert 0.0 <= value <= 0.8
    assert values[0] > 0.0
    assert values == sorted(values)
    assert value == 0.8


def test_smooth_meter_decays_toward_zero_and_snaps():
    value = 0.6
    for _ in range(40):
        value = smooth_meter(value, 0.0, 0.016)
        assert 0.0 <= value <= 0.6
    assert value == 0.0


def test_smooth_meter_snaps_when_effectively_at_target():
    assert smooth_meter(0.9995, 1.0, 0.016) == 1.0
    assert smooth_meter(0.800, 0.8, 0.016) == 0.8


def test_overlay_binds_come_from_niri_config(config, tmp_path):
    niri = tmp_path / "config.kdl"
    niri.write_text(
        'binds {\n    Ctrl+D { spawn "voice-bridge" "session-toggle"; }\n'
        '    Ctrl+M { spawn "voice-bridge" "marker"; }\n}\n',
        encoding="utf-8",
    )
    cfg = replace(config, niri_config_path=niri, overlay_binds=None)
    assert resolve_overlay_binds(cfg) == (("Ctrl+D", "talk"), ("Ctrl+M", "marker"))


def test_explicit_overlay_binds_override_niri_config(config, tmp_path):
    niri = tmp_path / "config.kdl"
    niri.write_text(
        'binds { Ctrl+M { spawn "voice-bridge" "marker"; } }\n', encoding="utf-8"
    )
    cfg = replace(
        config,
        niri_config_path=niri,
        overlay_binds=(("Ctrl+O", "overlay"),),
    )
    assert resolve_overlay_binds(cfg) == (("Ctrl+O", "overlay"),)


def test_missing_niri_binds_fall_back_to_defaults(config, tmp_path):
    cfg = replace(
        config,
        niri_config_path=tmp_path / "missing.kdl",
        overlay_binds=None,
    )
    assert resolve_overlay_binds(cfg) == DEFAULT_OVERLAY_BINDS


def test_fetch_without_daemon_is_offline(tmp_path):
    assert fetch_snapshot(tmp_path / "missing.sock") == OFFLINE
