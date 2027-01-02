use super::keybinds::KeybindNode;
use crate::host::{LuaHost, ROLE_CONSUMER, ROLE_FORMATTER, ROLE_TRANSFORMER};
use mlua::{Table, Value};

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
    pub events: Option<Vec<String>>,
    pub requires: Option<Vec<String>>,
    pub keybinds: Option<Vec<KeybindNode>>,
    pub host: LuaHost,
}

impl PluginRoles {
    pub(super) fn single_name(&self) -> Option<&'static str> {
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

    pub(super) fn names(&self) -> Vec<String> {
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

fn table_has_function(table: &Table, name: &str) -> mlua::Result<bool> {
    Ok(matches!(table.get::<Value>(name)?, Value::Function(_)))
}

pub(super) fn detect_roles(table: &Table) -> mlua::Result<PluginRoles> {
    let has_feed = table_has_function(table, "feed")?;
    let has_flush = table_has_function(table, "flush")?;
    let has_formatter = table_has_function(table, "format")?;
    let has_consumer = table_has_function(table, "on_ops")?
        || table_has_function(table, "on_event")?
        || table_has_function(table, "on_tick")?
        || table_has_function(table, "on_token")?
        || table_has_function(table, "on_tentative")?
        || table_has_function(table, "on_command")?
        || table_has_function(table, "on_job")?
        || table_has_function(table, "on_message")?;
    Ok(PluginRoles {
        transformer: has_feed || has_flush,
        formatter: has_formatter,
        consumer: has_consumer,
    })
}

pub(super) fn parse_commands(table: &Table) -> Result<Option<Vec<String>>, String> {
    parse_string_list(table, "commands")
}

/// Parses the `events` declaration: the event names a consumer receives. A
/// missing declaration means every event.
pub(super) fn parse_events(table: &Table) -> Result<Option<Vec<String>>, String> {
    parse_string_list(table, "events")
}

/// Parses the `requires` declaration: capability names the plugin needs at
/// load. A missing declaration means no requirement.
pub(super) fn parse_requires(table: &Table) -> Result<Option<Vec<String>>, String> {
    parse_string_list(table, "requires")
}

fn parse_string_list(table: &Table, key: &str) -> Result<Option<Vec<String>>, String> {
    let value = table.get::<Value>(key).map_err(|e| e.to_string())?;
    let list = match value {
        Value::Nil => return Ok(None),
        Value::Table(list) => list,
        _ => return Err(format!("{key} must be a list of strings")),
    };
    let mut length = 0usize;
    let mut pairs = 0usize;
    for pair in list.pairs::<Value, Value>() {
        let (index_value, value) = pair.map_err(|e| e.to_string())?;
        pairs += 1;
        let Value::Integer(index) = index_value else {
            return Err(format!("{key} must be a list of strings"));
        };
        if index < 1 {
            return Err(format!("{key} must be a list of strings"));
        }
        length = length.max(index as usize);
        let Value::String(name) = value else {
            return Err(format!("{key} entries must be non-empty strings"));
        };
        let name = name.to_str().map_err(|e| e.to_string())?;
        if name.is_empty() {
            return Err(format!("{key} entries must be non-empty strings"));
        }
    }
    if pairs != length {
        return Err(format!("{key} must be a list of strings"));
    }
    let mut commands = Vec::with_capacity(length);
    for index in 1..=length {
        let Value::String(name) = list.get::<Value>(index as i64).map_err(|e| e.to_string())?
        else {
            return Err(format!("{key} must be a list of strings"));
        };
        commands.push(name.to_str().map_err(|e| e.to_string())?.to_string());
    }
    Ok(Some(commands))
}
