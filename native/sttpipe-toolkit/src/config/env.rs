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

    pub fn new(vars: impl IntoIterator<Item = (String, String)>) -> Self {
        Self {
            vars: vars.into_iter().collect(),
        }
    }

    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        Self::new(
            pairs
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string())),
        )
    }

    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.vars.insert(key.into(), value.into());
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

pub fn state_dir(env: &Env) -> PathBuf {
    let home = env.home();
    let state_home = xdg_dir(env, "XDG_STATE_HOME", home.join(".local").join("state"));
    state_home.join("sttpipe")
}
