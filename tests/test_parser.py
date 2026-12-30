import pytest
from voice_bridge.parser import Action, parse_command


@pytest.mark.parametrize(
    ("text", "expected"),
    [
        ("delete paragraph", Action("delete_paragraph")),
        ("Delete the paragraph.", Action("delete_paragraph")),
        ("um, delete this paragraph", Action("delete_paragraph")),
        ("move this selection to the top of the page", Action("move_selection", {"where": "top"})),
        ("move selection to bottom", Action("move_selection", {"where": "bottom"})),
        ("go to heading Morning Pages", Action("goto_heading", {"target": "Morning Pages"})),
        ("jump to section 2", Action("goto_heading", {"target": "2"})),
        ("insert at heading Morning Pages", Action("insert_at_heading", {"target": "Morning Pages"})),
        ("go to top of file", Action("goto_top")),
        ("go to the end of the document", Action("goto_bottom")),
        ("replace Tuesday with Friday", Action("replace", {"old": "Tuesday", "new": "Friday"})),
        ("replace the cat with the dog with spots", Action("replace", {"old": "the cat", "new": "the dog with spots"})),
        ("new paragraph", Action("new_paragraph")),
        ("undo that", Action("undo")),
        ("redo", Action("redo")),
        ("save file", Action("save")),
        ("open the pad", Action("open_pad")),
    ],
)
def test_parse_known_commands(text, expected):
    assert parse_command(text) == expected


@pytest.mark.parametrize(
    "text",
    ["", "   ", "um,", "delete the paragraph please", "the quick brown fox jumps", "go to heading", "replace with Friday", "replace Tuesday with"],
)
def test_non_commands_return_none(text):
    assert parse_command(text) is None


def test_trailing_whitespace_and_repeated_fillers():
    assert parse_command("  So, uh,   delete paragraph?  ") == Action("delete_paragraph")
