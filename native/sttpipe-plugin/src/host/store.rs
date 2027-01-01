use serde_json::{Map, Value as JsonValue};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use super::LogFn;

/// Shared plugin key-value store.
///
/// Keys are namespaced by string prefix: `plugin.<name>.…` is private to one
/// plugin, `shared.…` is readable and writable by every plugin. Values are
/// arbitrary JSON. The map lives in memory and is persisted to one JSON file;
/// writes signal a background thread so the caller never touches disk on the
/// dictation path, and the last write is flushed when the store is dropped.
pub struct KvStore {
    map: Arc<Mutex<BTreeMap<String, JsonValue>>>,
    save_tx: Sender<SaveMsg>,
    saver: Mutex<Option<JoinHandle<()>>>,
}

enum SaveMsg {
    Flush,
    Stop,
}

impl KvStore {
    /// Loads the store from `path` (an absent or unreadable file starts empty)
    /// and starts the background saver. A final flush runs on drop.
    pub fn new(path: PathBuf, log: LogFn) -> Arc<Self> {
        let map = Arc::new(Mutex::new(load_map(&path, &log)));
        let (save_tx, save_rx) = mpsc::channel::<SaveMsg>();
        let saver_map = Arc::clone(&map);
        let saver_path = path.clone();
        let saver_log = log.clone();
        let saver = std::thread::Builder::new()
            .name("plugin-kv-save".to_string())
            .spawn(move || {
                while let Ok(message) = save_rx.recv() {
                    let snapshot = {
                        let map = saver_map.lock().unwrap_or_else(|e| e.into_inner());
                        map.clone()
                    };
                    if let Err(error) = write_map(&saver_path, &snapshot) {
                        (saver_log)(&format!("plugin kv save failed: {error}"));
                    }
                    if matches!(message, SaveMsg::Stop) {
                        break;
                    }
                }
            })
            .ok();
        if saver.is_none() {
            (log)("plugin kv saver thread unavailable; plugin state will not persist");
        }
        Arc::new(Self {
            map,
            save_tx,
            saver: Mutex::new(saver),
        })
    }

    /// Reads `key`, which must be under `plugin.<plugin>.` or `shared.`.
    pub fn get(&self, plugin: &str, key: &str) -> Result<Option<JsonValue>, String> {
        require_owned_key(plugin, key)?;
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        Ok(map.get(key).cloned())
    }

    /// Writes `key` under `plugin.<plugin>.` or `shared.`.
    pub fn set(&self, plugin: &str, key: &str, value: JsonValue) -> Result<(), String> {
        require_owned_key(plugin, key)?;
        {
            let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
            map.insert(key.to_string(), value);
        }
        self.signal_save();
        Ok(())
    }

    /// Deletes `key`; returns whether it existed.
    pub fn delete(&self, plugin: &str, key: &str) -> Result<bool, String> {
        require_owned_key(plugin, key)?;
        let removed = {
            let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(key).is_some()
        };
        if removed {
            self.signal_save();
        }
        Ok(removed)
    }

    /// Lists key/value pairs whose key starts with `prefix`, which must be
    /// `plugin.<plugin>` (optionally with a deeper path) or `shared` (likewise).
    pub fn list(&self, plugin: &str, prefix: &str) -> Result<Map<String, JsonValue>, String> {
        require_owned_prefix(plugin, prefix)?;
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        Ok(map
            .iter()
            .filter(|(key, _)| in_namespace(key, prefix))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect())
    }

    fn signal_save(&self) {
        let _ = self.save_tx.send(SaveMsg::Flush);
    }
}

