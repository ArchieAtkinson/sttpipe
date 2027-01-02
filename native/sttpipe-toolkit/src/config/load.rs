#[cfg(not(target_os = "macos"))]
use super::env::xdg_dir;
use super::env::{expand_tilde, Env};
use super::paths::resolve_worker_bin;
use super::{
    CommandsConfig, Config, ConfigError, FocusConfig, InputConfig, RouteConfig, DEFAULT_MODEL_NAME,
    DEFAULT_OVERLAY_ITEMS, DEFAULT_PLAYER_CMD, DEFAULT_PLUGINS, STREAM_MODES,
};
use crate::dictation::OutputMode;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(super) fn parse_overlay_items(value: &toml::Value) -> Result<Vec<String>, ConfigError> {
    let Some(entries) = value.as_array() else {
        return Err(ConfigError(
            "overlay_items must be a list of item names".to_string(),
        ));
    };
    let mut items = Vec::with_capacity(entries.len());
    for entry in entries {
        let toml::Value::String(name) = entry else {
            return Err(ConfigError(
                "overlay_items entries must be non-empty strings".to_string(),
            ));
        };
        let name = name.trim();
        if name.is_empty() {
            return Err(ConfigError(
                "overlay_items entries must be non-empty strings".to_string(),
            ));
        }
        items.push(name.to_string());
    }
    Ok(items)
}

pub(super) fn string_field<'a>(
    table: &'a toml::Table,
    key: &str,
) -> Result<Option<&'a str>, ConfigError> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::String(value)) => Ok(Some(value.as_str())),
        Some(_) => Err(ConfigError(format!("{key} must be a string"))),
    }
}

pub(super) fn int_field(table: &toml::Table, key: &str) -> Result<Option<i64>, ConfigError> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::Integer(value)) => Ok(Some(*value)),
        Some(_) => Err(ConfigError(format!("{key} must be an integer"))),
    }
}

pub(super) fn bool_field(table: &toml::Table, key: &str) -> Result<Option<bool>, ConfigError> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::Boolean(value)) => Ok(Some(*value)),
        Some(_) => Err(ConfigError(format!("{key} must be a boolean"))),
    }
}

pub(super) fn string_list(
    table: &toml::Table,
    key: &str,
) -> Result<Option<Vec<String>>, ConfigError> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::Array(items)) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                let toml::Value::String(value) = item else {
                    return Err(ConfigError(format!("{key} entries must be strings")));
                };
                values.push(value.clone());
            }
            Ok(Some(values))
        }
        Some(_) => Err(ConfigError(format!("{key} must be a list of strings"))),
    }
}

#[cfg(target_os = "macos")]
const DEFAULT_WTYPE_BIN: &str = "sttpipe-type";
#[cfg(not(target_os = "macos"))]
const DEFAULT_WTYPE_BIN: &str = "wtype";

struct PlatformDirs {
    state_home: PathBuf,
    cache_home: PathBuf,
    data_home: PathBuf,
    config_home: PathBuf,
}

#[cfg(not(target_os = "macos"))]
fn platform_dirs(env: &Env, home: &Path) -> PlatformDirs {
    PlatformDirs {
        state_home: xdg_dir(env, "XDG_STATE_HOME", home.join(".local").join("state")),
        cache_home: xdg_dir(env, "XDG_CACHE_HOME", home.join(".cache")),
        data_home: xdg_dir(env, "XDG_DATA_HOME", home.join(".local").join("share")),
        config_home: xdg_dir(env, "XDG_CONFIG_HOME", home.join(".config")),
    }
}

#[cfg(target_os = "macos")]
fn platform_dirs(_env: &Env, home: &Path) -> PlatformDirs {
    let app_support = home.join("Library").join("Application Support");
    PlatformDirs {
        state_home: app_support.clone(),
        cache_home: home.join("Library").join("Caches"),
        data_home: app_support.clone(),
        config_home: app_support,
    }
}

