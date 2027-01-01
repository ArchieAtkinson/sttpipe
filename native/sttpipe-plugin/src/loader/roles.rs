use crate::host::{
    LuaHost, ROLE_CONSUMER, ROLE_FORMATTER, ROLE_TRANSFORMER,
};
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
