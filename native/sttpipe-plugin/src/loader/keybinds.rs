use mlua::{Table, Value};
use serde_json::{Map as JsonMap, Value as JsonValue};
use std::collections::HashSet;
use std::ffi::c_void;

const MAX_KEYBIND_DEPTH: usize = 16;

#[derive(Debug, Clone, PartialEq)]
pub enum KeybindAction {
    Command {
        name: String,
        args: Option<JsonValue>,
    },
    Trigger {
        name: String,
        args: Option<JsonValue>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct KeybindNode {
    pub key: String,
    pub label: Option<String>,
    pub action: Option<KeybindAction>,
    pub children: Option<Vec<KeybindNode>>,
}

impl KeybindNode {
    pub fn to_json(&self) -> JsonValue {
        let mut object = JsonMap::new();
        object.insert("key".to_string(), JsonValue::String(self.key.clone()));
        if let Some(label) = &self.label {
            object.insert("label".to_string(), JsonValue::String(label.clone()));
        }
        match &self.action {
            Some(KeybindAction::Command { name, args }) => {
                object.insert("command".to_string(), JsonValue::String(name.clone()));
                if let Some(args) = args {
                    object.insert("args".to_string(), args.clone());
                }
            }
            Some(KeybindAction::Trigger { name, args }) => {
                object.insert("trigger".to_string(), JsonValue::String(name.clone()));
                if let Some(args) = args {
                    object.insert("args".to_string(), args.clone());
                }
            }
            None => {}
        }
        if let Some(children) = &self.children {
            let items = children.iter().map(KeybindNode::to_json).collect();
            object.insert("children".to_string(), JsonValue::Array(items));
        }
        JsonValue::Object(object)
    }
}

/// Parses the `keybinds` declaration: a contiguous list of nodes, each either a
/// `command`/`trigger` leaf or a `children` submenu.
pub fn parse_keybinds(table: &Table) -> Result<Option<Vec<KeybindNode>>, String> {
    let value = table.get::<Value>("keybinds").map_err(|e| e.to_string())?;
    let list = match value {
        Value::Nil => return Ok(None),
        Value::Table(list) => list,
        _ => return Err("keybinds must be a list of nodes".to_string()),
    };
    let mut visited = HashSet::new();
    Ok(Some(parse_keybind_list(list, 0, &mut visited)?))
}

fn parse_keybind_list(
    list: Table,
    depth: usize,
    visited: &mut HashSet<*const c_void>,
) -> Result<Vec<KeybindNode>, String> {
    let pointer = list.to_pointer();
    if !visited.insert(pointer) {
        return Err("keybinds contains a cyclic children table".to_string());
    }
    let mut entries: Vec<(usize, Table)> = Vec::new();
    let mut length = 0usize;
    for pair in list.pairs::<Value, Value>() {
        let (index_value, value) = pair.map_err(|e| e.to_string())?;
        let Value::Integer(index) = index_value else {
            return Err("keybinds must be a list of nodes".to_string());
        };
        if index < 1 {
            return Err("keybinds must be a list of nodes".to_string());
        }
        let index = index as usize;
        length = length.max(index);
        let Value::Table(node) = value else {
            return Err("keybinds entries must be node tables".to_string());
        };
        entries.push((index, node));
    }
    if entries.len() != length {
        return Err("keybinds must be a list of nodes".to_string());
    }
    entries.sort_by_key(|(index, _)| *index);

    let mut nodes = Vec::with_capacity(length);
    let mut seen = HashSet::new();
    for (_, node) in entries {
        let parsed = parse_keybind_node(&node, depth, visited)?;
        if !seen.insert(parsed.key.clone()) {
            return Err(format!("keybinds duplicate key: {}", parsed.key));
        }
        nodes.push(parsed);
    }
    visited.remove(&pointer);
    Ok(nodes)
}

fn parse_keybind_node(
    node: &Table,
    depth: usize,
    visited: &mut HashSet<*const c_void>,
) -> Result<KeybindNode, String> {
    if depth > MAX_KEYBIND_DEPTH {
        return Err(format!(
            "keybinds nesting exceeds maximum depth of {MAX_KEYBIND_DEPTH}"
        ));
    }
    let key = match node.get::<Value>("key").map_err(|e| e.to_string())? {
        Value::String(value) => {
            let key = value.to_str().map_err(|e| e.to_string())?.to_string();
            if key.is_empty() {
                return Err("keybinds node key must be a non-empty string".to_string());
            }
            key
        }
        _ => return Err("keybinds node key must be a non-empty string".to_string()),
    };
    let label = match node.get::<Value>("label").map_err(|e| e.to_string())? {
        Value::Nil => None,
        Value::String(value) => Some(value.to_str().map_err(|e| e.to_string())?.to_string()),
        _ => return Err(format!("keybinds node {key} label must be a string")),
    };
    let command = node.get::<Value>("command").map_err(|e| e.to_string())?;
    let trigger = node.get::<Value>("trigger").map_err(|e| e.to_string())?;
    let children = node.get::<Value>("children").map_err(|e| e.to_string())?;
    let count = usize::from(!matches!(command, Value::Nil))
        + usize::from(!matches!(trigger, Value::Nil))
        + usize::from(!matches!(children, Value::Nil));
    if count != 1 {
        return Err(format!(
            "keybinds node {key} must have exactly one of command, trigger or children"
        ));
    }
    if !matches!(command, Value::Nil) {
        let name = parse_action_name(&command, &key, "command")?;
        let args = parse_args(node, &key)?;
        return Ok(KeybindNode {
            key,
            label,
            action: Some(KeybindAction::Command { name, args }),
            children: None,
        });
    }
    if !matches!(trigger, Value::Nil) {
        let name = parse_action_name(&trigger, &key, "trigger")?;
        let args = parse_args(node, &key)?;
        return Ok(KeybindNode {
            key,
            label,
            action: Some(KeybindAction::Trigger { name, args }),
            children: None,
        });
    }
    if !matches!(
        node.get::<Value>("args").map_err(|e| e.to_string())?,
        Value::Nil
    ) {
        return Err(format!(
            "keybinds node {key} args are only allowed with command or trigger"
        ));
    }
    let Value::Table(list) = children else {
        return Err(format!(
            "keybinds node {key} children must be a list of nodes"
        ));
    };
    let children = parse_keybind_list(list, depth + 1, visited)?;
    Ok(KeybindNode {
        key,
        label,
        action: None,
        children: Some(children),
    })
}

fn parse_action_name(value: &Value, key: &str, field: &str) -> Result<String, String> {
    let Value::String(name) = value else {
        return Err(format!(
            "keybinds node {key} {field} must be a non-empty string"
        ));
    };
    let name = name.to_str().map_err(|e| e.to_string())?.to_string();
    if name.is_empty() {
        return Err(format!(
            "keybinds node {key} {field} must be a non-empty string"
        ));
    }
    Ok(name)
}

fn parse_args(node: &Table, key: &str) -> Result<Option<JsonValue>, String> {
    match node.get::<Value>("args").map_err(|e| e.to_string())? {
        Value::Nil => Ok(None),
        Value::Table(table) => {
            let value = serde_json::to_value(&table)
                .map_err(|e| format!("keybinds node {key} args must be JSON-serializable: {e}"))?;
            if !value.is_object() {
                return Err(format!("keybinds node {key} args must be an object"));
            }
            Ok(Some(value))
        }
        _ => Err(format!("keybinds node {key} args must be an object")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mlua::{Lua, Table};
    use serde_json::json;

    fn parse(lua: &Lua, chunk: &str) -> Result<Option<Vec<KeybindNode>>, String> {
        let table: Table = lua.load(chunk).eval().unwrap();
        parse_keybinds(&table)
    }

    #[test]
    fn keybinds_declaration_parses_into_a_tree() {
        let lua = Lua::new();
        let parsed = parse(
            &lua,
            r#"
            return {
              keybinds = {
                { key = "m", label = "marker", command = "marker", args = { target = "cursor" } },
                { key = "p", label = "paragraph", children = {
                    { key = "e", label = "end paragraph", command = "end-paragraph" },
                } },
                { key = "s", label = "toggle dictation", trigger = "session-toggle" },
              },
            }
            "#,
        )
        .unwrap()
        .unwrap();

        assert_eq!(parsed.len(), 3);

        assert_eq!(parsed[0].key, "m");
        assert_eq!(parsed[0].label.as_deref(), Some("marker"));
        assert_eq!(
            parsed[0].action,
            Some(KeybindAction::Command {
                name: "marker".to_string(),
                args: Some(json!({ "target": "cursor" })),
            })
        );
        assert!(parsed[0].children.is_none());

        assert_eq!(parsed[1].key, "p");
        assert_eq!(parsed[1].label.as_deref(), Some("paragraph"));
        assert!(parsed[1].action.is_none());
        let children = parsed[1].children.as_ref().unwrap();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].key, "e");
        assert_eq!(children[0].label.as_deref(), Some("end paragraph"));
        assert_eq!(
            children[0].action,
            Some(KeybindAction::Command {
                name: "end-paragraph".to_string(),
                args: None,
            })
        );

        assert_eq!(parsed[2].key, "s");
        assert_eq!(
            parsed[2].action,
            Some(KeybindAction::Trigger {
                name: "session-toggle".to_string(),
                args: None,
            })
        );
        assert!(parsed[2].children.is_none());
    }

    #[test]
    fn malformed_keybind_node_fails() {
        let lua = Lua::new();

        let missing_key = parse(&lua, r#"return { keybinds = { { command = "x" } } }"#);
        assert!(
            missing_key.unwrap_err().contains("key"),
            "missing key must fail"
        );

        let two_actions = parse(
            &lua,
            r#"return { keybinds = { { key = "a", command = "x", trigger = "y" } } }"#,
        );
        assert!(
            two_actions.unwrap_err().contains("exactly one"),
            "command and trigger together must fail"
        );

        let action_and_children = parse(
            &lua,
            r#"return { keybinds = { { key = "a", command = "x", children = {
                { key = "b", command = "y" },
            } } } }"#,
        );
        assert!(
            action_and_children.unwrap_err().contains("exactly one"),
            "command and children together must fail"
        );

