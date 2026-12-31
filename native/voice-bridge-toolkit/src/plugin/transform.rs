use crate::display::DisplayStore;
use crate::plugin::host::{json_to_lua, HostShared, InstructionBudget, LogFn, MessageInbox};
use crate::plugin::loader::LoadedPlugin;
use mlua::{Function, Lua, LuaSerdeExt, Table, Value};
use serde_json::{Map as JsonMap, Value as JsonValue};
use std::sync::Arc;
use crate::formatting::Tag;
use crate::stream::{Action, TransformResult, Transformer};
use crate::tokens::Token;

/// Validates one Lua action table using the neutral action vocabulary.
pub fn parse_action_table(lua: &Lua, table: &Table) -> Result<Action, String> {
    let op_value: Value = table.get("op").map_err(|e| e.to_string())?;
    let Value::String(op_string) = op_value else {
        return Err("action field 'op' must be a string".to_string());
    };
    let op = op_string.to_str().map_err(|e| e.to_string())?.to_string();
    match op.as_str() {
        "append" => Ok(Action::Append {
            text: require_string(table, "text")?,
        }),
        "remove" => Ok(Action::Remove {
            count: require_count(table, "count")?,
        }),
        "replace" => Ok(Action::Replace {
            count: require_count(table, "count")?,
            text: require_string(table, "text")?,
        }),
        "trigger" => Ok(Action::Trigger {
            command: require_string(table, "command")?,
            args: require_args(lua, table, "args")?,
        }),
        "command" => Ok(Action::Command {
            name: require_string(table, "name")?,
            args: require_args(lua, table, "args")?,
        }),
        "boundary" => {
            let paragraph_end = match table.get::<Value>("paragraph_end").map_err(|e| e.to_string())? {
                Value::Nil => false,
                Value::Boolean(value) => value,
                _ => return Err("action field 'paragraph_end' must be a boolean".to_string()),
            };
            let next_tag = match table.get::<Value>("next_tag").map_err(|e| e.to_string())? {
                Value::Nil => None,
                Value::String(value) => Some(
                    value
                        .to_str()
                        .map_err(|e| e.to_string())?
                        .to_string(),
                ),
                _ => return Err("action field 'next_tag' must be a string".to_string()),
            };
            let mut after = Vec::new();
            match table.get::<Value>("after").map_err(|e| e.to_string())? {
                Value::Nil => {}
                Value::Table(list) => {
                    for item in list.sequence_values::<Value>() {
                        let item = item.map_err(|e| e.to_string())?;
                        after.push(parse_action_value(lua, item)?);
                    }
                }
                _ => return Err("action field 'after' must be a table".to_string()),
            }
            Ok(Action::Boundary {
                paragraph_end,
                next_tag,
                after,
            })
        }
        "event" => {
            let name = require_string(table, "name")?;
            if name.trim().is_empty() {
                return Err("action field 'name' must not be empty".to_string());
            }
            let data = match table.get::<Value>("data").map_err(|e| e.to_string())? {
                Value::Nil => JsonMap::new(),
                Value::Table(value) => lua
                    .from_value::<JsonMap<String, JsonValue>>(Value::Table(value))
                    .map_err(|e| format!("action field 'data' must be an object: {e}"))?,
                _ => return Err("action field 'data' must be an object".to_string()),
            };
            let at_sample = match table.get::<Value>("at_sample").map_err(|e| e.to_string())? {
                Value::Nil => None,
                Value::Integer(value) if value >= 0 => Some(value),
                Value::Number(value) if value >= 0.0 && value.fract() == 0.0 => Some(value as i64),
                _ => {
                    return Err(
                        "action field 'at_sample' must be a non-negative integer".to_string()
                    )
                }
            };
            Ok(Action::Event {
                name,
                data,
                at_sample,
            })
        }
        other => Err(format!("unknown action op: {other}")),
    }
}

