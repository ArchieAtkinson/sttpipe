use crate::display::validate_plugin_name;
use crate::plugin::host::{
    LuaHost, LogFn, MessageBus, ROLE_CONSUMER, ROLE_FORMATTER, ROLE_TRANSFORMER,
};
use mlua::{Function, Table, Value};
use serde_json::Value as JsonValue;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PluginRoles {
    pub transformer: bool,
    pub formatter: bool,
    pub consumer: bool,
}

pub struct LoadedPlugin {
    pub name: String,
    pub table: Table,
    pub roles: PluginRoles,
    pub commands: Option<Vec<String>>,
    pub host: LuaHost,
}

impl PluginRoles {
    fn single_name(&self) -> Option<&'static str> {
        let count = self.transformer as u8 + self.formatter as u8 + self.consumer as u8;
        if count != 1 {
            return None;
        }
        if self.transformer {
            Some(ROLE_TRANSFORMER)
        } else if self.formatter {
            Some(ROLE_FORMATTER)
        } else {
            Some(ROLE_CONSUMER)
        }
    }

    fn names(&self) -> Vec<String> {
        let mut names = Vec::new();
        if self.transformer {
            names.push(ROLE_TRANSFORMER.to_string());
        }
        if self.formatter {
            names.push(ROLE_FORMATTER.to_string());
        }
        if self.consumer {
            names.push(ROLE_CONSUMER.to_string());
        }
        names
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// Resolution, compile or load-time error: logged and skipped by the loader.
    Plugin(String),
    /// `validate(config)` raised: aborts startup.
    Validate(String),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Plugin(message) | LoadError::Validate(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for LoadError {}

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

fn table_has_function(table: &Table, name: &str) -> mlua::Result<bool> {
    Ok(matches!(table.get::<Value>(name)?, Value::Function(_)))
}

fn detect_roles(table: &Table) -> mlua::Result<PluginRoles> {
    let has_feed = table_has_function(table, "feed")?;
    let has_flush = table_has_function(table, "flush")?;
    let has_formatter = table_has_function(table, "format")?;
    let has_consumer = table_has_function(table, "on_ops")?
        || table_has_function(table, "on_event")?
        || table_has_function(table, "on_level")?
        || table_has_function(table, "on_command")?
        || table_has_function(table, "on_job")?
        || table_has_function(table, "on_message")?;
    Ok(PluginRoles {
        transformer: has_feed || has_flush,
        formatter: has_formatter,
        consumer: has_consumer,
    })
}

fn parse_commands(table: &Table) -> Result<Option<Vec<String>>, String> {
    let value = table.get::<Value>("commands").map_err(|e| e.to_string())?;
    let list = match value {
        Value::Nil => return Ok(None),
        Value::Table(list) => list,
        _ => return Err("commands must be a list of strings".to_string()),
    };
    let mut length = 0usize;
    let mut pairs = 0usize;
    for pair in list.pairs::<Value, Value>() {
        let (key, value) = pair.map_err(|e| e.to_string())?;
        pairs += 1;
        let Value::Integer(index) = key else {
            return Err("commands must be a list of strings".to_string());
        };
        if index < 1 {
            return Err("commands must be a list of strings".to_string());
        }
        length = length.max(index as usize);
        let Value::String(name) = value else {
            return Err("commands entries must be non-empty strings".to_string());
        };
        let name = name.to_str().map_err(|e| e.to_string())?;
        if name.is_empty() {
            return Err("commands entries must be non-empty strings".to_string());
        }
    }
    if pairs != length {
        return Err("commands must be a list of strings".to_string());
    }
    let mut commands = Vec::with_capacity(length);
    for index in 1..=length {
        let Value::String(name) = list
            .get::<Value>(index as i64)
            .map_err(|e| e.to_string())?
        else {
            return Err("commands must be a list of strings".to_string());
        };
        commands.push(name.to_str().map_err(|e| e.to_string())?.to_string());
    }
    Ok(Some(commands))
}

struct EvaluatedPlugin {
    host: LuaHost,
    table: Table,
    roles: PluginRoles,
    commands: Option<Vec<String>>,
}

fn evaluate_plugin(
    config: &JsonValue,
    name: &str,
    log: LogFn,
) -> Result<EvaluatedPlugin, LoadError> {
    validate_plugin_name(name).map_err(LoadError::Plugin)?;
    let host = LuaHost::new(config.clone(), log).map_err(LoadError::Plugin)?;
    host.set_plugin_name(name);
    let source = resolve_source(host.plugin_dir(), name).map_err(LoadError::Plugin)?;
    let table = host
        .eval_plugin(name, &source)
        .map_err(|e| LoadError::Plugin(e.to_string()))?;
    let roles = detect_roles(&table).map_err(|e| LoadError::Plugin(e.to_string()))?;
    let commands = parse_commands(&table).map_err(LoadError::Plugin)?;
    Ok(EvaluatedPlugin {
        host,
        table,
        roles,
        commands,
    })
}

fn validate_table(host: &LuaHost, table: &Table) -> Result<(), LoadError> {
    if let Value::Function(validate) = table
        .get::<Value>("validate")
        .map_err(|e| LoadError::Plugin(e.to_string()))?
    {
        validate_plugin(host, validate).map_err(LoadError::Validate)?;
    }
    Ok(())
}

/// Resolves, evaluates and validates one plugin in its own Lua host.
///
/// This returns a single host; use [`load_plugins`] for configured plugins,
/// which loads dual-role plugins into separate hosts per role.
pub fn load_plugin(
    config: &JsonValue,
    name: &str,
    log: LogFn,
) -> Result<LoadedPlugin, LoadError> {
    let evaluated = evaluate_plugin(config, name, log)?;
    validate_table(&evaluated.host, &evaluated.table)?;
    if let Some(role) = evaluated.roles.single_name() {
        evaluated.host.set_role(role);
    }
    evaluated
        .host
        .set_message_bus(Arc::new(MessageBus::new(evaluated.roles.names())));
    Ok(LoadedPlugin {
        name: name.to_string(),
        table: evaluated.table,
        roles: evaluated.roles,
        commands: evaluated.commands,
        host: evaluated.host,
    })
}

fn validate_plugin(host: &LuaHost, validate: Function) -> Result<(), String> {
    host.with_budget(|| validate.call::<()>(host.config_table()))
        .map_err(|e| normalize_validate_error(&e.to_string()))
}

/// Strips mlua's `runtime error: ` wrapper, Lua chunk location prefix and
/// traceback so validate failures surface as the plugin's own message.
fn normalize_validate_error(message: &str) -> String {
    let mut text = message;
    if let Some(rest) = text.strip_prefix("runtime error: ") {
        text = rest;
    }
    if let Some(pos) = text.find("\nstack traceback:") {
        text = &text[..pos];
    }
    let first_line_end = text.find('\n').unwrap_or(text.len());
    let first_line = &text[..first_line_end];
    if let Some(pos) = first_line.find(": ") {
        let prefix = &first_line[..pos];
        if let Some((chunk, line)) = prefix.rsplit_once(':') {
            if !chunk.is_empty() && !line.is_empty() && line.chars().all(|c| c.is_ascii_digit()) {
                text = &text[pos + 2..];
            }
        }
    }
    text.trim_end().to_string()
}

/// Loads every plugin named in `config["plugins"]`, each in its own Lua host.
///
/// Resolution/load errors are logged as `plugin {name} failed: {err}` and
/// skipped. A failing `validate(config)` aborts startup with
/// `plugin {name} validate failed: {err}`.
pub fn load_plugins(config: &JsonValue, log: LogFn) -> Result<Vec<LoadedPlugin>, String> {
    let names = match config.get("plugins") {
        None | Some(JsonValue::Null) => Vec::new(),
        Some(JsonValue::Array(items)) => {
            let mut names = Vec::with_capacity(items.len());
            for item in items {
                let Some(name) = item.as_str() else {
                    return Err("config.plugins entries must be strings".to_string());
                };
                names.push(name.to_string());
            }
            names
        }
        Some(_) => return Err("config.plugins must be a list".to_string()),
    };

    let mut loaded = Vec::new();
    for name in names {
        let first = match evaluate_plugin(config, &name, log.clone()) {
            Ok(plugin) => plugin,
            Err(LoadError::Plugin(err)) => {
                log(&format!("plugin {name} failed: {err}"));
                continue;
            }
            Err(LoadError::Validate(err)) => {
                return Err(format!("plugin {name} validate failed: {err}"));
            }
        };
        if let Err(err) = validate_table(&first.host, &first.table) {
            match err {
                LoadError::Plugin(err) => {
                    log(&format!("plugin {name} failed: {err}"));
                    continue;
                }
                LoadError::Validate(err) => {
                    return Err(format!("plugin {name} validate failed: {err}"));
                }
            }
        }
        let active_roles = [
            PluginRoles {
                transformer: true,
                formatter: false,
                consumer: false,
            },
            PluginRoles {
                transformer: false,
                formatter: true,
                consumer: false,
            },
            PluginRoles {
                transformer: false,
                formatter: false,
                consumer: true,
            },
        ];
        let selected: Vec<PluginRoles> = active_roles
            .iter()
            .copied()
            .filter(|role| {
                (role.transformer && first.roles.transformer)
                    || (role.formatter && first.roles.formatter)
                    || (role.consumer && first.roles.consumer)
            })
            .collect();
        let role_names: Vec<String> = selected
            .iter()
            .filter_map(|roles| roles.single_name().map(str::to_string))
            .collect();
        let bus = Arc::new(MessageBus::new(role_names.clone()));
        if selected.len() <= 1 {
            if let Some(role) = role_names.first() {
                first.host.set_role(role);
            }
            first.host.set_message_bus(bus);
            loaded.push(LoadedPlugin {
                name,
                table: first.table,
                roles: first.roles,
                commands: first.commands,
                host: first.host,
            });
            continue;
        }
        // A multi-role plugin gets one independent Lua VM per role so the
        // daemon thread and consumer worker never share a Lua state.
        let mut first = Some(first);
        for (index, roles) in selected.into_iter().enumerate() {
            let evaluated = if index == 0 {
                first.take().unwrap()
            } else {
                match evaluate_plugin(config, &name, log.clone()) {
                    Ok(plugin) => plugin,
                    Err(LoadError::Plugin(err)) => {
                        log(&format!("plugin {name} failed: {err}"));
                        continue;
                    }
                    Err(LoadError::Validate(err)) => {
                        return Err(format!("plugin {name} validate failed: {err}"));
                    }
                }
            };
            if index > 0 {
                if let Err(err) = validate_table(&evaluated.host, &evaluated.table) {
                    match err {
                        LoadError::Plugin(err) => {
                            log(&format!("plugin {name} failed: {err}"));
                            continue;
                        }
                        LoadError::Validate(err) => {
                            return Err(format!("plugin {name} validate failed: {err}"));
                        }
                    }
                }
            }
            if let Some(role) = roles.single_name() {
                evaluated.host.set_role(role);
            }
            evaluated.host.set_message_bus(Arc::clone(&bus));
            loaded.push(LoadedPlugin {
                name: name.clone(),
                table: evaluated.table,
                roles,
                commands: evaluated.commands,
                host: evaluated.host,
            });
        }
    }
    Ok(loaded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "voice-bridge-loader-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn config_for(dir: &Path, plugins: &[&str]) -> JsonValue {
        json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": plugins,
        })
    }

    fn capture_logs() -> (LogFn, Arc<Mutex<Vec<String>>>) {
        let logs = Arc::new(Mutex::new(Vec::new()));
        let captured = logs.clone();
        let log: LogFn = Arc::new(move |line: &str| {
            captured.lock().unwrap().push(line.to_string());
        });
        (log, logs)
    }

    fn write_plugin(dir: &Path, name: &str, body: &str) {
        std::fs::write(dir.join(format!("{name}.lua")), body).unwrap();
    }

    #[test]
    fn commands_plugin_is_embedded_as_transformer() {
        let dir = temp_dir("commands-embedded");
        let (log, _) = capture_logs();
        let loaded = load_plugins(&config_for(&dir, &["commands"]), log).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "commands");
        assert!(loaded[0].roles.transformer);
        assert!(!loaded[0].roles.consumer);
        assert!(!loaded[0].roles.formatter);
        assert!(embedded_source("commands").unwrap().contains("vex"));
    }

    #[test]
    fn loader_prefers_plugin_dir_then_embedded() {
        let dir = temp_dir("prefer");
        let (log, _) = capture_logs();
        write_plugin(
            &dir,
            "helix",
            r#"
            return {
              feed = function(token) return { tokens = { token } } end,
              flush = function() return {} end,
            }
            "#,
        );
        let config = config_for(&dir, &["helix"]);
        let loaded = load_plugins(&config, log.clone()).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "helix");
        assert!(loaded[0].roles.transformer);
        assert!(!loaded[0].roles.consumer);

        let empty_dir = temp_dir("prefer-embedded");
        let config = config_for(&empty_dir, &["helix"]);
        let loaded = load_plugins(&config, log).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "helix");
        assert_eq!(loaded[0].roles, PluginRoles {
            transformer: false,
            formatter: false,
            consumer: true,
        });
        assert!(embedded_source("helix").unwrap().contains("return"));
        assert!(embedded_source("unknown").is_none());
        assert!(resolve_source(&empty_dir, "missing").is_err());
    }

    #[test]
    fn missing_plugin_logged_and_skipped() {
        let dir = temp_dir("missing");
        let (log, logs) = capture_logs();
        let config = config_for(&dir, &["missing"]);
        let loaded = load_plugins(&config, log).unwrap();
        assert!(loaded.is_empty());
        let logs = logs.lock().unwrap();
        assert!(logs
            .iter()
            .any(|line| line.contains("plugin missing failed:") && line.contains("not found")));
    }

    #[test]
    fn validate_error_aborts_startup() {
        let dir = temp_dir("validate");
        let (log, _) = capture_logs();
        write_plugin(
            &dir,
            "bad",
            r#"
            return {
              validate = function(config) error("bad config") end,
            }
            "#,
        );
        let config = config_for(&dir, &["bad"]);
        let err = match load_plugins(&config, log) {
            Ok(_) => panic!("validate error should abort startup"),
            Err(err) => err,
        };
        assert_eq!(err, "plugin bad validate failed: bad config");
    }

    #[test]
    fn multi_role_plugin_runs_validate_in_every_role_vm() {
        let dir = temp_dir("multi-validate");
        let (log, _) = capture_logs();
        write_plugin(
            &dir,
            "multi",
            r#"
            local ready = false
            return {
              validate = function(config) ready = true end,
              format = function(tag, raw, final_) return raw end,
              is_ready = function() return ready end,
              on_command = function(name, args) return true end,
            }
            "#,
        );
        let loaded = load_plugins(&config_for(&dir, &["multi"]), log).unwrap();
        assert_eq!(loaded.len(), 2);
        for plugin in loaded {
            let is_ready = plugin
                .table
                .get::<mlua::Function>("is_ready")
                .unwrap()
                .call::<bool>(())
                .unwrap();
            assert!(is_ready, "role {:?} did not run validate", plugin.roles);
        }
    }

    #[test]
    fn validate_receives_readonly_config() {
        let dir = temp_dir("validate-ok");
        let (log, _) = capture_logs();
        write_plugin(
            &dir,
            "checker",
            r#"
            return {
              validate = function(config)
                assert(config.plugins[1] == "checker")
                assert(config.wtype_bin == "wtype-ok")
                local ok = pcall(function() config.wtype_bin = "nope" end)
                assert(not ok)
              end,
              on_event = function(event) end,
            }
            "#,
        );
        let mut config = config_for(&dir, &["checker"]);
        config["wtype_bin"] = json!("wtype-ok");
        let loaded = load_plugins(&config, log).unwrap();
        assert_eq!(loaded.len(), 1);
        assert!(loaded[0].roles.consumer);
        assert!(!loaded[0].roles.transformer);
    }

    #[test]
    fn invalid_plugin_name_fails_loading_clearly() {
        let dir = temp_dir("bad-name");
        let (log, _) = capture_logs();
        write_plugin(&dir, "bad.name", "return { on_event = function() end }");
        let err = match load_plugin(&config_for(&dir, &["bad.name"]), "bad.name", log) {
            Ok(_) => panic!("invalid plugin name should fail loading"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("plugin name"), "{err}");
        assert!(matches!(err, LoadError::Plugin(_)));
    }

    #[test]
    fn plugin_validate_sees_api_version_two_and_display_feature() {
        let dir = temp_dir("api-v2");
        let (log, _) = capture_logs();
        write_plugin(
            &dir,
            "v2",
            r#"
            local vb = require("voice_bridge")
            return {
              validate = function(config)
                assert(vb.api_version == 2)
                assert(vb.features.display == true)
              end,
              on_event = function(event) end,
            }
            "#,
        );
        let loaded = load_plugins(&config_for(&dir, &["v2"]), log).unwrap();
        assert_eq!(loaded.len(), 1);
    }

    #[test]
    fn commands_declaration_is_parsed_and_validated() {
        let dir = temp_dir("commands");
        let (log, _) = capture_logs();
        write_plugin(
            &dir,
            "good",
            r#"
            return {
              commands = { "alpha", "beta" },
              on_command = function() end,
            }
            "#,
        );
        let plugin = load_plugin(&config_for(&dir, &["good"]), "good", log.clone()).unwrap();
        assert_eq!(
            plugin.commands,
            Some(vec!["alpha".to_string(), "beta".to_string()])
        );
        write_plugin(
            &dir,
            "bad",
            r#"
            return {
              commands = { "alpha", 2 },
              on_command = function() end,
            }
            "#,
        );
        let err = match load_plugin(&config_for(&dir, &["bad"]), "bad", log) {
            Ok(_) => panic!("malformed commands declaration should fail loading"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("commands entries"));
    }

    #[test]
    fn dictation_and_silence_are_embedded_consumers() {
        let dir = temp_dir("defaults-embedded");
        let (log, _) = capture_logs();
        let config = config_for(&dir, &["dictation", "silence"]);
        let loaded = load_plugins(&config, log).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].name, "dictation");
        assert_eq!(loaded[0].commands, Some(vec!["end-paragraph".to_string()]));
        assert!(loaded[0].roles.consumer);
        assert_eq!(loaded[1].name, "silence");
        assert!(loaded[1].roles.consumer);
        assert!(embedded_source("dictation").is_some());
        assert!(embedded_source("silence").is_some());
    }

    #[test]
    fn on_level_only_plugin_is_detected_as_consumer() {
        let dir = temp_dir("on-level-role");
        let (log, _) = capture_logs();
        write_plugin(
            &dir,
            "level_only",
            r#"
            return {
              on_level = function(level, at_sample) end,
            }
            "#,
        );
        let loaded = load_plugins(&config_for(&dir, &["level_only"]), log).unwrap();
        assert_eq!(loaded.len(), 1);
        assert!(loaded[0].roles.consumer);
        assert!(!loaded[0].roles.transformer);
        assert!(!loaded[0].roles.formatter);
    }
}
