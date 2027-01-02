use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value};
use sttpipe_overlay::{LeaderRow, LeaderSection};

use crate::leader::keys::canonical_key_name;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaderAction {
    Command {
        name: String,
        args: Map<String, Value>,
    },
    Trigger {
        name: String,
        args: Map<String, Value>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaderKeymap {
    pub sections: Vec<LeaderSection>,
    pub actions: BTreeMap<String, LeaderAction>,
}

fn node_args(node: &Value) -> Map<String, Value> {
    node.get("args")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn command_fields(name: &str, args: &Map<String, Value>) -> (String, Map<String, Value>) {
    let mut fields = Map::new();
    fields.insert("name".to_string(), Value::String(name.to_string()));
    fields.insert("args".to_string(), Value::Object(args.clone()));
    ("command".to_string(), fields)
}

pub fn parse_keymap(reply: &Value) -> LeaderKeymap {
    let mut sections = Vec::new();
    let mut actions = BTreeMap::new();
    let mut seen_keys = HashSet::new();

    let Some(plugins) = reply.get("plugins").and_then(Value::as_array) else {
        return LeaderKeymap { sections, actions };
    };

    for plugin in plugins {
        let title = plugin
            .get("plugin")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let Some(binds) = plugin.get("binds").and_then(Value::as_array) else {
            continue;
        };
        let mut rows = Vec::new();
        for node in binds {
            let Some(raw_key) = node.get("key").and_then(Value::as_str) else {
                continue;
            };
            let Some(key) = canonical_key_name(raw_key) else {
                continue;
            };
            let declared_label = node.get("label").and_then(Value::as_str);

            if node.get("children").and_then(Value::as_array).is_some() {
                let label = declared_label
                    .map(str::to_string)
                    .unwrap_or_else(|| key.clone());
                if !seen_keys.insert(key.clone()) {
                    eprintln!(
                        "sttpipe leader: duplicate key {key} from plugin {title}; keeping first binding"
                    );
                }
                rows.push(LeaderRow {
                    key,
                    label,
                    submenu: true,
                });
                continue;
            }

            let (label_default, action) =
                if let Some(command) = node.get("command").and_then(Value::as_str) {
                    (
                        command.to_string(),
                        LeaderAction::Command {
                            name: command.to_string(),
                            args: node_args(node),
                        },
                    )
                } else if let Some(trigger) = node.get("trigger").and_then(Value::as_str) {
                    (
                        trigger.to_string(),
                        LeaderAction::Trigger {
                            name: trigger.to_string(),
                            args: node_args(node),
                        },
                    )
                } else {
                    continue;
                };

            let label = declared_label.map(str::to_string).unwrap_or(label_default);
            let duplicate = !seen_keys.insert(key.clone());
            rows.push(LeaderRow {
                key: key.clone(),
                label,
                submenu: false,
            });
            if duplicate {
                eprintln!(
                    "sttpipe leader: duplicate key {key} from plugin {title}; keeping first binding"
                );
            } else {
                actions.insert(key, action);
            }
        }
        if !rows.is_empty() {
            sections.push(LeaderSection { title, rows });
        }
    }

    LeaderKeymap { sections, actions }
}

pub fn action_request(action: &LeaderAction) -> (String, Map<String, Value>) {
    match action {
        LeaderAction::Command { name, args } => command_fields(name, args),
        LeaderAction::Trigger { name, args } => match name.as_str() {
            "session-toggle" => ("session-toggle".to_string(), Map::new()),
            "tag" => {
                let mut fields = Map::new();
                let tag = args.get("name").cloned().unwrap_or(Value::Null);
                fields.insert("tag".to_string(), tag);
                ("tag".to_string(), fields)
            }
            "output_mode" => command_fields("output_mode", args),
            _ => command_fields(name, args),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sttpipe_overlay::LeaderRow;

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn parse_keymap_builds_sections_and_actions() {
        let reply = json!({
            "ok": true,
            "plugins": [
                {
                    "plugin": "markdown",
                    "binds": [
                        {
                            "key": "m",
                            "label": "marker",
                            "command": "marker",
                            "args": { "target": "cursor" },
                        },
                        { "key": "s", "trigger": "session-toggle" },
                    ],
                },
            ],
        });

        let keymap = parse_keymap(&reply);

        assert_eq!(keymap.sections.len(), 1);
        assert_eq!(keymap.sections[0].title, "markdown");
        assert_eq!(
            keymap.sections[0].rows,
            vec![
                LeaderRow {
                    key: "m".to_string(),
                    label: "marker".to_string(),
                    submenu: false,
                },
                LeaderRow {
                    key: "s".to_string(),
                    label: "session-toggle".to_string(),
                    submenu: false,
                },
            ]
        );
        assert_eq!(keymap.actions.len(), 2);
        assert_eq!(
            keymap.actions["m"],
            LeaderAction::Command {
                name: "marker".to_string(),
                args: map(json!({ "target": "cursor" })),
            }
        );
        assert_eq!(
            keymap.actions["s"],
            LeaderAction::Trigger {
                name: "session-toggle".to_string(),
                args: Map::new(),
            }
        );
    }

    #[test]
    fn parse_keymap_marks_group_nodes_as_submenus_without_actions() {
        let reply = json!({
            "ok": true,
            "plugins": [{
                "plugin": "markdown",
                "binds": [{
                    "key": "p",
                    "label": "paragraph",
                    "children": [
                        { "key": "e", "label": "end paragraph", "command": "end-paragraph" },
                    ],
                }],
            }],
        });

        let keymap = parse_keymap(&reply);

        assert_eq!(
            keymap.sections[0].rows,
            vec![LeaderRow {
                key: "p".to_string(),
                label: "paragraph".to_string(),
                submenu: true,
            }]
        );
        assert!(keymap.actions.is_empty());
    }

    #[test]
    fn parse_keymap_keeps_first_on_duplicate_key_across_plugins() {
        let reply = json!({
            "ok": true,
            "plugins": [
                {
                    "plugin": "first",
                    "binds": [{ "key": "x", "command": "one" }],
                },
                {
                    "plugin": "second",
                    "binds": [{ "key": "x", "command": "two" }],
                },
            ],
        });

        let keymap = parse_keymap(&reply);

        assert_eq!(keymap.sections.len(), 2);
        assert_eq!(keymap.sections[0].title, "first");
        assert_eq!(keymap.sections[1].title, "second");
        assert_eq!(keymap.sections[0].rows.len(), 1);
        assert_eq!(keymap.sections[1].rows.len(), 1);
        assert_eq!(keymap.sections[1].rows[0].key, "x");
        assert_eq!(
            keymap.actions["x"],
            LeaderAction::Command {
                name: "one".to_string(),
                args: Map::new(),
            }
        );
    }

    #[test]
    fn parse_keymap_keeps_first_submenu_over_later_leaf() {
        let reply = json!({
            "ok": true,
            "plugins": [
                {
                    "plugin": "first",
                    "binds": [{
                        "key": "p",
                        "label": "paragraph",
                        "children": [{ "key": "e", "command": "end-paragraph" }],
                    }],
                },
                {
                    "plugin": "second",
                    "binds": [{ "key": "p", "command": "two" }],
                },
            ],
        });

        let keymap = parse_keymap(&reply);

        assert_eq!(keymap.sections.len(), 2);
        assert_eq!(keymap.sections[0].rows.len(), 1);
        assert!(keymap.sections[0].rows[0].submenu);
        assert_eq!(keymap.sections[1].rows.len(), 1);
        assert_eq!(keymap.sections[1].rows[0].key, "p");
        assert!(!keymap.sections[1].rows[0].submenu);
        assert!(keymap.actions.is_empty());
    }

    #[test]
    fn parse_keymap_keeps_first_leaf_over_later_submenu() {
        let reply = json!({
            "ok": true,
            "plugins": [
                {
                    "plugin": "first",
                    "binds": [{ "key": "p", "command": "one" }],
                },
                {
                    "plugin": "second",
                    "binds": [{
                        "key": "p",
                        "label": "paragraph",
                        "children": [{ "key": "e", "command": "end-paragraph" }],
                    }],
                },
            ],
        });

        let keymap = parse_keymap(&reply);

        assert_eq!(keymap.sections.len(), 2);
        assert_eq!(keymap.sections[0].rows.len(), 1);
        assert!(!keymap.sections[0].rows[0].submenu);
        assert_eq!(keymap.sections[1].rows.len(), 1);
        assert_eq!(keymap.sections[1].rows[0].key, "p");
        assert!(keymap.sections[1].rows[0].submenu);
        assert_eq!(
            keymap.actions["p"],
            LeaderAction::Command {
                name: "one".to_string(),
                args: Map::new(),
            }
        );
    }

    #[test]
    fn parse_keymap_skips_reserved_escape() {
        let reply = json!({
            "ok": true,
            "plugins": [{
                "plugin": "markdown",
                "binds": [
                    { "key": "Escape", "command": "nope" },
                    { "key": "m", "command": "marker" },
                ],
            }],
        });

        let keymap = parse_keymap(&reply);

        assert_eq!(
            keymap.sections[0].rows,
            vec![LeaderRow {
                key: "m".to_string(),
                label: "marker".to_string(),
                submenu: false,
            }]
        );
        assert!(!keymap.actions.contains_key("escape"));
        assert_eq!(keymap.actions.len(), 1);
    }

    #[test]
    fn action_request_maps_trigger_names() {
        let command = LeaderAction::Command {
            name: "marker".to_string(),
            args: map(json!({ "target": "cursor" })),
        };
        assert_eq!(
            action_request(&command),
            (
                "command".to_string(),
                map(json!({
                    "name": "marker",
                    "args": { "target": "cursor" },
                })),
            )
        );

        let session_toggle = LeaderAction::Trigger {
            name: "session-toggle".to_string(),
            args: Map::new(),
        };
        assert_eq!(
            action_request(&session_toggle),
            ("session-toggle".to_string(), Map::new())
        );

        let tag = LeaderAction::Trigger {
            name: "tag".to_string(),
            args: map(json!({ "name": "prose" })),
        };
        assert_eq!(
            action_request(&tag),
            ("tag".to_string(), map(json!({ "tag": "prose" })))
        );

        let output_mode = LeaderAction::Trigger {
            name: "output_mode".to_string(),
            args: map(json!({ "mode": "final" })),
        };
        assert_eq!(
            action_request(&output_mode),
            (
                "command".to_string(),
                map(json!({
                    "name": "output_mode",
                    "args": { "mode": "final" },
                })),
            )
        );

        let draft = LeaderAction::Trigger {
            name: "draft.accept".to_string(),
            args: map(json!({ "id": 3 })),
        };
        assert_eq!(
            action_request(&draft),
            (
                "command".to_string(),
                map(json!({
                    "name": "draft.accept",
                    "args": { "id": 3 },
                })),
            )
        );
    }
}
