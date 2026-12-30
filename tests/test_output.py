import pytest
from voice_bridge.output import SegmentOutput


def test_feed_and_finish_match_formatter():
    out = SegmentOutput("thought")
    chunks = [out.feed("hel"), out.feed("lo "), out.finish()]
    assert "".join(chunks) == "*hello*"
    assert out.emitted == "*hello*"
    assert out.content is True


def test_remove_retypes_only_needed_suffix():
    out = SegmentOutput("thought")
    assert out.feed("hello") == "*hello"
    assert out.remove(2) == (2, "")
    assert out.emitted == "*hel"
    assert out.feed("p") == "p"
    assert out.emitted == "*help"


def test_remove_through_escaped_thought_content():
    out = SegmentOutput("thought")
    assert out.feed("a*b") == "*a\\*b"
    assert out.remove(1) == (1, "")
    assert out.emitted == "*a\\*"
    assert out.finish() == "*"


def test_replace_trailing_text():
    out = SegmentOutput("prose")
    out.feed("hello")
    assert out.replace(2, "XY") == (2, "XY")
    assert out.emitted == "helXY"


def test_remove_entire_segment_output():
    out = SegmentOutput("prose")
    out.feed("hi")
    assert out.remove(2) == (2, "")
    assert out.emitted == ""
    assert out.content is False


def test_remove_out_of_range_and_closed_rejected():
    out = SegmentOutput("prose")
    out.feed("hi")
    with pytest.raises(ValueError):
        out.remove(3)
    out.finish()
    with pytest.raises(ValueError):
        out.remove(1)
    with pytest.raises(ValueError):
        out.replace(1, "x")


def test_comment_double_dash_remove_and_finish():
    out = SegmentOutput("comment")
    assert out.feed("a--b") == "<!-- a- -b"
    assert out.remove(1) == (1, "")
    assert out.emitted == "<!-- a- -"
    assert out.finish() == " -->"
    assert out.emitted == "<!-- a- - -->"


def test_comment_double_dash_replace_and_finish():
    out = SegmentOutput("comment")
    assert out.feed("a--b") == "<!-- a- -b"
    assert out.replace(1, "c") == (1, "c")
    assert out.emitted == "<!-- a- -c"
    assert out.finish() == " -->"
    assert out.emitted == "<!-- a- -c -->"


def test_discard_pending_whitespace_trims_raw_for_later_remove():
    out = SegmentOutput("prose")
    assert out.feed("Hello ") == "Hello"
    out.discard_pending_whitespace()
    assert out.raw == "Hello"
    assert out.feed(".") == "."
    assert out.emitted == "Hello."
    assert out.raw == "Hello."
    assert out.remove(1) == (1, "")
    assert out.emitted == "Hello"
    assert out.finish() == ""


def test_discard_pending_whitespace_trims_raw_for_later_replace():
    out = SegmentOutput("prose")
    assert out.feed("Hello ") == "Hello"
    out.discard_pending_whitespace()
    assert out.feed(". ") == "."
    assert out.emitted == "Hello."
    assert out.replace(1, "!") == (1, "!")
    assert out.emitted == "Hello!"
    assert out.raw == "Hello!"
    assert out.finish() == ""
