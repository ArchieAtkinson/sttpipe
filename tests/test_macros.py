import pytest
from voice_bridge.macros import Key, Text, escape_regex, render_action
from voice_bridge.parser import Action


def test_delete_paragraph(config):
    assert render_action(Action("delete_paragraph"), config) == [Key("Escape"), Text("map"), Text("d"), Text("i")]


def test_move_selection(config):
    assert render_action(Action("move_selection", {"where": "top"}), config) == [
        Key("Escape"), Text("d"), Text("gg"), Text("P"), Text("k"), Text("o"),
    ]
    assert render_action(Action("move_selection", {"where": "bottom"}), config) == [
        Key("Escape"), Text("d"), Text("ge"), Text("o"), Key("Escape"), Text("p"), Text("k"), Text("o"),
    ]


def test_goto_heading_escapes_regex(config):
    assert render_action(Action("goto_heading", {"target": "C++ (beta)/2"}), config) == [
        Key("Escape"), Text(r"/(?i)C\+\+ \(beta\)/2"), Key("Return"), Text("gl"), Text("a"),
    ]


def test_replace_selects_then_changes_with_literal_text(config):
    assert render_action(Action("replace", {"old": "a/b.c", "new": "$5 / 2"}), config) == [
        Key("Escape"), Key("s", ("ctrl",)), Text("%"), Text(r"sa/b\.c"), Key("Return"),
        Text("c"), Text("$5 / 2"), Key("Escape"), Key("o", ("ctrl",)), Key("o", ("ctrl",)), Text("i"),
    ]


def test_insert_at_heading_opens_line(config):
    assert render_action(Action("insert_at_heading", {"target": "Morning"}), config) == [
        Key("Escape"), Text("/(?i)Morning"), Key("Return"), Text("o"),
    ]


def test_open_pad_uses_config_path(config):
    steps = render_action(Action("open_pad"), config)
    assert steps[1] == Text(f":open {config.pad_path}")
    assert steps[-1] == Text("a")


def test_simple_macros(config):
    assert render_action(Action("goto_top"), config) == [Key("Escape"), Text("gg"), Text("i")]
    assert render_action(Action("goto_bottom"), config) == [Key("Escape"), Text("ge"), Text("gl"), Text("a")]
    assert render_action(Action("save"), config) == [Key("Escape"), Text(":w"), Key("Return"), Text("i")]
    assert render_action(Action("new_paragraph"), config) == [Key("Escape"), Text("o"), Key("Return")]
    assert render_action(Action("undo"), config) == [Key("Escape"), Text("u"), Text("i")]
    assert render_action(Action("redo"), config) == [Key("Escape"), Text("U"), Text("i")]


def test_unknown_action_raises(config):
    with pytest.raises(ValueError, match="unknown action: nope"):
        render_action(Action("nope"), config)


def test_escaping_helper():
    assert escape_regex("C++ (beta)/2") == r"C\+\+ \(beta\)/2"


def test_missing_or_bad_args_raise(config):
    with pytest.raises(ValueError):
        render_action(Action("move_selection", {"where": "sideways"}), config)
    with pytest.raises(ValueError):
        render_action(Action("replace", {"old": "x"}), config)
    with pytest.raises(ValueError):
        render_action(Action("goto_heading", {"target": "  "}), config)
