use super::token::token_from_table;
use mlua::{Lua, LuaSerdeExt, Table, Value};
use serde_json::{Map as JsonMap, Value as JsonValue};
use sttpipe_dictation::stream::{Action, TransformResult};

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

pub(super) fn parse_result_value(lua: &Lua, value: Value) -> Result<TransformResult, String> {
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