pub(super) fn default_config(env: &Env) -> Config {
    let home = env.home();
    let runtime_dir = env.get("XDG_RUNTIME_DIR").filter(|value| !value.is_empty());
    let socket_path = match runtime_dir {
        Some(dir) => PathBuf::from(dir).join("sttpipe.sock"),
        None => {
            let uid = unsafe { libc::getuid() };
            std::env::temp_dir().join(format!("sttpipe-{uid}.sock"))
        }
    };
    let PlatformDirs {
        state_home,
        cache_home,
        data_home,
        config_home,
    } = platform_dirs(env, &home);
    Config {
        socket_path,
        wtype_bin: DEFAULT_WTYPE_BIN.to_string(),
        key_delay_ms: 25,
        player_cmd: DEFAULT_PLAYER_CMD.iter().map(|s| s.to_string()).collect(),
        cue_dir: cache_home.join("sttpipe").join("cues"),
        markers_path: state_home.join("sttpipe").join("markers.md"),
        capture_bin: "pw-record".to_string(),
        capture_target: None,
        stt_worker_bin: resolve_worker_bin("sttpipe-worker"),
        model_path: data_home
            .join("com.pais.handy")
            .join("models")
            .join(DEFAULT_MODEL_NAME),
        stt_stream_mode: "cache_aware".to_string(),
        stt_att_right: 6,
        stt_feed_ms: 160,
        stt_backend: "auto".to_string(),
        stt_perf_log: false,
        stt_left_ms: 5600,
        stt_chunk_ms: 1040,
        stt_right_ms: 1040,
        output_mode: OutputMode::Stream,
        overlay_items: DEFAULT_OVERLAY_ITEMS
            .iter()
            .map(|s| s.to_string())
            .collect(),
        plugin_dir: config_home.join("sttpipe").join("plugins"),
        plugins: DEFAULT_PLUGINS.iter().map(|s| s.to_string()).collect(),
        hook_timeout_ms: 2000,
        hooks: BTreeMap::new(),
        commands: CommandsConfig::default(),
        focus: FocusConfig::default(),
        input: InputConfig::default(),
        routes: Vec::new(),
        plugin_config: serde_json::Map::new(),
    }
}

