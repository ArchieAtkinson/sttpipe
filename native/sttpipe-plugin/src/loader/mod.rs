mod keybinds;
mod roles;
mod source;
mod validate;

pub use keybinds::{parse_keybinds, KeybindAction, KeybindNode};
pub use roles::{LoadedPlugin, PluginRoles};
pub use source::{embedded_source, resolve_source};

use crate::host::{LogFn, LuaHost, MessageBus};
use roles::{detect_roles, parse_commands, parse_events, parse_requires};
use serde_json::Value as JsonValue;
use std::sync::Arc;
use validate::validate_table;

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

struct EvaluatedPlugin {
    host: LuaHost,
    table: mlua::Table,
    roles: PluginRoles,
    commands: Option<Vec<String>>,
    events: Option<Vec<String>>,
    requires: Option<Vec<String>>,
    keybinds: Option<Vec<KeybindNode>>,
}

fn evaluate_plugin(
    config: &JsonValue,
    name: &str,
    log: LogFn,
) -> Result<EvaluatedPlugin, LoadError> {
    sttpipe_dictation::display::validate_plugin_name(name).map_err(LoadError::Plugin)?;
    let host = LuaHost::new(config.clone(), log).map_err(LoadError::Plugin)?;
    host.set_plugin_name(name);
    let source = resolve_source(host.plugin_dir(), name).map_err(LoadError::Plugin)?;
    let table = host
        .eval_plugin(name, &source)
        .map_err(|e| LoadError::Plugin(e.to_string()))?;
    let roles = detect_roles(&table).map_err(|e| LoadError::Plugin(e.to_string()))?;
    let commands = parse_commands(&table).map_err(LoadError::Plugin)?;
    let events = parse_events(&table).map_err(LoadError::Plugin)?;
    let requires = parse_requires(&table).map_err(LoadError::Plugin)?;
    validate_requires(requires.as_deref())?;
    let keybinds = parse_keybinds(&table).map_err(LoadError::Plugin)?;
    Ok(EvaluatedPlugin {
        host,
        table,
        roles,
        commands,
        events,
        requires,
        keybinds,
    })
}

/// Checks every `requires` capability against the host's known capability set.
/// An unknown capability is a load error, so a plugin that needs something the
/// daemon does not provide is logged and skipped rather than silently inert.
fn validate_requires(requires: Option<&[String]>) -> Result<(), LoadError> {
    let Some(requires) = requires else {
        return Ok(());
    };
    for capability in requires {
        if !crate::host::CAPABILITIES.contains(&capability.as_str()) {
            return Err(LoadError::Plugin(format!(
                "requires unknown capability: {capability}"
            )));
        }
    }
    Ok(())
}

