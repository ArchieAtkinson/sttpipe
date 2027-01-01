use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// Published display primitives supported by the overlay.
#[derive(Debug, Clone, PartialEq)]
pub enum DisplayPrimitive {
    Text(String),
    Value(Value),
    Badge(String),
    Meter(f64),
    Light(bool),
}

impl DisplayPrimitive {
    pub fn parse(value: &Value) -> Result<Self, String> {
        let Some(object) = value.as_object() else {
            return Err("display item must be an object".to_string());
        };
        let Some(kind) = object.get("type").and_then(Value::as_str) else {
            return Err("display item field 'type' must be a string".to_string());
        };
        let reject_extra = |allowed: &[&str]| -> Result<(), String> {
            for key in object.keys() {
                if key != "type" && !allowed.contains(&key.as_str()) {
                    return Err(format!(
                        "display item type '{kind}' does not accept field '{key}'"
                    ));
                }
            }
            Ok(())
        };
        match kind {
            "text" | "badge" => {
                reject_extra(&["text"])?;
                let text = match object.get("text") {
                    Some(Value::String(text)) => text.clone(),
                    _ => return Err(format!("display item field 'text' must be a string")),
                };
                if kind == "text" {
                    Ok(Self::Text(text))
                } else {
                    Ok(Self::Badge(text))
                }
            }
            "value" => {
                reject_extra(&["value"])?;
                let value = match object.get("value") {
                    Some(
                        value @ (Value::String(_) | Value::Number(_) | Value::Bool(_)),
                    ) => value.clone(),
                    _ => {
                        return Err(
                            "display value item field 'value' must be a string, number or boolean"
                                .to_string(),
                        )
                    }
                };
                Ok(Self::Value(value))
            }
            "meter" => {
                reject_extra(&["value"])?;
                let value = match object.get("value") {
                    Some(Value::Number(number)) => number.as_f64(),
                    _ => None,
                };
                let Some(value) = value.filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
                else {
                    return Err(
                        "display meter item field 'value' must be a number between 0 and 1"
                            .to_string(),
                    );
                };
                Ok(Self::Meter(value))
            }
            "light" => {
                reject_extra(&["on"])?;
                match object.get("on") {
                    Some(Value::Bool(on)) => Ok(Self::Light(*on)),
                    _ => Err("display light item field 'on' must be a boolean".to_string()),
                }
            }
            other => Err(format!("unknown display item type: {other}")),
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Self::Text(text) => serde_json::json!({"type": "text", "text": text}),
            Self::Value(value) => serde_json::json!({"type": "value", "value": value}),
            Self::Badge(text) => serde_json::json!({"type": "badge", "text": text}),
            Self::Meter(value) => serde_json::json!({"type": "meter", "value": value}),
            Self::Light(on) => serde_json::json!({"type": "light", "on": on}),
        }
    }
}

/// Stores plugin-published display items, namespaced as `<plugin>.<name>`.
#[derive(Debug, Default)]
pub struct DisplayStore {
    items: Mutex<BTreeMap<String, DisplayPrimitive>>,
}

impl DisplayStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Publishes (or replaces) one item, or removes it when `item` is `None`.
    pub fn publish(
        &self,
        plugin: &str,
        name: &str,
        item: Option<&Value>,
    ) -> Result<(), String> {
        let name = validate_identifier("display item name", name)?;
        let plugin = validate_identifier("plugin name", plugin)?;
        let key = format!("{plugin}.{name}");
        let parsed = match item {
            Some(value) => Some(DisplayPrimitive::parse(value)?),
            None => None,
        };
        let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        match parsed {
            Some(primitive) => {
                items.insert(key, primitive);
            }
            None => {
                items.remove(&key);
            }
        }
        Ok(())
    }

    /// Removes every item owned by `plugin`, e.g. when the plugin disables.
    pub fn clear_plugin(&self, plugin: &str) {
        let prefix = format!("{plugin}.");
        let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        items.retain(|key, _| !key.starts_with(&prefix));
    }

    /// Removes all plugin-published items, e.g. on session transition.
    pub fn clear_all(&self) {
        let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        items.clear();
    }

    pub fn payload(&self) -> Map<String, Value> {
        let items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        items
            .iter()
            .map(|(key, item)| (key.clone(), item.to_value()))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.items
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }
}

