use mlua::{Lua, Table, Value};
use sttpipe_dictation::formatting::Tag;
use sttpipe_dictation::tokens::Token;

pub(crate) fn token_to_lua(lua: &Lua, token: &Token) -> mlua::Result<Value> {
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

pub(super) fn token_from_table(table: &Table) -> Result<Token, String> {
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
