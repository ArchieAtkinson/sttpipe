use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Environment variables used by config loading, abstracted for tests.
#[derive(Debug, Clone, Default)]
pub struct Env {
    vars: BTreeMap<String, String>,
}

impl Env {
    pub fn from_process() -> Self {
        Self {
            vars: std::env::vars().collect(),
        }
    }

    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        Self {
            vars: pairs
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.vars.get(key).map(String::as_str)
    }

    pub fn home(&self) -> PathBuf {
        match self.get("HOME") {
            Some(home) => PathBuf::from(home),
            None => PathBuf::from(std::env::var("HOME").unwrap_or_default()),
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn xdg_dir(env: &Env, key: &str, fallback: PathBuf) -> PathBuf {
    match env.get(key).filter(|value| !value.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => fallback,
    }
}

pub(super) fn expand_tilde(value: &str, home: &Path) -> PathBuf {
    if value == "~" {
        home.to_path_buf()
    } else if let Some(rest) = value.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(value)
    }
}

#[cfg(target_os = "macos")]
pub fn state_dir(env: &Env) -> PathBuf {
    let home = env.home();
    home.join("Library")
        .join("Application Support")
        .join("sttpipe")
}

#[cfg(not(target_os = "macos"))]
pub fn state_dir(env: &Env) -> PathBuf {
    let home = env.home();
    let state_home = xdg_dir(env, "XDG_STATE_HOME", home.join(".local").join("state"));
    state_home.join("sttpipe")
}
