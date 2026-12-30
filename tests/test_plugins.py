from dataclasses import replace

import pytest
from voice_bridge.helix import HelixEditor
from voice_bridge.plugin_api import TextResult, Token
from voice_bridge.plugins import load_plugins


class FakeInjector:
    def send(self, steps):
        pass


def _write_plugin(directory, name, body):
    directory.mkdir(parents=True, exist_ok=True)
    (directory / f"{name}.py").write_text(body, encoding="utf-8")


UPPER = """
from voice_bridge.plugin_api import TextResult, Token

class Upper:
    def feed(self, token):
        return TextResult([Token(token.text.upper(), token.segment, token.tag,
                                  token.t0_sample, token.t1_sample)])
    def flush(self):
        return TextResult()

def register(registry):
    registry.text(Upper())
"""


def test_loads_file_plugin_and_default_helix_editor(config, tmp_path):
    _write_plugin(tmp_path / "plugins", "upper", UPPER)
    cfg = replace(config, plugin_dir=tmp_path / "plugins", plugins=("upper",))
    texts, editor = load_plugins(cfg, FakeInjector())
    assert isinstance(editor, HelixEditor)
    assert len(texts) == 1
    token = Token("hi", 0, "prose")
    out = texts[0].feed(token)
    assert out.tokens[0].text == "HI"


def test_missing_plugin_is_logged_and_skipped(config, tmp_path):
    logs = []
    cfg = replace(config, plugin_dir=tmp_path / "plugins", plugins=("missing",))
    texts, editor = load_plugins(cfg, FakeInjector(), log=logs.append)
    assert texts == []
    assert isinstance(editor, HelixEditor)
    assert any("missing" in line for line in logs)


def test_custom_editor_plugin(config, tmp_path):
    _write_plugin(
        tmp_path / "plugins",
        "fake_editor",
        """
class FakeEditor:
    def insert(self, text, *, prepare): pass
    def delete(self, count): pass
    def marker(self, number): pass
    def command(self, name, args): return False

def register(registry):
    registry.editor("fake", FakeEditor())
""",
    )
    cfg = replace(
        config,
        plugin_dir=tmp_path / "plugins",
        plugins=("fake_editor",),
        editor="fake",
    )
    _, editor = load_plugins(cfg, FakeInjector())
    assert type(editor).__name__ == "FakeEditor"


def test_unknown_editor_raises(config, tmp_path):
    cfg = replace(config, plugin_dir=tmp_path / "plugins", editor="nope")
    with pytest.raises(RuntimeError, match="editor plugin not found"):
        load_plugins(cfg, FakeInjector())


def test_file_plugin_with_future_annotations_and_dataclass(config, tmp_path):
    _write_plugin(
        tmp_path / "plugins",
        "annotated",
        """
from __future__ import annotations
from dataclasses import dataclass

from voice_bridge.plugin_api import TextResult, Token


@dataclass
class Options:
    suffix: str = "!"


class Suffix:
    def __init__(self, options: Options) -> None:
        self.options = options

    def feed(self, token: Token) -> TextResult:
        return TextResult(
            [
                Token(
                    token.text.upper() + self.options.suffix,
                    token.segment,
                    token.tag,
                    token.t0_sample,
                    token.t1_sample,
                )
            ]
        )

    def flush(self) -> TextResult:
        return TextResult()


def register(registry) -> None:
    registry.text(Suffix(Options()))
""",
    )
    cfg = replace(config, plugin_dir=tmp_path / "plugins", plugins=("annotated",))
    texts, _ = load_plugins(cfg, FakeInjector())
    assert len(texts) == 1
    out = texts[0].feed(Token("hi", 0, "prose"))
    assert out.tokens[0].text == "HI!"