/// Validates a plugin name against the same identifier rules used for display namespaces.
pub fn validate_plugin_name(value: &str) -> Result<(), String> {
    validate_identifier("plugin name", value).map(|_| ())
}

fn validate_identifier(kind: &str, value: &str) -> Result<String, String> {
    if value.is_empty() || value.len() > 64 {
        return Err(format!("{kind} must be 1..=64 characters"));
    }
    if !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!(
            "{kind} must contain only ASCII letters, digits, '_' or '-'"
        ));
    }
    Ok(value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn publish_roundtrip_and_namespacing() {
        let store = DisplayStore::new();
        store
            .publish("cues", "active", Some(&json!({"type": "badge", "text": "prose"})))
            .unwrap();
        store
            .publish("meter", "level", Some(&json!({"type": "meter", "value": 0.5})))
            .unwrap();
        store
            .publish("stats", "count", Some(&json!({"type": "value", "value": 3})))
            .unwrap();
        store
            .publish("stats", "note", Some(&json!({"type": "text", "text": "hi"})))
            .unwrap();
        assert_eq!(
            Value::Object(store.payload()),
            json!({
                "cues.active": {"type": "badge", "text": "prose"},
                "meter.level": {"type": "meter", "value": 0.5},
                "stats.count": {"type": "value", "value": 3},
                "stats.note": {"type": "text", "text": "hi"},
            })
        );

        store.publish("cues", "active", None).unwrap();
        assert!(!store.payload().contains_key("cues.active"));
        store.clear_plugin("stats");
        assert_eq!(
            Value::Object(store.payload()),
            json!({"meter.level": {"type": "meter", "value": 0.5}})
        );
        store.clear_all();
        assert!(store.is_empty());
    }

    #[test]
    fn invalid_items_and_names_are_rejected() {
        let store = DisplayStore::new();
        for (name, item, needle) in [
            ("", json!({"type": "text", "text": "x"}), "display item name"),
            ("bad.name", json!({"type": "text", "text": "x"}), "display item name"),
            ("x", json!({"type": "unknown"}), "unknown display item type"),
            ("x", json!({"type": "text"}), "field 'text'"),
            ("x", json!({"type": "text", "text": 1}), "field 'text'"),
            ("x", json!({"type": "text", "text": "a", "extra": 1}), "does not accept"),
            ("x", json!({"type": "value", "value": null}), "field 'value'"),
            ("x", json!({"type": "value", "value": []}), "field 'value'"),
            ("x", json!({"type": "meter", "value": 1.5}), "between 0 and 1"),
            ("x", json!({"type": "meter", "value": "0.5"}), "between 0 and 1"),
        ] {
            let error = store.publish("plug", name, Some(&item)).unwrap_err();
            assert!(error.contains(needle), "error {error:?} missing {needle:?}");
        }
        let error = store
            .publish("bad.plugin", "x", Some(&json!({"type": "text", "text": "a"})))
            .unwrap_err();
        assert!(error.contains("plugin name"), "{error}");
    }

    #[test]
    fn light_roundtrip_and_validation() {
        let store = DisplayStore::new();
        store
            .publish("silence", "speaking", Some(&json!({"type": "light", "on": true})))
            .unwrap();
        assert_eq!(
            Value::Object(store.payload()),
            json!({"silence.speaking": {"type": "light", "on": true}})
        );
        store
            .publish("silence", "speaking", Some(&json!({"type": "light", "on": false})))
            .unwrap();
        assert_eq!(
            Value::Object(store.payload()),
            json!({"silence.speaking": {"type": "light", "on": false}})
        );
        for item in [
            json!({"type": "light"}),
            json!({"type": "light", "on": "yes"}),
            json!({"type": "light", "on": 1}),
            json!({"type": "light", "on": true, "text": "x"}),
        ] {
            let error = store.publish("silence", "speaking", Some(&item)).unwrap_err();
            assert!(error.contains("light"), "item {item}: {error}");
        }
    }
}
