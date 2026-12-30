from voice_bridge.helix import (
    INSERT_PREPARE,
    MARKER_TAIL,
    HelixEditor,
    delete_steps,
    marker_steps,
    text_steps,
    type_steps,
)
from voice_bridge.wtype import Key, Text


class FakeInjector:
    def __init__(self):
        self.sent = []

    def send(self, steps):
        self.sent.append(list(steps))


def test_insert_prepares_only_when_asked():
    injector = FakeInjector()
    editor = HelixEditor(injector)
    editor.insert("Hi", prepare=True)
    editor.insert("!", prepare=False)
    assert injector.sent == [type_steps("Hi"), text_steps("!")]
    assert injector.sent[0][: len(INSERT_PREPARE)] == INSERT_PREPARE
    assert injector.sent[1] == [Text("!")]


def test_delete_sends_backspaces():
    injector = FakeInjector()
    HelixEditor(injector).delete(3)
    assert injector.sent == [[Key("BackSpace"), Key("BackSpace"), Key("BackSpace")]]
    assert delete_steps(0) == []


def test_marker_steps_are_preserved():
    injector = FakeInjector()
    HelixEditor(injector).marker(4)
    assert injector.sent == [marker_steps(4)]
    assert injector.sent[0][-len(MARKER_TAIL) :] == MARKER_TAIL
    assert injector.sent[0][len(INSERT_PREPARE)] == Text("[M4] ")


def test_command_jumplist_and_unknown():
    injector = FakeInjector()
    editor = HelixEditor(injector)
    assert editor.command("jumplist", {}) is True
    assert editor.command("nope", {}) is False
    assert injector.sent == [[Key("Escape"), Key("s", ("ctrl",)), Text("i")]]
