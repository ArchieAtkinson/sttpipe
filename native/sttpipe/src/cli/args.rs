use serde_json::{Map, Value};
use std::path::PathBuf;

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Serve {
        overlay: bool,
    },
    Overlay,
    Leader,
    SessionToggle,
    Status,
    Tag(String),
    OutputMode(String),
    Custom {
        name: String,
        args: Map<String, Value>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub struct ParsedArgs {
    pub config: Option<PathBuf>,
    pub command: Command,
}

pub fn parse_args(args: &[String]) -> Result<ParsedArgs, String> {
    let mut index = 0;
    let mut config = None;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg == "--config" {
            index += 1;
            if index >= args.len() {
                return Err("--config requires a path".to_string());
            }
            config = Some(PathBuf::from(&args[index]));
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--config=") {
            if value.is_empty() {
                return Err("--config requires a path".to_string());
            }
            config = Some(PathBuf::from(value));
            index += 1;
        } else {
            break;
        }
    }
    if index >= args.len() {
        return Err("a command is required".to_string());
    }
    let name = args[index].as_str();
    let rest = &args[index + 1..];
    let command = match name {
        "serve" => match rest {
            [] => Command::Serve { overlay: false },
            [flag] if flag == "--overlay" => Command::Serve { overlay: true },
            _ => return Err("invalid arguments for serve".to_string()),
        },
        "overlay" => {
            if rest.is_empty() {
                Command::Overlay
            } else {
                return Err("invalid arguments for overlay".to_string());
            }
        }
        "leader" => {
            if rest.is_empty() {
                Command::Leader
            } else {
                return Err("invalid arguments for leader".to_string());
            }
        }
        "session-toggle" => {
            if rest.is_empty() {
                Command::SessionToggle
            } else {
                return Err("invalid arguments for session-toggle".to_string());
            }
        }
        "status" => {
            if rest.is_empty() {
                Command::Status
            } else {
                return Err("invalid arguments for status".to_string());
            }
        }
        "tag" => match rest {
            [tag] if !tag.is_empty() => Command::Tag(tag.clone()),
            [_] => return Err("tag must not be empty".to_string()),
            _ => return Err("tag requires a name".to_string()),
        },
        "output-mode" => match rest {
            [mode] if !mode.is_empty() => Command::OutputMode(mode.clone()),
            [_] => return Err("output-mode must not be empty".to_string()),
            _ => return Err("output-mode requires a mode".to_string()),
        },
        "command" => {
            let Some((name, arg_tokens)) = rest.split_first() else {
                return Err("command requires a name".to_string());
            };
            if name.is_empty() {
                return Err("command name must not be empty".to_string());
            }
            let mut args = Map::new();
            for token in arg_tokens {
                let Some((key, value)) = token.split_once('=') else {
                    return Err(format!("command arguments must be key=value, got: {token}"));
                };
                if key.is_empty() {
                    return Err("command argument key must not be empty".to_string());
                }
                args.insert(key.to_string(), Value::String(value.to_string()));
            }
            Command::Custom {
                name: name.clone(),
                args,
            }
        }
        other => return Err(format!("unknown command: {other}")),
    };
    Ok(ParsedArgs { config, command })
}
