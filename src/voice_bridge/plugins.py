from __future__ import annotations

import importlib
import importlib.util
import sys
from collections.abc import Callable
from pathlib import Path
from typing import Any

from voice_bridge.config import Config
from voice_bridge.helix import HelixEditor
from voice_bridge.plugin_api import EditorPlugin, PluginRegistry, TextPlugin


def _default_log(message: str) -> None:
    print(message, file=sys.stderr)


def _load_module(name: str, plugin_dir: Path) -> Any:
    path = plugin_dir / f"{name}.py"
    if path.is_file():
        spec = importlib.util.spec_from_file_location(f"voice_bridge_plugin_{name}", path)
        if spec is None or spec.loader is None:
            raise ImportError(f"cannot load plugin file: {path}")
        module = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = module
        try:
            spec.loader.exec_module(module)
        except Exception:
            sys.modules.pop(spec.name, None)
            raise
        return module
    return importlib.import_module(name)


def load_plugins(
    config: Config,
    injector: Any,
    log: Callable[[str], None] | None = None,
) -> tuple[list[TextPlugin], EditorPlugin]:
    log = _default_log if log is None else log
    registry = PluginRegistry()
    registry.editor("helix", HelixEditor(injector))

    for name in config.plugins:
        try:
            module = _load_module(name, config.plugin_dir)
            module.register(registry)
        except Exception as exc:
            log(f"plugin {name} failed: {exc}")

    editor = registry.editors.get(config.editor)
    if editor is None:
        raise RuntimeError(f"editor plugin not found: {config.editor}")
    return registry.texts, editor
