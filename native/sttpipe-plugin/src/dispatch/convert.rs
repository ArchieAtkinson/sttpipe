use crate::host::json_to_lua;
use mlua::{Lua, Table, Value};
use serde_json::Value as JsonValue;
use sttpipe_dictation::stream::{Event, OutputOp};

pub(super) fn ops_to_lua(lua: &Lua, ops: &[OutputOp]) -> mlua::Result<Table> {
    let list = lua.create_table()?;
    for (index, op) in ops.iter().enumerate() {
        list.set(index + 1, op_to_lua(lua, op)?)?;
    }
    Ok(list)
}

fn op_to_lua(lua: &Lua, op: &OutputOp) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    match op {
        OutputOp::Append { segment, text } => {
            table.set("op", "append")?;
            match segment {
                Some(segment) => table.set("segment", *segment as i64)?,
                None => table.set("segment", Value::Nil)?,
            }
            table.set("text", text.as_str())?;
        }
        OutputOp::Replace {
            segment,
            count,
            text,
        } => {
            table.set("op", "replace")?;
            table.set("segment", *segment as i64)?;
            table.set("count", *count as i64)?;
            table.set("text", text.as_str())?;
        }
        OutputOp::Command { name, args } => {
            table.set("op", "command")?;
            table.set("name", name.as_str())?;
            table.set("args", json_to_lua(lua, args)?)?;
        }
    }
    Ok(table)
}

pub(super) fn event_to_lua(lua: &Lua, event: &Event) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("event", event.name.as_str())?;
    table.set("at_sample", event.at_sample)?;
    table.set("at_ms", event.at_sample as f64 / 16.0)?;
    table.set("state", event.state.as_str())?;
    match &event.tag {
        Some(tag) => table.set("tag", tag.as_str())?,
        None => table.set("tag", Value::Nil)?,
    }
    table.set(
        "data",
        json_to_lua(lua, &JsonValue::Object(event.data.clone()))?,
    )?;
    table.set("timeline", json_to_lua(lua, &event.timeline)?)?;
    Ok(table)
}