/// Validates a Lua value as an action table.
pub fn parse_action_value(lua: &Lua, value: Value) -> Result<Action, String> {
    match value {
        Value::Table(table) => parse_action_table(lua, &table),
        _ => Err("action must be an object".to_string()),
    }
}

/// Parses a returned Lua action list. Any invalid entry is an error so the
/// owning plugin is disabled instead of silently emitting partial actions.
pub fn parse_actions(lua: &Lua, value: Value) -> Result<Vec<Action>, String> {
    let mut actions = Vec::new();
    let table = match value {
        Value::Nil => return Ok(actions),
        Value::Table(table) => table,
        other => {
            return Err(format!(
                "invalid plugin action: action list must be a table, got {}",
                other.type_name()
            ))
        }
    };
    for item in table.sequence_values::<Value>() {
        let item = item.map_err(|err| format!("invalid plugin action: {err}"))?;
        let action = parse_action_value(lua, item)
            .map_err(|err| format!("invalid plugin action: {err}"))?;
        actions.push(action);
    }
    Ok(actions)
}

fn require_string(table: &Table, key: &str) -> Result<String, String> {
    match table.get::<Value>(key) {
        Ok(Value::String(value)) => value
            .to_str()
            .map(|s| s.to_string())
            .map_err(|e| e.to_string()),
        _ => Err(format!("action field '{key}' must be a string")),
    }
}

fn require_count(table: &Table, key: &str) -> Result<usize, String> {
    match table.get::<Value>(key) {
        Ok(Value::Integer(value)) if value >= 0 => {
            usize::try_from(value).map_err(|_| format!("action field '{key}' is too large"))
        }
        Ok(Value::Number(value)) if value >= 0.0 && value.fract() == 0.0 => {
            usize::try_from(value as u64).map_err(|_| format!("action field '{key}' is too large"))
        }
        _ => Err(format!("action field '{key}' must be a non-negative integer")),
    }
}

fn require_args(lua: &Lua, table: &Table, key: &str) -> Result<JsonMap<String, JsonValue>, String> {
    match table.get::<Value>(key) {
        Ok(Value::Nil) => Ok(JsonMap::new()),
        Ok(Value::Table(value)) => lua
            .from_value::<JsonMap<String, JsonValue>>(Value::Table(value))
            .map_err(|e| format!("action field '{key}' must be an object: {e}")),
        _ => Err(format!("action field '{key}' must be an object")),
    }
}

fn token_to_lua(lua: &Lua, token: &Token) -> mlua::Result<Value> {
    let table = lua.create_table()?;
    table.set("text", token.text.as_str())?;
    table.set("segment", token.segment)?;
    match &token.tag {
        Some(tag) => table.set("tag", tag.as_str())?,
        None => table.set("tag", Value::Nil)?,
    }
    table.set("t0_sample", token.t0_sample)?;
    table.set("t1_sample", token.t1_sample)?;
    Ok(Value::Table(table))
}

fn token_from_table(table: &Table) -> Result<Token, String> {
    let text = token_string(table, "text")?;
    let segment = match table.get::<Value>("segment").map_err(|e| e.to_string())? {
        Value::Integer(value) if value >= 0 => value as u64,
        Value::Number(value) if value >= 0.0 && value.fract() == 0.0 => value as u64,
        _ => return Err("token field 'segment' must be a non-negative integer".to_string()),
    };
    let tag = match table.get::<Value>("tag").map_err(|e| e.to_string())? {
        Value::Nil => None,
        Value::String(value) => {
            let name = value.to_str().map_err(|e| e.to_string())?.to_string();
            if name.is_empty() {
                return Err("token field 'tag' must not be empty".to_string());
            }
            Some(Tag::new(name))
        }
        _ => return Err("token field 'tag' must be a string or nil".to_string()),
    };
    let t0_sample = optional_i64(table, "t0_sample")?;
    let t1_sample = optional_i64(table, "t1_sample")?;
    Ok(Token {
        text,
        segment,
        tag,
        t0_sample,
        t1_sample,
    })
}