pub fn load_config(path: Option<&Path>, env: &Env) -> Result<Config, ConfigError> {
    let home = env.home();
    let mut config = default_config(env);
    let path = match path {
        Some(path) => path.to_path_buf(),
        None => platform_dirs(env, &home)
            .config_home
            .join("sttpipe")
            .join("config.toml"),
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(config),
        Err(error) => {
            return Err(ConfigError(format!(
                "failed to read {}: {error}",
                path.display()
            )))
        }
    };
    let value: toml::Value =
        toml::from_str(&text).map_err(|error| ConfigError(error.to_string()))?;
    let Some(data) = value.as_table() else {
        return Err(ConfigError("config root must be a table".to_string()));
    };
    for key in [
        "socket_path",
        "cue_dir",
        "markers_path",
        "model_path",
        "plugin_dir",
    ] {
        if let Some(value) = string_field(data, key)? {
            let path = expand_tilde(value, &home);
            match key {
                "socket_path" => config.socket_path = path,
                "cue_dir" => config.cue_dir = path,
                "markers_path" => config.markers_path = path,
                "model_path" => config.model_path = path,
                "plugin_dir" => config.plugin_dir = path,
                _ => unreachable!(),
            }
        }
    }
    if let Some(value) = string_field(data, "wtype_bin")? {
        config.wtype_bin = value.to_string();
    }
    if let Some(value) = string_field(data, "capture_bin")? {
        config.capture_bin = value.to_string();
    }
    if let Some(value) = string_field(data, "stt_worker_bin")? {
        config.stt_worker_bin = value.to_string();
    }
    if let Some(value) = string_field(data, "stt_stream_mode")? {
        if !STREAM_MODES.contains(&value) {
            return Err(ConfigError(format!("unknown stt_stream_mode: {value:?}")));
        }
        config.stt_stream_mode = value.to_string();
    }
    if let Some(value) = string_field(data, "stt_backend")? {
        if !["auto", "cpu", "vulkan"].contains(&value) {
            return Err(ConfigError(format!("unknown stt_backend: {value:?}")));
        }
        config.stt_backend = value.to_string();
    }
    if let Some(value) = string_field(data, "capture_target")? {
        config.capture_target = if value.is_empty() {
            None
        } else {
            Some(value.to_string())
        };
    }
    if let Some(items) = string_list(data, "player_cmd")? {
        config.player_cmd = items;
    }
    if let Some(items) = string_list(data, "plugins")? {
        config.plugins = items;
    }
    if let Some(value) = data.get("hooks") {
        let toml::Value::Table(hooks) = value else {
            return Err(ConfigError(
                "hooks must be a table of lists of strings".to_string(),
            ));
        };
        let mut parsed = BTreeMap::new();
        for (name, commands) in hooks {
            let commands = match commands {
                toml::Value::Array(items) => {
                    let mut values = Vec::with_capacity(items.len());
                    for item in items {
                        let toml::Value::String(value) = item else {
                            return Err(ConfigError(format!(
                                "hooks.{name} must be a list of strings"
                            )));
                        };
                        values.push(value.clone());
                    }
                    values
                }
                _ => {
                    return Err(ConfigError(format!(
                        "hooks.{name} must be a list of strings"
                    )))
                }
            };
            parsed.insert(name.clone(), commands);
        }
        config.hooks = parsed;
    }
    if let Some(value) = data.get("commands") {
        let toml::Value::Table(table) = value else {
            return Err(ConfigError(
                "commands must be a table of lists of strings".to_string(),
            ));
        };
        let mut parsed = CommandsConfig::default();
        for (key, value) in table {
            match key.as_str() {
                "guard" => match value {
                    toml::Value::String(guard) => parsed.guard = Some(guard.clone()),
                    _ => return Err(ConfigError("commands.guard must be a string".to_string())),
                },
                "phrases" => {
                    let toml::Value::Table(phrases) = value else {
                        return Err(ConfigError(
                            "commands.phrases must be a table of lists of strings".to_string(),
                        ));
                    };
                    for (name, phrases_value) in phrases {
                        let toml::Value::Array(items) = phrases_value else {
                            return Err(ConfigError(format!(
                                "commands.phrases.{name} must be a list of strings"
                            )));
                        };
                        let mut values = Vec::with_capacity(items.len());
                        for item in items {
                            let toml::Value::String(text) = item else {
                                return Err(ConfigError(format!(
                                    "commands.phrases.{name} must be a list of strings"
                                )));
                            };
                            values.push(text.clone());
                        }
                        parsed.phrases.insert(name.clone(), values);
                    }
                }
                other => return Err(ConfigError(format!("unknown commands key: {other}"))),
            }
        }
        config.commands = parsed;
    }
    if let Some(value) = data.get("plugin_config") {
        let toml::Value::Table(table) = value else {
            return Err(ConfigError(
                "plugin_config must be a table of plugin sections".to_string(),
            ));
        };
        let mut parsed = serde_json::Map::new();
        for (name, value) in table {
            if !matches!(value, toml::Value::Table(_)) {
                return Err(ConfigError(format!("plugin_config.{name} must be a table")));
            }
            let json = serde_json::to_value(value)
                .map_err(|error| ConfigError(format!("plugin_config.{name}: {error}")))?;
            parsed.insert(name.clone(), json);
        }
        config.plugin_config = parsed;
    }
    for key in [
        "key_delay_ms",
        "hook_timeout_ms",
        "stt_att_right",
        "stt_feed_ms",
        "stt_left_ms",
        "stt_chunk_ms",
        "stt_right_ms",
    ] {
        if let Some(value) = int_field(data, key)? {
            match key {
                "key_delay_ms" => config.key_delay_ms = value,
                "hook_timeout_ms" => config.hook_timeout_ms = value,
                "stt_att_right" => config.stt_att_right = value,
                "stt_feed_ms" => config.stt_feed_ms = value,
                "stt_left_ms" => config.stt_left_ms = value,
                "stt_chunk_ms" => config.stt_chunk_ms = value,
                "stt_right_ms" => config.stt_right_ms = value,
                _ => unreachable!(),
            }
        }
    }
    if let Some(value) = string_field(data, "output_mode")? {
        config.output_mode = match value {
            "stream" => OutputMode::Stream,
            "segment" => OutputMode::Segment,
            "draft" => OutputMode::Draft,
            _ => {
                return Err(ConfigError(
                    "output_mode must be \"stream\", \"segment\" or \"draft\"".to_string(),
                ))
            }
        };
    }
    if let Some(value) = bool_field(data, "stt_perf_log")? {
        config.stt_perf_log = value;
    }
    if let Some(value) = data.get("overlay_items") {
        config.overlay_items = parse_overlay_items(value)?;
    }
    if config.output_mode == OutputMode::Draft
        && !config.overlay_items.iter().any(|item| item == "draft")
    {
        config.overlay_items.push("draft".to_string());
    }
    if let Some(value) = data.get("focus") {
        let toml::Value::Table(table) = value else {
            return Err(ConfigError("focus must be a table".to_string()));
        };
        for (key, value) in table {
            match key.as_str() {
                "provider" => config.focus.provider = non_empty_string(value, "focus.provider")?,
                "query" => config.focus.query = Some(toml_string_list(value, "focus.query")?),
                other => return Err(ConfigError(format!("unknown focus key: {other}"))),
            }
        }
    }
    if let Some(value) = data.get("input") {
        let toml::Value::Table(table) = value else {
            return Err(ConfigError("input must be a table".to_string()));
        };
        for (key, value) in table {
            match key.as_str() {
                "backend" => config.input.backend = non_empty_string(value, "input.backend")?,
                "text" => config.input.text = Some(toml_string_list(value, "input.text")?),
                "key" => config.input.key = Some(toml_string_list(value, "input.key")?),
                other => return Err(ConfigError(format!("unknown input key: {other}"))),
            }
        }
    }
    if let Some(value) = data.get("route") {
        let toml::Value::Array(items) = value else {
            return Err(ConfigError("route must be an array of tables".to_string()));
        };
        let mut routes = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let toml::Value::Table(table) = item else {
                return Err(ConfigError(format!("route[{index}] must be a table")));
            };
            let mut route = RouteConfig::default();
            for (key, value) in table {
                match key.as_str() {
                    "when" => {
                        let toml::Value::Table(when) = value else {
                            return Err(ConfigError(format!(
                                "route[{index}].when must be a table"
                            )));
                        };
                        let mut matchers = BTreeMap::new();
                        for (field, matcher) in when {
                            let toml::Value::String(matcher) = matcher else {
                                return Err(ConfigError(format!(
                                    "route[{index}].when.{field} must be a string"
                                )));
                            };
                            matchers.insert(field.clone(), matcher.clone());
                        }
                        route.when = matchers;
                    }
                    "backend" => route.backend = non_empty_string(value, "route.backend")?,
                    "session" => route.session = Some(non_empty_string(value, "route.session")?),
                    "pane" => route.pane = Some(non_empty_string(value, "route.pane")?),
                    "match" => route.match_ = Some(non_empty_string(value, "route.match")?),
                    other => return Err(ConfigError(format!("unknown route key: {other}"))),
                }
            }
            routes.push(route);
        }
        config.routes = routes;
    }
    Ok(config)
}

fn non_empty_string(value: &toml::Value, label: &str) -> Result<String, ConfigError> {
    let toml::Value::String(text) = value else {
        return Err(ConfigError(format!("{label} must be a string")));
    };
    if text.is_empty() {
        return Err(ConfigError(format!("{label} must not be empty")));
    }
    Ok(text.clone())
}

fn toml_string_list(value: &toml::Value, label: &str) -> Result<Vec<String>, ConfigError> {
    let toml::Value::Array(items) = value else {
        return Err(ConfigError(format!("{label} must be a list of strings")));
    };
    let mut values = Vec::with_capacity(items.len());
    for item in items {
        let toml::Value::String(text) = item else {
            return Err(ConfigError(format!("{label} must be a list of strings")));
        };
        values.push(text.clone());
    }
    Ok(values)
}

#[cfg(test)]
#[path = "load_tests.rs"]
mod tests;
