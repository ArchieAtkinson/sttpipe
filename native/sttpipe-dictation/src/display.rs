use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

pub use sttpipe_protocol::display::DisplayPrimitive;

/// One change to the display store: a new value or a removal (`item == None`).
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayChange {
    pub key: String,
    pub item: Option<DisplayPrimitive>,
}

pub type DisplayListener = Arc<dyn Fn(&[DisplayChange]) + Send + Sync>;

/// Stores plugin-published display items, namespaced as `<plugin>.<name>`.
#[derive(Default)]
pub struct DisplayStore {
    items: Mutex<BTreeMap<String, DisplayPrimitive>>,
    listener: Mutex<Option<DisplayListener>>,
}

impl fmt::Debug for DisplayStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        formatter
            .debug_struct("DisplayStore")
            .field("items", &*items)
            .finish()
    }
}

impl DisplayStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a callback invoked after display values change. The callback
    /// runs without the store lock held and receives every change from one
    /// operation in order.
    pub fn set_listener(&self, listener: DisplayListener) {
        *self.listener.lock().unwrap_or_else(|e| e.into_inner()) = Some(listener);
    }

    fn notify(&self, changes: &[DisplayChange]) {
        if changes.is_empty() {
            return;
        }
        let listener = self
            .listener
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(listener) = listener {
            listener(changes);
        }
    }

    /// Publishes (or replaces) one item, or removes it when `item` is `None`.
    pub fn publish(&self, plugin: &str, name: &str, item: Option<&Value>) -> Result<(), String> {
        let name = validate_identifier("display item name", name)?;
        let plugin = validate_identifier("plugin name", plugin)?;
        let key = format!("{plugin}.{name}");
        let parsed = match item {
            Some(value) => Some(DisplayPrimitive::parse(value)?),
            None => None,
        };
        let change = {
            let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
            match parsed {
                Some(primitive) => {
                    items.insert(key.clone(), primitive.clone());
                    DisplayChange {
                        key,
                        item: Some(primitive),
                    }
                }
                None => {
                    items.remove(&key);
                    DisplayChange { key, item: None }
                }
            }
        };
        self.notify(std::slice::from_ref(&change));
        Ok(())
    }

    /// Removes every item owned by `plugin`, e.g. when the plugin disables.
    pub fn clear_plugin(&self, plugin: &str) {
        let prefix = format!("{plugin}.");
        let changes = {
            let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = items
                .keys()
                .filter(|key| key.starts_with(&prefix))
                .cloned()
                .collect();
            for key in &keys {
                items.remove(key);
            }
            keys.into_iter()
                .map(|key| DisplayChange { key, item: None })
                .collect::<Vec<_>>()
        };
        self.notify(&changes);
    }

    /// Removes all plugin-published items, e.g. on session transition.
    pub fn clear_all(&self) {
        let changes = {
            let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = items.keys().cloned().collect();
            items.clear();
            keys.into_iter()
                .map(|key| DisplayChange { key, item: None })
                .collect::<Vec<_>>()
        };
        self.notify(&changes);
    }

    pub fn payload(&self) -> Map<String, Value> {
        let items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        items
            .iter()
            .map(|(key, item)| (key.clone(), item.to_value()))
            .collect()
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
            .publish(
                "cues",
                "active",
                Some(&json!({"type": "badge", "text": "prose"})),
            )
            .unwrap();
        store
            .publish(
                "meter",
                "level",
                Some(&json!({"type": "meter", "value": 0.5})),
            )
            .unwrap();
        store
            .publish(
                "stats",
                "count",
                Some(&json!({"type": "value", "value": 3})),
            )
            .unwrap();
        store
            .publish(
                "stats",
                "note",
                Some(&json!({"type": "text", "text": "hi"})),
            )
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
        assert!(store.payload().is_empty());
    }

    #[test]
    fn invalid_items_and_names_are_rejected() {
        let store = DisplayStore::new();
        for (name, item, needle) in [
            (
                "",
                json!({"type": "text", "text": "x"}),
                "display item name",
            ),
            (
                "bad.name",
                json!({"type": "text", "text": "x"}),
                "display item name",
            ),
            ("x", json!({"type": "unknown"}), "unknown display item type"),
            ("x", json!({"type": "text"}), "field 'text'"),
            ("x", json!({"type": "text", "text": 1}), "field 'text'"),
            (
                "x",
                json!({"type": "text", "text": "a", "extra": 1}),
                "does not accept",
            ),
            (
                "x",
                json!({"type": "value", "value": null}),
                "field 'value'",
            ),
            ("x", json!({"type": "value", "value": []}), "field 'value'"),
            (
                "x",
                json!({"type": "meter", "value": 1.5}),
                "between 0 and 1",
            ),
            (
                "x",
                json!({"type": "meter", "value": "0.5"}),
                "between 0 and 1",
            ),
        ] {
            let error = store.publish("plug", name, Some(&item)).unwrap_err();
            assert!(error.contains(needle), "error {error:?} missing {needle:?}");
        }
        let error = store
            .publish(
                "bad.plugin",
                "x",
                Some(&json!({"type": "text", "text": "a"})),
            )
            .unwrap_err();
        assert!(error.contains("plugin name"), "{error}");
    }

    #[test]
    fn listener_reports_publish_replace_remove_and_clear() {
        let store = DisplayStore::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&seen);
        store.set_listener(Arc::new(move |changes| {
            captured
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(changes);
        }));
        store
            .publish(
                "silence",
                "speaking",
                Some(&json!({"type": "light", "on": true})),
            )
            .unwrap();
        store
            .publish(
                "silence",
                "speaking",
                Some(&json!({"type": "light", "on": false})),
            )
            .unwrap();
        store.publish("silence", "speaking", None).unwrap();
        store
            .publish(
                "cues",
                "active",
                Some(&json!({"type": "badge", "text": "prose"})),
            )
            .unwrap();
        store.clear_all();
        let seen = seen.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(seen.len(), 5);
        assert_eq!(seen[0].key, "silence.speaking");
        assert_eq!(seen[0].item, Some(DisplayPrimitive::Light(true)));
        assert_eq!(seen[1].item, Some(DisplayPrimitive::Light(false)));
        assert_eq!(seen[2].item, None);
        assert_eq!(seen[3].key, "cues.active");
        assert_eq!(seen[4].key, "cues.active");
        assert_eq!(seen[4].item, None);
    }

    #[test]
    fn light_roundtrip_and_validation() {
        let store = DisplayStore::new();
        store
            .publish(
                "silence",
                "speaking",
                Some(&json!({"type": "light", "on": true})),
            )
            .unwrap();
        assert_eq!(
            Value::Object(store.payload()),
            json!({"silence.speaking": {"type": "light", "on": true}})
        );
        store
            .publish(
                "silence",
                "speaking",
                Some(&json!({"type": "light", "on": false})),
            )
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
            let error = store
                .publish("silence", "speaking", Some(&item))
                .unwrap_err();
            assert!(error.contains("light"), "item {item}: {error}");
        }
    }
}