impl Drop for KvStore {
    fn drop(&mut self) {
        let _ = self.save_tx.send(SaveMsg::Stop);
        if let Some(handle) = self.saver.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

fn own_root(plugin: &str) -> String {
    format!("plugin.{plugin}")
}

/// True when `key` is `prefix` or lives directly under it (separated by a dot),
/// so `plugin.alpha` never matches `plugin.alpha2.x`.
fn in_namespace(key: &str, prefix: &str) -> bool {
    let base = prefix.strip_suffix('.').unwrap_or(prefix);
    key == base
        || key
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with('.'))
}

fn require_owned_key(plugin: &str, key: &str) -> Result<(), String> {
    let own = format!("{}.", own_root(plugin));
    if key.starts_with(&own) || key.starts_with("shared.") {
        Ok(())
    } else {
        Err(format!(
            "kv key must start with \"{own}\" or \"shared.\": {key:?}"
        ))
    }
}

fn require_owned_prefix(plugin: &str, prefix: &str) -> Result<(), String> {
    let own = own_root(plugin);
    if prefix == own || prefix.starts_with(&format!("{own}.")) || prefix == "shared" {
        Ok(())
    } else if let Some(rest) = prefix.strip_prefix("shared.") {
        if !rest.is_empty() {
            Ok(())
        } else {
            Err("kv prefix must not be an empty namespace".to_string())
        }
    } else {
        Err(format!(
            "kv prefix must be \"{own}\" or \"shared\" (optionally deeper): {prefix:?}"
        ))
    }
}

fn load_map(path: &Path, log: &LogFn) -> BTreeMap<String, JsonValue> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return BTreeMap::new(),
        Err(error) => {
            (log)(&format!("plugin kv load failed: {error}"));
            return BTreeMap::new();
        }
    };
    match serde_json::from_str::<JsonValue>(&text) {
        Ok(JsonValue::Object(map)) => map.into_iter().collect(),
        Ok(_) => {
            (log)("plugin kv load failed: file is not a JSON object");
            BTreeMap::new()
        }
        Err(error) => {
            (log)(&format!("plugin kv load failed: {error}"));
            BTreeMap::new()
        }
    }
}

fn write_map(path: &Path, map: &BTreeMap<String, JsonValue>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let object: Map<String, JsonValue> = map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let text =
        serde_json::to_string_pretty(&JsonValue::Object(object)).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    {
        let mut file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        file.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store(tag: &str) -> Arc<KvStore> {
        let dir = std::env::temp_dir().join(format!("sttpipe-kv-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log: LogFn = Arc::new(|_| {});
        KvStore::new(dir.join("kv.json"), log)
    }

    #[test]
    fn private_and_shared_namespaces_round_trip() {
        let store = store("roundtrip");
        store.set("alpha", "plugin.alpha.count", json!(3)).unwrap();
        store.set("alpha", "shared.greeting", json!("hi")).unwrap();
        assert_eq!(
            store.get("alpha", "plugin.alpha.count").unwrap(),
            Some(json!(3))
        );
        assert_eq!(
            store.get("alpha", "shared.greeting").unwrap(),
            Some(json!("hi"))
        );
        assert!(store.delete("alpha", "plugin.alpha.count").unwrap());
        assert_eq!(store.get("alpha", "plugin.alpha.count").unwrap(), None);
    }

    #[test]
    fn other_plugins_private_keys_are_rejected() {
        let store = store("namespaces");
        let err = store
            .set("alpha", "plugin.beta.secret", json!(1))
            .unwrap_err();
        assert!(err.contains("plugin.alpha"), "{err}");
        assert!(store.get("alpha", "shared").is_err());
    }

    #[test]
    fn list_filters_by_prefix() {
        let store = store("list");
        store.set("alpha", "shared.a", json!(1)).unwrap();
        store.set("alpha", "shared.b", json!(2)).unwrap();
        store.set("alpha", "plugin.alpha.c", json!(3)).unwrap();
        let shared = store.list("alpha", "shared").unwrap();
        assert_eq!(shared.len(), 2);
        assert!(shared.contains_key("shared.a"));
        assert!(store
            .list("alpha", "plugin.alpha")
            .unwrap()
            .contains_key("plugin.alpha.c"));
        assert!(store.list("alpha", "plugin.beta").is_err());
    }

    #[test]
    fn list_does_not_match_prefix_colliding_plugins() {
        let store = store("collision");
        store.set("alpha", "plugin.alpha.x", json!(1)).unwrap();
        store.set("alpha2", "plugin.alpha2.y", json!(2)).unwrap();
        let own = store.list("alpha", "plugin.alpha").unwrap();
        assert_eq!(own.len(), 1);
        assert!(own.contains_key("plugin.alpha.x"));
    }

    #[test]
    fn values_persist_across_reload() {
        let dir = std::env::temp_dir().join(format!("sttpipe-kv-{}-persist", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("kv.json");
        let log: LogFn = Arc::new(|_| {});
        {
            let store = KvStore::new(path.clone(), log.clone());
            store
                .set("alpha", "shared.persisted", json!({"n": 1}))
                .unwrap();
            // Dropping the store flushes the final state and joins the saver.
        }
        let reloaded = KvStore::new(path, log);
        assert_eq!(
            reloaded.get("alpha", "shared.persisted").unwrap(),
            Some(json!({"n": 1}))
        );
    }
}
