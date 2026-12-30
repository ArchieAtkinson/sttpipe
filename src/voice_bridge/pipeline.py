from __future__ import annotations

from collections.abc import Callable, Sequence

from voice_bridge.plugin_api import Action, TextPlugin, Token


class TextPipeline:
    """Routes tokens through an ordered chain of text plugins."""

    def __init__(
        self,
        plugins: Sequence[TextPlugin] = (),
        log: Callable[[str], None] | None = None,
    ) -> None:
        self.active: list[TextPlugin] = list(plugins)
        self._log = log or (lambda message: None)

    def _disable(self, plugin: TextPlugin, exc: Exception) -> None:
        if plugin in self.active:
            self.active.remove(plugin)
        self._log(f"text plugin {type(plugin).__name__} disabled: {exc}")

    def _run_feed(
        self, tokens: list[Token], plugins: list[TextPlugin]
    ) -> tuple[list[Token], list[Action]]:
        current = list(tokens)
        actions: list[Action] = []
        for plugin in plugins:
            if plugin not in self.active:
                continue
            produced_tokens: list[Token] = []
            produced_actions: list[Action] = []
            try:
                for token in current:
                    result = plugin.feed(token)
                    produced_tokens.extend(result.tokens)
                    produced_actions.extend(result.actions)
            except Exception as exc:
                self._disable(plugin, exc)
                continue
            current = produced_tokens
            actions.extend(produced_actions)
        return current, actions

    def feed(self, token: Token) -> tuple[list[Token], list[Action]]:
        return self._run_feed([token], list(self.active))

    def flush(self) -> tuple[list[Token], list[Action]]:
        tokens: list[Token] = []
        actions: list[Action] = []
        active = list(self.active)
        for index, plugin in enumerate(active):
            if plugin not in self.active:
                continue
            try:
                result = plugin.flush()
            except Exception as exc:
                self._disable(plugin, exc)
                continue
            downstream = [p for p in active[index + 1 :] if p in self.active]
            out_tokens, out_actions = self._run_feed(list(result.tokens), downstream)
            tokens.extend(out_tokens)
            actions.extend(result.actions)
            actions.extend(out_actions)
        return tokens, actions
