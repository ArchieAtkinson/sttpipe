use super::LoadError;
use crate::host::LuaHost;
use mlua::{Function, Table, Value};

pub(super) fn validate_table(host: &LuaHost, table: &Table) -> Result<(), LoadError> {
    if let Value::Function(validate) = table
        .get::<Value>("validate")
        .map_err(|e| LoadError::Plugin(e.to_string()))?
    {
        validate_plugin(host, validate).map_err(LoadError::Validate)?;
    }
    Ok(())
}

pub(super) fn validate_plugin(host: &LuaHost, validate: Function) -> Result<(), String> {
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
