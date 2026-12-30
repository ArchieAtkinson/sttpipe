from datetime import datetime

from voice_bridge.markers import MarkerStore


def test_numbering_continues_from_file(tmp_path):
    path = tmp_path / "state" / "markers.md"
    store = MarkerStore(path)
    assert store.next_number() == 1
    assert store.next_number() == 2
    store.log(1, "prose", "Hello\nworld", now=datetime(2026, 12, 30, 12, 0, 0))
    assert path.read_text(encoding="utf-8") == "# voice-bridge markers\n\n- [M1] 2026-12-30 12:00:00 [prose] — Hello world\n"
    assert MarkerStore(path).next_number() == 2


def test_log_appends_and_defaults_for_empty_text(tmp_path):
    path = tmp_path / "markers.md"
    store = MarkerStore(path)
    store.log(1, "thought", "", now=datetime(2026, 1, 2, 3, 4, 5))
    store.log(2, "comment", "a note", now=datetime(2026, 1, 2, 3, 4, 6))
    lines = path.read_text(encoding="utf-8").splitlines()
    assert lines[0] == "# voice-bridge markers"
    assert lines[-2] == "- [M1] 2026-01-02 03:04:05 [thought] — (no utterance)"
    assert lines[-1] == "- [M2] 2026-01-02 03:04:06 [comment] — a note"
    assert MarkerStore(path).next_number() == 3


def test_ignores_unrelated_lines(tmp_path):
    path = tmp_path / "markers.md"
    path.write_text("# markers\n\n- [M4] x\nsome [M99] mention in prose\n- [M7] 2026-01-01 00:00:00 [prose] — seven\n", encoding="utf-8")
    assert MarkerStore(path).next_number() == 8