fn token_string(table: &Table, key: &str) -> Result<String, String> {
    match table.get::<Value>(key) {
        Ok(Value::String(value)) => value
            .to_str()
            .map(|s| s.to_string())
            .map_err(|e| e.to_string()),
        _ => Err(format!("token field '{key}' must be a string")),
    }
}

fn optional_i64(table: &Table, key: &str) -> Result<Option<i64>, String> {
    match table.get::<Value>(key).map_err(|e| e.to_string())? {
        Value::Nil => Ok(None),
        Value::Integer(value) => Ok(Some(value)),
        Value::Number(value) if value.fract() == 0.0 => Ok(Some(value as i64)),
        _ => Err(format!("token field '{key}' must be an integer or nil")),
    }
}

fn parse_result_value(lua: &Lua, value: Value) -> Result<TransformResult, String> {
    let table = match value {
        Value::Nil => return Ok(TransformResult::default()),
        Value::Table(table) => table,
        other => {
            return Err(format!(
                "plugin result must be a table, got {}",
                other.type_name()
            ))
        }
    };

    let mut tokens = Vec::new();
    match table.get::<Value>("tokens").map_err(|e| e.to_string())? {
        Value::Nil => {}
        Value::Table(list) => {
            for item in list.sequence_values::<Value>() {
                let item = item.map_err(|e| e.to_string())?;
                match item {
                    Value::Table(token_table) => tokens.push(token_from_table(&token_table)?),
                    other => {
                        return Err(format!(
                            "token must be a table, got {}",
                            other.type_name()
                        ))
                    }
                }
            }
        }
        other => {
            return Err(format!(
                "tokens must be a table, got {}",
                other.type_name()
            ))
        }
    }

    let actions_value = table.get::<Value>("actions").map_err(|e| e.to_string())?;
    let actions = parse_actions(lua, actions_value)?;

    Ok(TransformResult { tokens, actions })
}

pub struct LuaTransformer {
    name: String,
    shared: Arc<HostShared>,
    lua: Lua,
    feed_fn: Option<Function>,
    flush_fn: Option<Function>,
    on_message: Option<Function>,
    inbox: Option<Arc<MessageInbox>>,
    budget: InstructionBudget,
    log: LogFn,
    display: Option<Arc<DisplayStore>>,
    disabled: bool,
}

impl LuaTransformer {
    pub(crate) fn new(
        name: &str,
        shared: Arc<HostShared>,
        lua: &Lua,
        table: &Table,
        budget: InstructionBudget,
        log: LogFn,
        inbox: Option<Arc<MessageInbox>>,
        display: Option<Arc<DisplayStore>>,
    ) -> Result<Self, String> {
        let feed_fn = table
            .get::<Option<Function>>("feed")
            .map_err(|e| e.to_string())?;
        let flush_fn = table
            .get::<Option<Function>>("flush")
            .map_err(|e| e.to_string())?;
        let on_message = table
            .get::<Option<Function>>("on_message")
            .map_err(|e| e.to_string())?;
        Ok(Self {
            name: name.to_string(),
            shared,
            lua: lua.clone(),
            feed_fn,
            flush_fn,
            on_message,
            inbox,
            budget,
            log,
            display,
            disabled: false,
        })
    }

    pub fn from_plugin(plugin: &LoadedPlugin) -> Result<Self, String> {
        Self::new(
            &plugin.name,
            plugin.host.shared(),
            plugin.host.lua(),
            &plugin.table,
            plugin.host.budget(),
            plugin.host.log_fn(),
            plugin.host.message_inbox(),
            plugin.host.display_store(),
        )
    }

