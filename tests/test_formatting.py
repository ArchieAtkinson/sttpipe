import pytest
from voice_bridge.formatting import TAGS, IncrementalFormatter, format_block, format_chunk


def test_prose_inline_and_paragraph():
    assert format_chunk("  Hello there.  ", "prose") == "Hello there. "
    assert format_chunk("Hello there.", "prose", paragraph_end=True) == "Hello there.\n\n"


def test_thought_is_italic_with_escaped_asterisks():
    assert format_chunk("maybe *this* works", "thought") == r"*maybe \*this\* works* "
    assert format_chunk("a thought", "thought", paragraph_end=True) == "*a thought*\n\n"


def test_comment_is_html_comment_with_sanitised_dashes():
    assert format_chunk("check -- this", "comment") == "<!-- check - - this --> "
    assert format_chunk("check this", "comment", paragraph_end=True) == "<!-- check this -->\n\n"


def test_empty_body_formats_to_empty():
    assert format_chunk("   ", "prose") == ""
    assert format_chunk("", "thought", paragraph_end=True) == ""


def test_block_and_unknown_tag():
    assert format_block("x", "prose") == "x"
    assert TAGS == ("prose", "comment", "thought")
    with pytest.raises(ValueError):
        format_block("x", "aside")


def test_mixed_paragraph_example():
    joined = "".join(
        [
            format_chunk("I had an idea.", "prose"),
            format_chunk("maybe move the opening.", "thought"),
            format_chunk("check this fact.", "comment"),
            format_chunk("I'll continue.", "prose", paragraph_end=True),
        ]
    )
    assert joined == "I had an idea. *maybe move the opening.* <!-- check this fact. --> I'll continue.\n\n"


@pytest.mark.parametrize(
    "text",
    [
        "",
        "   ",
        "  Hello there.  ",
        "check -- this -- please",
        "---",
        "-a--b---c-",
        "maybe *this* works",
        "a * b ** c",
        "line one\nline two  ",
    ],
)
@pytest.mark.parametrize("tag", TAGS)
def test_incremental_matches_whole_block_for_every_split(tag, text):
    expected = format_block(text, tag)
    for split in range(len(text) + 1):
        formatter = IncrementalFormatter(tag)
        out = formatter.feed(text[:split]) + formatter.feed(text[split:]) + formatter.finish()
        assert out == expected, (tag, text, split)


def test_incremental_releases_comment_dash_only_when_resolved():
    formatter = IncrementalFormatter("comment")
    assert formatter.feed("a-") == "<!-- a"
    assert formatter.feed("-") == "- -"
    assert formatter.feed("b-") == "b"
    assert formatter.finish() == "- -->"
    assert "".join(["<!-- a", "- -", "b", "- -->"]) == format_block("a--b-", "comment")