/// Resolves, evaluates and validates one plugin in its own Lua host.
///
/// This returns a single host; use [`load_plugins`] for configured plugins,
/// which loads dual-role plugins into separate hosts per role.
pub fn load_plugin(config: &JsonValue, name: &str, log: LogFn) -> Result<LoadedPlugin, LoadError> {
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
        events: evaluated.events,
        requires: evaluated.requires,
        keybinds: evaluated.keybinds,
        host: evaluated.host,
    })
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
                events: first.events,
                requires: first.requires,
                keybinds: first.keybinds,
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
                events: evaluated.events,
                requires: evaluated.requires,
                keybinds: evaluated.keybinds,
                host: evaluated.host,
            });
        }
    }
    Ok(loaded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::LogFn;
    use serde_json::json;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "sttpipe-loader-{}-{}-{}",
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
        assert_eq!(
            loaded[0].roles,
            PluginRoles {
                transformer: false,
                formatter: false,
                consumer: true,
            }
        );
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
            local vb = require("sttpipe")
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
    fn on_tick_and_token_only_plugin_is_detected_as_consumer() {
        let dir = temp_dir("on-tick-role");
        let (log, _) = capture_logs();
        write_plugin(
            &dir,
            "clock_only",
            r#"
            return {
              on_tick = function(at_sample) end,
              on_token = function(token, at_sample) end,
            }
            "#,
        );
        let loaded = load_plugins(&config_for(&dir, &["clock_only"]), log).unwrap();
        assert_eq!(loaded.len(), 1);
        assert!(loaded[0].roles.consumer);
        assert!(!loaded[0].roles.transformer);
        assert!(!loaded[0].roles.formatter);
    }

    #[test]
    fn events_and_requires_declarations_are_parsed() {
        let dir = temp_dir("events-requires");
        let (log, _) = capture_logs();
        write_plugin(
            &dir,
            "declared",
            r#"
            return {
              events = { "silence_start", "speech" },
              requires = { "tentative", "display" },
              on_event = function() end,
            }
            "#,
        );
        let plugin = load_plugin(&config_for(&dir, &["declared"]), "declared", log).unwrap();
        assert_eq!(
            plugin.events,
            Some(vec!["silence_start".to_string(), "speech".to_string()])
        );
        assert_eq!(
            plugin.requires,
            Some(vec!["tentative".to_string(), "display".to_string()])
        );
    }

    #[test]
    fn keybinds_requires_capability_is_accepted() {
        let dir = temp_dir("requires-keybinds");
        let (log, logs) = capture_logs();
        write_plugin(
            &dir,
            "leader",
            r#"
            return {
              requires = { "keybinds" },
              keybinds = { { key = "m", command = "marker" } },
              on_event = function() end,
            }
            "#,
        );
        let loaded = load_plugins(&config_for(&dir, &["leader"]), log).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "leader");
        assert!(logs.lock().unwrap().is_empty());
    }

    #[test]
    fn unknown_requires_fails_loading_and_is_skipped() {
        let dir = temp_dir("requires-unknown");
        let (log, logs) = capture_logs();
        write_plugin(
            &dir,
            "needy",
            r#"
            return {
              requires = { "teleporter" },
              on_event = function() end,
            }
            "#,
        );
        let loaded = load_plugins(&config_for(&dir, &["needy"]), log).unwrap();
        assert!(loaded.is_empty());
        let logs = logs.lock().unwrap();
        assert!(logs.iter().any(|line| line.contains("plugin needy failed:")
            && line.contains("requires unknown capability: teleporter")));
    }

    #[test]
    fn malformed_events_declaration_fails_loading() {
        let dir = temp_dir("events-malformed");
        let (log, _) = capture_logs();
        write_plugin(
            &dir,
            "bad",
            r#"
            return {
              events = { "ok", 3 },
              on_event = function() end,
            }
            "#,
        );
        let err = match load_plugin(&config_for(&dir, &["bad"]), "bad", log) {
            Ok(_) => panic!("malformed events declaration should fail loading"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("events entries"), "{err}");
    }

    #[test]
    fn malformed_keybinds_declaration_fails_loading_and_is_skipped() {
        let dir = temp_dir("keybinds-malformed");
        let (log, logs) = capture_logs();
        write_plugin(
            &dir,
            "badkeybinds",
            r#"
            return {
              keybinds = {
                { key = "m", command = "a" },
                { key = "m", command = "b" },
              },
              on_command = function() end,
            }
            "#,
        );
        let loaded = load_plugins(&config_for(&dir, &["badkeybinds"]), log).unwrap();
        assert!(loaded.is_empty());
        let logs = logs.lock().unwrap();
        assert!(logs
            .iter()
            .any(|line| line.contains("plugin badkeybinds failed:")
                && line.contains("duplicate key")));
    }

    #[test]
    fn v2_contract_fixture_loads() {
        let dir = temp_dir("v2-contract");
        let (log, _) = capture_logs();
        write_plugin(
            &dir,
            "contract",
            r#"
            local vb = require("sttpipe")
            return {
              commands = { "contract-cmd" },
              events = { "session_start", "kv_change" },
              requires = { "kv", "tentative", "display" },
              keybinds = {
                { key = "k", label = "contract", command = "contract-cmd" },
                { key = "p", label = "paragraph", children = {
                    { key = "e", label = "end paragraph", command = "end-paragraph" },
                } },
              },
              validate = function(config)
                assert(vb.api_version == 2)
                assert(vb.features.tentative == true)
                assert(vb.features.kv == nil)
              end,
              format = function(tag, raw, final_) return nil end,
              feed = function(token) return { tokens = { token } } end,
              flush = function() return {} end,
              on_ops = function(ops) end,
              on_event = function(event) end,
              on_tick = function(at_sample) end,
              on_token = function(token, at_sample) end,
              on_tentative = function(text, at_sample) end,
              on_command = function(name, args) return true end,
              on_job = function(job, result) end,
              on_message = function(from_role, message) end,
            }
            "#,
        );
        let loaded = load_plugins(&config_for(&dir, &["contract"]), log).unwrap();
        assert_eq!(
            loaded.len(),
            3,
            "formatter, transformer and consumer roles each get a host"
        );
        for plugin in &loaded {
            assert_eq!(
                plugin.events,
                Some(vec!["session_start".to_string(), "kv_change".to_string()])
            );
            assert_eq!(
                plugin.requires,
                Some(vec![
                    "kv".to_string(),
                    "tentative".to_string(),
                    "display".to_string()
                ])
            );
            assert_eq!(plugin.commands, Some(vec!["contract-cmd".to_string()]));
            let keybinds = plugin.keybinds.as_ref().unwrap();
            assert_eq!(keybinds.len(), 2);
            assert_eq!(keybinds[0].key, "k");
            assert_eq!(keybinds[1].children.as_ref().unwrap().len(), 1);
        }
    }
}