        let no_action = parse(&lua, r#"return { keybinds = { { key = "a" } } }"#);
        assert!(
            no_action.unwrap_err().contains("exactly one"),
            "node without an action must fail"
        );
    }

    #[test]
    fn duplicate_key_within_a_level_fails() {
        let lua = Lua::new();

        let duplicate = parse(
            &lua,
            r#"
            return {
              keybinds = {
                { key = "m", command = "a" },
                { key = "m", command = "b" },
              },
            }
            "#,
        );
        assert!(duplicate.unwrap_err().contains("duplicate"));

        let nested_duplicate = parse(
            &lua,
            r#"
            return {
              keybinds = {
                { key = "p", children = {
                    { key = "e", command = "a" },
                    { key = "e", command = "b" },
                } },
              },
            }
            "#,
        );
        assert!(nested_duplicate.unwrap_err().contains("duplicate"));
    }

    #[test]
    fn keybind_node_serializes_to_the_wire_shape() {
        let lua = Lua::new();
        let parsed = parse(
            &lua,
            r#"
            return {
              keybinds = {
                { key = "m", label = "marker", command = "marker", args = { target = "cursor" } },
                { key = "e", command = "end-paragraph" },
                { key = "s", trigger = "session-toggle" },
                { key = "p", label = "paragraph", children = {
                    { key = "e", label = "end paragraph", command = "end-paragraph" },
                } },
              },
            }
            "#,
        )
        .unwrap()
        .unwrap();

        assert_eq!(
            parsed[0].to_json(),
            json!({
                "key": "m",
                "label": "marker",
                "command": "marker",
                "args": { "target": "cursor" },
            })
        );
        assert_eq!(
            parsed[1].to_json(),
            json!({ "key": "e", "command": "end-paragraph" })
        );
        assert_eq!(
            parsed[2].to_json(),
            json!({ "key": "s", "trigger": "session-toggle" })
        );
        assert_eq!(
            parsed[3].to_json(),
            json!({
                "key": "p",
                "label": "paragraph",
                "children": [
                    { "key": "e", "label": "end paragraph", "command": "end-paragraph" },
                ],
            })
        );
    }

