use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use sttpipe_toolkit::config::{load_config, Config, Env};
use sttpipe_toolkit::plugin::host::LogFn;
use sttpipe_toolkit::plugin::loader::load_plugins;

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "sttpipe-defaults-{}-{}-{}",
        std::process::id(),
        tag,
        n
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn capture_logs() -> (LogFn, Arc<Mutex<Vec<String>>>) {
    let logs = Arc::new(Mutex::new(Vec::new()));
    let captured = logs.clone();
    let log: LogFn = Arc::new(move |line: &str| {
        captured.lock().unwrap().push(line.to_string());
    });
    (log, logs)
}

#[test]
fn default_plugin_list_loads_dictation_before_consumers_with_silence() {
    let root = temp_dir("load");
    let env = Env::from_pairs(&[
        ("HOME", &root.join("home").to_string_lossy()),
        ("XDG_RUNTIME_DIR", &root.join("run").to_string_lossy()),
        ("XDG_STATE_HOME", &root.join("state").to_string_lossy()),
        ("XDG_CACHE_HOME", &root.join("cache").to_string_lossy()),
    ]);
    let config = load_config(Some(&root.join("missing.toml")), &env).unwrap();
    assert_eq!(
        config.plugins,
        vec![
            "dictation".to_string(),
            "markdown".to_string(),
            "helix".to_string(),
            "hooks".to_string(),
            "cues".to_string(),
            "silence".to_string()
        ]
    );
    let view = config.config_view(&env);
    let (log, logs) = capture_logs();
    let loaded = load_plugins(&view, log).unwrap();
    let names: Vec<&str> = loaded.iter().map(|plugin| plugin.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "dictation",
            "markdown",
            "markdown",
            "helix",
            "hooks",
            "cues",
            "silence"
        ]
    );
    assert!(loaded[0]
        .commands
        .as_ref()
        .unwrap()
        .contains(&"end-paragraph".to_string()));
    assert!(
        logs.lock().unwrap().is_empty(),
        "logs: {:?}",
        logs.lock().unwrap()
    );
}

#[test]
fn empty_plugin_list_loads_no_plugins() {
    let root = temp_dir("empty");
    let path = root.join("config.toml");
    fs::write(&path, "plugins = []\n").unwrap();
    let env = Env::from_pairs(&[
        ("HOME", &root.join("home").to_string_lossy()),
        ("XDG_RUNTIME_DIR", &root.join("run").to_string_lossy()),
    ]);
    let config: Config = load_config(Some(&path), &env).unwrap();
    assert!(config.plugins.is_empty());
    let (log, _) = capture_logs();
    let loaded = load_plugins(&config.config_view(&env), log).unwrap();
    assert!(loaded.is_empty());
}

#[test]
fn default_plugins_declare_the_expected_keybind_keys_without_collisions() {
    let root = temp_dir("keybinds");
    let env = Env::from_pairs(&[
        ("HOME", &root.join("home").to_string_lossy()),
        ("XDG_RUNTIME_DIR", &root.join("run").to_string_lossy()),
        ("XDG_STATE_HOME", &root.join("state").to_string_lossy()),
        ("XDG_CACHE_HOME", &root.join("cache").to_string_lossy()),
    ]);
    let config = load_config(Some(&root.join("missing.toml")), &env).unwrap();
    let (log, logs) = capture_logs();
    let loaded = load_plugins(&config.config_view(&env), log).unwrap();

    // A plugin with several roles is loaded once per role under the same name;
    // keep the first declaration per plugin (as collect_keybinds does).
    let mut keys: Vec<String> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for plugin in &loaded {
        if !seen.insert(plugin.name.as_str()) {
            continue;
        }
        if let Some(binds) = plugin.keybinds.as_ref() {
            keys.extend(binds.iter().map(|node| node.key.clone()));
        }
    }
    keys.sort();

    assert_eq!(
        keys,
        vec!["1", "2", "3", "b", "enter", "h", "j", "m", "n", "q", "s", "t"]
    );
    let unique: std::collections::BTreeSet<&String> = keys.iter().collect();
    assert_eq!(unique.len(), keys.len(), "duplicate keys: {keys:?}");
    assert!(
        logs.lock().unwrap().is_empty(),
        "logs: {:?}",
        logs.lock().unwrap()
    );
}
