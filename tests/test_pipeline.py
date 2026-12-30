from voice_bridge.pipeline import TextPipeline
from voice_bridge.plugin_api import Action, TextResult, Token


def tok(text):
    return Token(text=text, segment=0, tag="prose", t0_sample=0, t1_sample=100)


class Upper:
    def feed(self, token):
        return TextResult([Token(token.text.upper(), token.segment, token.tag,
                                  token.t0_sample, token.t1_sample)])

    def flush(self):
        return TextResult()


class HoldFirst:
    def __init__(self):
        self.held = None

    def feed(self, token):
        if self.held is None:
            self.held = token
            return TextResult()
        out = [self.held, token]
        self.held = None
        return TextResult(out)

    def flush(self):
        if self.held is None:
            return TextResult()
        held, self.held = self.held, None
        return TextResult([held])


class DropAndAct:
    def feed(self, token):
        if token.text.strip() == "marker":
            return TextResult(actions=[Action(kind="trigger", command="marker")])
        return TextResult([token])

    def flush(self):
        return TextResult()


class Broken:
    def feed(self, token):
        raise RuntimeError("boom")

    def flush(self):
        raise RuntimeError("boom")


def test_pipeline_transforms_in_order():
    pipe = TextPipeline([Upper(), HoldFirst()])
    tokens, actions = pipe.feed(tok("a"))
    assert (tokens, actions) == ([], [])
    tokens, actions = pipe.feed(tok("b"))
    assert [t.text for t in tokens] == ["A", "B"]


def test_pipeline_flush_releases_held_token():
    pipe = TextPipeline([HoldFirst()])
    assert pipe.feed(tok("a")) == ([], [])
    tokens, actions = pipe.flush()
    assert [t.text for t in tokens] == ["a"]


def test_pipeline_collects_actions_and_drops_tokens():
    pipe = TextPipeline([DropAndAct()])
    tokens, actions = pipe.feed(tok("marker "))
    assert tokens == []
    assert actions == [Action(kind="trigger", command="marker")]


def test_pipeline_disables_failing_plugin_and_passes_tokens():
    logs = []
    pipe = TextPipeline([Broken(), Upper()], log=logs.append)
    tokens, _ = pipe.feed(tok("a"))
    assert [t.text for t in tokens] == ["A"]
    assert len(pipe.active) == 1
    assert any("boom" in line for line in logs)
    tokens, _ = pipe.feed(tok("b"))
    assert [t.text for t in tokens] == ["B"]