    fn drain_messages(&mut self) -> Result<(), String> {
        let Some(inbox) = self.inbox.clone() else {
            return Ok(());
        };
        let messages = inbox.drain();
        let Some(callback) = self.on_message.clone() else {
            return Ok(());
        };
        for (from, value) in messages {
            let lua_value = json_to_lua(&self.lua, &value).map_err(|e| e.to_string())?;
            self.shared.refresh_callback_session();
            self.budget.reset();
            callback
                .call::<Value>((from, lua_value))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn disable(&mut self, err: &str) {
        if !self.disabled {
            self.disabled = true;
            if let Some(display) = &self.display {
                display.clear_plugin(&self.name);
            }
            (self.log)(&format!("text plugin {} disabled: {err}", self.name));
        }
    }

    fn passthrough(token: Token) -> TransformResult {
        TransformResult {
            tokens: vec![token],
            actions: Vec::new(),
        }
    }

    /// Best-effort recovery on a failed feed: ask the plugin to flush whatever
    /// it was holding, then pass the current token through and disable it.
    fn fail_feed(&mut self, token: Token, err: &str) -> TransformResult {
        let mut recovered = if self.disabled {
            TransformResult::default()
        } else if let Some(function) = self.flush_fn.clone() {
            self.shared.refresh_callback_session();
            self.budget.reset();
            match function.call::<Value>(()) {
                Ok(value) => parse_result_value(&self.lua, value).unwrap_or_default(),
                Err(_) => TransformResult::default(),
            }
        } else {
            TransformResult::default()
        };
        self.disable(err);
        recovered.tokens.push(token);
        recovered
    }
}

impl Transformer for LuaTransformer {
    fn name(&self) -> &str {
        &self.name
    }

    fn feed(&mut self, token: Token) -> Result<TransformResult, String> {
        if self.disabled {
            return Ok(Self::passthrough(token));
        }
        if let Err(err) = self.drain_messages() {
            self.disable(&err);
            return Ok(Self::passthrough(token));
        }
        let Some(function) = self.feed_fn.clone() else {
            return Ok(Self::passthrough(token));
        };
        let lua_token = match token_to_lua(&self.lua, &token) {
            Ok(value) => value,
            Err(err) => return Ok(self.fail_feed(token, &err.to_string())),
        };
        self.shared.refresh_callback_session();
        self.budget.reset();
        let value = match function.call::<Value>(lua_token) {
            Ok(value) => value,
            Err(err) => return Ok(self.fail_feed(token, &err.to_string())),
        };
        match parse_result_value(&self.lua, value) {
            Ok(result) => Ok(result),
            Err(err) => Ok(self.fail_feed(token, &err)),
        }
    }

    fn flush(&mut self) -> Result<TransformResult, String> {
        if self.disabled {
            return Ok(TransformResult::default());
        }
        if let Err(err) = self.drain_messages() {
            self.disable(&err);
            return Ok(TransformResult::default());
        }
        let Some(function) = self.flush_fn.clone() else {
            return Ok(TransformResult::default());
        };
        self.shared.refresh_callback_session();
        self.budget.reset();
        let value = match function.call::<Value>(()) {
            Ok(value) => value,
            Err(err) => {
                self.disable(&err.to_string());
                return Ok(TransformResult::default());
            }
        };
        match parse_result_value(&self.lua, value) {
            Ok(result) => Ok(result),
            Err(err) => {
                self.disable(&err);
                Ok(TransformResult::default())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::loader::{load_plugin, load_plugins, LoadedPlugin};
    use serde_json::json;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use crate::pipeline::TextPipeline;

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "voice-bridge-transform-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn config_for(dir: &Path) -> JsonValue {
        json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": [],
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

    fn plugin_from_source(dir: &Path, name: &str, body: &str, log: LogFn) -> LoadedPlugin {
        std::fs::write(dir.join(format!("{name}.lua")), body).unwrap();
        load_plugin(&config_for(dir), name, log).unwrap()
    }

    fn tok(text: &str) -> Token {
        Token {
            text: text.to_string(),
            segment: 0,
            tag: Some(Tag::prose()),
            t0_sample: Some(10),
            t1_sample: Some(20),
        }
    }

    #[test]
    fn transformer_feed_rewrites_tokens() {
        let dir = temp_dir("feed");
        let (log, _) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "upper",
            r#"
            return {
              feed = function(token)
                return {
                  tokens = {
                    {
                      text = string.upper(token.text),
                      segment = token.segment,
                      tag = token.tag,
                      t0_sample = token.t0_sample,
                      t1_sample = token.t1_sample,
                    },
                  },
                }
              end,
              flush = function() return {} end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("hi")).unwrap();
        assert_eq!(result.tokens.len(), 1);
        assert_eq!(result.tokens[0].text, "HI");
        assert_eq!(result.tokens[0].segment, 0);
        assert_eq!(result.tokens[0].tag, Some(Tag::prose()));
        assert_eq!(result.tokens[0].t0_sample, Some(10));
        assert_eq!(result.tokens[0].t1_sample, Some(20));
    }

    #[test]
    fn transformer_flush_releases_held_token() {
        let dir = temp_dir("flush");
        let (log, _) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "hold",
            r#"
            local held = nil
            return {
              feed = function(token)
                if held == nil then
                  held = token
                  return {}
                end
                local out = { held, token }
                held = nil
                return { tokens = out }
              end,
              flush = function()
                if held == nil then return {} end
                local out = { held }
                held = nil
                return { tokens = out }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let first = transformer.feed(tok("a")).unwrap();
        assert!(first.tokens.is_empty());
        let flushed = transformer.flush().unwrap();
        assert_eq!(flushed.tokens.len(), 1);
        assert_eq!(flushed.tokens[0].text, "a");
        let second = transformer.feed(tok("b")).unwrap();
        assert!(second.tokens.is_empty());
        let flushed = transformer.flush().unwrap();
        assert_eq!(flushed.tokens[0].text, "b");
    }

    #[test]
    fn invalid_action_disables_plugin_and_passes_current_token() {
        let dir = temp_dir("actions");
        let (log, logs) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "actions",
            r#"
            return {
              feed = function(token)
                return {
                  tokens = { token },
                  actions = {
                    { op = "append", text = "x" },
                    { op = "remove", count = 2 },
                    { op = "replace", count = 1, text = "y" },
                    { op = "trigger", command = "marker", args = {} },
                    { op = "command", name = "jumplist", args = {} },
                    "not a table",
                    { op = "append" },
                    { op = "remove", count = -1 },
                    { op = "replace", count = "nope", text = "y" },
                    { op = "trigger", command = "marker", args = "nope" },
                    { op = "command", name = 7, args = {} },
                    { op = "bogus" },
                  },
                }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("a")).unwrap();
        assert_eq!(result.tokens.len(), 1);
        assert_eq!(result.tokens[0].text, "a");
        assert!(result.actions.is_empty());
        assert!(transformer.is_disabled());
        let logs = logs.lock().unwrap();
        assert!(logs
            .iter()
            .any(|line| line.contains("text plugin actions disabled: invalid plugin action:")));
    }

    #[test]
    fn non_table_actions_field_disables_plugin() {
        let dir = temp_dir("bad-actions-field");
        let (log, logs) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "bad_actions",
            r#"
            return {
              feed = function(token)
                return { tokens = { token }, actions = "not a table" }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("a")).unwrap();
        assert_eq!(result.tokens.len(), 1);
        assert_eq!(result.tokens[0].text, "a");
        assert!(result.actions.is_empty());
        assert!(transformer.is_disabled());
        let logs = logs.lock().unwrap();
        assert!(
            logs.iter()
                .any(|line| line.contains("invalid plugin action:") && line.contains("table")),
            "logs: {logs:?}"
        );
    }

    #[test]
    fn feed_error_releases_held_tokens_before_disabling() {
        let dir = temp_dir("held-on-error");
        let (log, _) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "held",
            r#"
            local held = nil
            return {
              feed = function(token)
                if held == nil then
                  held = token
                  return {}
                end
                error("boom")
              end,
              flush = function()
                if held == nil then return {} end
                local out = held
                held = nil
                return { tokens = { out } }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let first = transformer.feed(tok("held")).unwrap();
        assert!(first.tokens.is_empty());
        let failed = transformer.feed(tok("boom")).unwrap();
        assert!(transformer.is_disabled());
        let texts: Vec<&str> = failed.tokens.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, vec!["held", "boom"]);
    }

    #[test]
    fn callback_error_disables_plugin_only() {
        let dir = temp_dir("disabled");
        let (log, logs) = capture_logs();
        let bad = plugin_from_source(
            &dir,
            "bad",
            r#"
            return {
              feed = function(token) error("boom") end,
              flush = function() error("boom flush") end,
            }
            "#,
            log.clone(),
        );
        let upper = plugin_from_source(
            &dir,
            "upper",
            r#"
            return {
              feed = function(token)
                return { tokens = { {
                  text = string.upper(token.text),
                  segment = token.segment,
                  tag = token.tag,
                  t0_sample = token.t0_sample,
                  t1_sample = token.t1_sample,
                } } }
              end,
            }
            "#,
            log.clone(),
        );
        let bad_t = LuaTransformer::from_plugin(&bad).unwrap();
        let upper_t = LuaTransformer::from_plugin(&upper).unwrap();
        let mut pipeline = TextPipeline::new(
            vec![Box::new(bad_t), Box::new(upper_t)],
            log.clone(),
        );
        let (tokens, _) = pipeline.feed(tok("a"));
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].text, "A");
        {
            let logs = logs.lock().unwrap();
            assert!(logs
                .iter()
                .any(|line| line.starts_with("text plugin bad disabled:") && line.contains("boom")));
            assert!(!logs
                .iter()
                .any(|line| line.contains("text plugin upper disabled")));
        }
        // The failed plugin is bypassed on subsequent calls as well.
        let (tokens, _) = pipeline.feed(tok("b"));
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].text, "B");
        let disabled_logs = logs
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.starts_with("text plugin bad disabled:"))
            .count();
        assert_eq!(disabled_logs, 1);
    }

    #[test]
    fn instruction_budget_stops_infinite_loop() {
        let dir = temp_dir("budget");
        let (log, logs) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "looper",
            r#"
            return {
              feed = function(token)
                local x = 0
                while true do x = x + 1 end
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let started = std::time::Instant::now();
        let result = transformer.feed(tok("a")).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!(result.tokens.len(), 1);
        assert_eq!(result.tokens[0].text, "a");
        assert!(transformer.is_disabled());
        let logs = logs.lock().unwrap();
        assert!(logs
            .iter()
            .any(|line| line.contains("text plugin looper disabled:") && line.contains("budget")), "logs: {logs:?}");
    }

    #[test]
    fn host_run_and_instruction_budget_are_available_to_plugins() {
        // Guard that the host functions are reachable through the module in a
        // loaded plugin (and that load/validate also use the budget path).
        let dir = temp_dir("host-in-plugin");
        let (log, _) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "runner",
            r#"
            local vb = require("voice_bridge")
            return {
              feed = function(token)
                local r = vb.run({"/bin/sh", "-c", "printf yes"})
                token.text = r.stdout
                return { tokens = { token } }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("a")).unwrap();
        assert_eq!(result.tokens[0].text, "yes");
    }

    #[test]
    fn transformer_drains_role_messages_before_feed() {
        let dir = temp_dir("message");
        let (log, _) = capture_logs();
        std::fs::write(
            dir.join("receiver.lua"),
            r#"
            local suffix = ""
            return {
              on_message = function(from, message)
                suffix = tostring(from) .. ":" .. tostring(message.suffix)
              end,
              feed = function(token)
                token.text = token.text .. suffix
                return { tokens = { token } }
              end,
              flush = function() return {} end,
            }
            "#,
        )
        .unwrap();
        let config = json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": ["receiver"],
        });
        let loaded = load_plugins(&config, log).unwrap();
        let plugin = loaded
            .iter()
            .find(|plugin| plugin.roles.transformer)
            .expect("transformer VM");
        let mut transformer = LuaTransformer::from_plugin(plugin).unwrap();
        let bus = plugin
            .host
            .shared()
            .message_bus()
            .expect("loader installs a message bus");
        assert!(bus
            .send("consumer", "transformer", json!({"suffix": "!"}))
            .unwrap());
        let result = transformer.feed(tok("hi")).unwrap();
        assert_eq!(result.tokens[0].text, "hiconsumer:!");
    }

