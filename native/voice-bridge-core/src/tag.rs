use serde::{Deserialize, Serialize};
use std::fmt;

/// Opaque tag name attached to tokens and segments. Temporarily kept in the
/// core during the crate split; toolkit re-exports it and Task 3 removes it
/// from core along with the remaining dictation types.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Tag(String);

impl Tag {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    pub fn prose() -> Self {
        Self("prose".to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for Tag {
    fn default() -> Self {
        Self::prose()
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_is_transparent_string() {
        let tag = Tag::new("thought");
        assert_eq!(tag.as_str(), "thought");
        assert_eq!(Tag::prose().as_str(), "prose");
        assert_eq!(serde_json::to_value(&tag).unwrap(), serde_json::json!("thought"));
        let parsed: Tag = serde_json::from_value(serde_json::json!("note")).unwrap();
        assert_eq!(parsed.as_str(), "note");
    }
}
