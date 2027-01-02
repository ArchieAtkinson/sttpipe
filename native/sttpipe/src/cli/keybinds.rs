use serde_json::{json, Value};
use sttpipe_toolkit::plugin::loader::KeybindNode;

pub(crate) fn keybinds_reply(plugins: &[(String, Vec<KeybindNode>)]) -> Value {
    let entries: Vec<Value> = plugins
        .iter()
        .filter(|(_, binds)| !binds.is_empty())
        .map(|(name, binds)| {
            let nodes: Vec<Value> = binds.iter().map(KeybindNode::to_json).collect();
            json!({ "plugin": name, "binds": nodes })
        })
        .collect();
    json!({ "ok": true, "plugins": entries })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sttpipe_toolkit::plugin::loader::{KeybindAction, KeybindNode};

    #[test]
    fn keybinds_reply_lists_declaring_plugins_and_omits_empty_ones() {
        let plugins = vec![
            (
                "marker".to_string(),
                vec![KeybindNode {
                    key: "m".to_string(),
                    label: Some("marker".to_string()),
                    action: Some(KeybindAction::Command {
                        name: "marker".to_string(),
                        args: Some(json!({ "target": "cursor" })),
                    }),
                    children: None,
                }],
            ),
            ("empty".to_string(), Vec::new()),
            (
                "recorder".to_string(),
                vec![KeybindNode {
                    key: "s".to_string(),
                    label: None,
                    action: Some(KeybindAction::Trigger {
                        name: "session-toggle".to_string(),
                        args: None,
                    }),
                    children: None,
                }],
            ),
        ];

        assert_eq!(
            keybinds_reply(&plugins),
            json!({
                "ok": true,
                "plugins": [
                    {
                        "plugin": "marker",
                        "binds": [{
                            "key": "m",
                            "label": "marker",
                            "command": "marker",
                            "args": { "target": "cursor" },
                        }],
                    },
                    {
                        "plugin": "recorder",
                        "binds": [{ "key": "s", "trigger": "session-toggle" }],
                    },
                ],
            })
        );
    }
}