    #[test]
    fn transformer_parses_generic_event_action() {
        let dir = temp_dir("event-action");
        let (log, _) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "eventer",
            r#"
            return {
              feed = function(token)
                return {
                  tokens = { token },
                  actions = {
                    { op = "event", name = "custom", data = { n = 3 } },
                    { op = "event", name = "bare" },
                    { op = "command", name = "end-paragraph" },
                  },
                }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("a")).unwrap();
        assert_eq!(result.actions.len(), 3);
        assert_eq!(
            result.actions[0],
            Action::Event {
                name: "custom".to_string(),
                data: serde_json::json!({"n": 3}).as_object().unwrap().clone(),
                at_sample: None,
            }
        );
        assert_eq!(
            result.actions[1],
            Action::Event {
                name: "bare".to_string(),
                data: JsonMap::new(),
                at_sample: None,
            }
        );
        assert_eq!(
            result.actions[2],
            Action::Command {
                name: "end-paragraph".to_string(),
                args: JsonMap::new(),
            }
        );
    }


    #[test]
    fn legacy_silence_action_is_rejected() {
        let dir = temp_dir("legacy-silence");
        let (log, logs) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "silence_legacy",
            r#"
            return {
              feed = function(token)
                return {
                  tokens = { token },
                  actions = { { op = "silence", duration_ms = 10 } },
                }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("a")).unwrap();
        assert_eq!(result.tokens.len(), 1);
        assert_eq!(result.tokens[0].text, "a");
        assert!(result.actions.is_empty());
        assert!(transformer.is_disabled());
        assert!(logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("unknown action op: silence")));
    }

    #[test]
    fn transformer_publishes_display_items_and_disable_clears_them() {
        let dir = temp_dir("display-clear");
        let (log, _) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "displayer",
            r#"
            local vb = require("voice_bridge")
            return {
              feed = function(token)
                vb.display("tone", { type = "badge", text = "active" })
                if token.text == "boom" then
                  error("boom")
                end
                return { tokens = { token } }
              end,
            }
            "#,
            log,
        );
        let store = Arc::new(DisplayStore::new());
        plugin.host.set_display_store(Arc::clone(&store));
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        transformer.feed(tok("ok")).unwrap();
        assert_eq!(
            serde_json::Value::Object(store.payload()),
            serde_json::json!({"displayer.tone": {"type": "badge", "text": "active"}})
        );
        let result = transformer.feed(tok("boom")).unwrap();
        assert_eq!(result.tokens[0].text, "boom");
        assert!(transformer.is_disabled());
        assert!(store.is_empty());
    }

    #[test]
    fn whitespace_event_name_is_rejected() {
        let dir = temp_dir("whitespace-event");
        let (log, logs) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "whitespace_event",
            r#"
            return {
              feed = function(token)
                return {
                  tokens = { token },
                  actions = { { op = "event", name = " \t " } },
                }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("a")).unwrap();
        assert_eq!(result.tokens.len(), 1);
        assert_eq!(result.tokens[0].text, "a");
        assert!(result.actions.is_empty());
        assert!(transformer.is_disabled());
        assert!(logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("action field 'name' must not be empty")));
    }

    #[test]
    fn empty_event_name_is_rejected() {
        let dir = temp_dir("empty-event");
        let (log, logs) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "empty_event",
            r#"
            return {
              feed = function(token)
                return {
                  tokens = { token },
                  actions = { { op = "event", name = "" } },
                }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("a")).unwrap();
        assert_eq!(result.tokens.len(), 1);
        assert_eq!(result.tokens[0].text, "a");
        assert!(result.actions.is_empty());
        assert!(transformer.is_disabled());
        assert!(logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("action field 'name' must not be empty")));
    }

}
