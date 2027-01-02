use crate::cli::args::{parse_args, Command};
use serde_json::{Map, Value};
use std::path::PathBuf;

#[test]
fn unknown_subcommand_exits_with_usage_error() {
    let err = parse_args(&["hook".to_string()]).unwrap_err();
    assert!(err.contains("unknown command"), "{err}");
    let err = parse_args(&["install-hook".to_string()]).unwrap_err();
    assert!(err.contains("unknown command"), "{err}");
    let err = parse_args(&["tag".to_string()]).unwrap_err();
    assert!(err.contains("tag"), "{err}");
    let err = parse_args(&[]).unwrap_err();
    assert!(err.contains("command"), "{err}");
    let parsed = parse_args(&["tag".to_string(), "bogus".to_string()]).unwrap();
    assert_eq!(parsed.command, Command::Tag("bogus".to_string()));
}

#[test]
fn invalid_arguments_return_clear_errors() {
    let cases: [(&[&str], &str); 11] = [
        (&["--config"], "--config requires a path"),
        (&["serve", "--bogus"], "invalid arguments for serve"),
        (&["overlay", "x"], "invalid arguments for overlay"),
        (
            &["session-toggle", "x"],
            "invalid arguments for session-toggle",
        ),
        (&["status", "x"], "invalid arguments for status"),
        (&["tag"], "tag requires a name"),
        (&["tag", ""], "tag must not be empty"),
        (&["output-mode"], "output-mode requires a mode"),
        (&["output-mode", ""], "output-mode must not be empty"),
        (&["command"], "command requires a name"),
        (&["command", "x", "bad"], "key=value"),
    ];
    for (args, needle) in cases {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let err = parse_args(&args).unwrap_err();
        assert!(err.contains(needle), "{args:?}: {err}");
    }
}

#[test]
fn leader_subcommand_parses() {
    assert_eq!(
        parse_args(&["leader".into()]).unwrap().command,
        Command::Leader
    );
    let err = parse_args(&["leader".into(), "x".into()]).unwrap_err();
    assert!(err.contains("invalid arguments for leader"), "{err}");
}

#[test]
fn parse_global_config_and_simple_commands() {
    let parsed = parse_args(&[
        "--config=/tmp/a.toml".to_string(),
        "tag".to_string(),
        "thought".to_string(),
    ])
    .unwrap();
    assert_eq!(parsed.config, Some(PathBuf::from("/tmp/a.toml")));
    assert_eq!(parsed.command, Command::Tag("thought".to_string()));
    for (arg, expected) in [
        ("session-toggle", Command::SessionToggle),
        ("status", Command::Status),
    ] {
        let parsed = parse_args(&[arg.to_string()]).unwrap();
        assert_eq!(parsed.command, expected);
    }
    let parsed = parse_args(&["output-mode".to_string(), "draft".to_string()]).unwrap();
    assert_eq!(parsed.command, Command::OutputMode("draft".to_string()));
    let parsed = parse_args(&["command".to_string(), "end-paragraph".to_string()]).unwrap();
    assert_eq!(
        parsed.command,
        Command::Custom {
            name: "end-paragraph".to_string(),
            args: Map::new(),
        }
    );
    let parsed = parse_args(&[
        "command".to_string(),
        "marker".to_string(),
        "a=1".to_string(),
        "b=two".to_string(),
    ])
    .unwrap();
    let mut expected_args = Map::new();
    expected_args.insert("a".to_string(), Value::String("1".to_string()));
    expected_args.insert("b".to_string(), Value::String("two".to_string()));
    assert_eq!(
        parsed.command,
        Command::Custom {
            name: "marker".to_string(),
            args: expected_args,
        }
    );
}
