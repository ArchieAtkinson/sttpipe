use serde_json::{Map, Value};
use std::time::Duration;
use sttpipe_toolkit::config::Config;
use sttpipe_toolkit::server::send_command;

pub(crate) fn send_simple(config: &Config, command: &str, fields: Map<String, Value>) -> i32 {
    match send_command(
        &config.socket_path,
        command,
        Duration::from_secs(15),
        fields,
    ) {
        Ok(reply) => {
            let ok = reply.get("ok").and_then(Value::as_bool).unwrap_or(false);
            if !ok {
                let error = match reply.get("error") {
                    Some(Value::String(message)) => message.clone(),
                    Some(other) => other.to_string(),
                    None => "command failed".to_string(),
                };
                eprintln!("sttpipe: {error}");
                return 1;
            }
            let state = reply.get("state").and_then(Value::as_str).unwrap_or("");
            let tag = reply.get("tag").and_then(Value::as_str).unwrap_or("");
            let line = format!("{state} {tag}");
            let line = line.trim();
            if !line.is_empty() {
                println!("{line}");
            }
            0
        }
        Err(error) => {
            eprintln!("sttpipe: {error}");
            1
        }
    }
}