    #[test]
    fn args_must_be_an_object_and_not_allowed_on_groups() {
        let lua = Lua::new();

        let on_group = parse(
            &lua,
            r#"
            return {
              keybinds = {
                { key = "p", children = {
                    { key = "e", command = "end-paragraph" },
                }, args = { target = "cursor" } },
              },
            }
            "#,
        );
        assert!(
            on_group.unwrap_err().contains("args"),
            "args on a children node must fail"
        );

        let scalar = parse(
            &lua,
            r#"return { keybinds = { { key = "a", command = "x", args = "nope" } } }"#,
        );
        assert!(
            scalar.unwrap_err().contains("args"),
            "scalar args must fail"
        );

        let array = parse(
            &lua,
            r#"return { keybinds = { { key = "a", command = "x", args = { "one", "two" } } } }"#,
        );
        assert!(array.unwrap_err().contains("args"), "array args must fail");

        let number = parse(
            &lua,
            r#"return { keybinds = { { key = "a", command = "x", args = 3 } } }"#,
        );
        assert!(
            number.unwrap_err().contains("args"),
            "numeric args must fail"
        );

        let empty = parse(
            &lua,
            r#"return { keybinds = { { key = "a", command = "x", args = {} } } }"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            empty[0].action,
            Some(KeybindAction::Command {
                name: "x".to_string(),
                args: Some(json!({})),
            })
        );
    }

    #[test]
    fn cyclic_children_table_fails_without_overflowing() {
        let lua = Lua::new();
        let result = parse(
            &lua,
            r#"
            local node = { key = "a", children = {} }
            node.children[1] = node
            return { keybinds = { node } }
            "#,
        );
        assert!(
            result.unwrap_err().contains("cyclic"),
            "self-referential children must fail"
        );
    }

    #[test]
    fn over_deep_children_nesting_fails() {
        let lua = Lua::new();
        let result = parse(
            &lua,
            r#"
            local child = { key = "a", command = "x" }
            for _ = 1, 20 do
              child = { key = "a", children = { child } }
            end
            return { keybinds = { child } }
            "#,
        );
        assert!(
            result.unwrap_err().contains("depth"),
            "too-deep nesting must fail"
        );
    }
}
