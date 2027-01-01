use std::path::Path;

/// Returns the bundled Lua source for a known plugin name.
pub fn embedded_source(name: &str) -> Option<&'static str> {
    match name {
        "dictation" => Some(include_str!("../../../../plugins/dictation.lua")),
        "markdown" => Some(include_str!("../../../../plugins/markdown.lua")),
        "commands" => Some(include_str!("../../../../plugins/commands.lua")),
        "helix" => Some(include_str!("../../../../plugins/helix.lua")),
        "hooks" => Some(include_str!("../../../../plugins/hooks.lua")),
        "cues" => Some(include_str!("../../../../plugins/cues.lua")),
        "pause" => Some(include_str!("../../../../plugins/pause.lua")),
        "silence" => Some(include_str!("../../../../plugins/silence.lua")),
        _ => None,
    }
}

/// Resolves `<plugin_dir>/<name>.lua` first, then the embedded bundle.
pub fn resolve_source(plugin_dir: &Path, name: &str) -> Result<String, String> {
    let path = plugin_dir.join(format!("{name}.lua"));
    if path.is_file() {
        return std::fs::read_to_string(&path).map_err(|e| e.to_string());
    }
    embedded_source(name)
        .map(str::to_string)
        .ok_or_else(|| format!("plugin not found: {name}"))
}
