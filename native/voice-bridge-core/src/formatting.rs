use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Arc;

/// Opaque tag name attached to tokens and segments. The core only defaults it
/// to "prose" and otherwise treats it as a string.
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

/// Pure segment formatter. Returns `None` to let the next formatter (or the
/// plain fallback) handle the tag. `final_` is true once the segment ends.
pub trait Formatter: Send + Sync {
    fn format(&self, tag: &str, raw: &str, final_: bool) -> Option<String>;
}

/// Core default: plain text with leading whitespace skipped and trailing
/// whitespace held back until more content arrives or the segment ends.
#[derive(Debug, Default)]
pub struct PlainFormatter;

impl Formatter for PlainFormatter {
    fn format(&self, _tag: &str, raw: &str, _final_: bool) -> Option<String> {
        Some(raw.trim().to_string())
    }
}

/// Ordered formatter plugins with the plain formatter as fallback.
pub struct FormatterChain {
    formatters: Vec<Arc<dyn Formatter>>,
    fallback: PlainFormatter,
}

impl FormatterChain {
    pub fn new(formatters: Vec<Arc<dyn Formatter>>) -> Self {
        Self {
            formatters,
            fallback: PlainFormatter,
        }
    }

    pub fn plain() -> Self {
        Self::new(Vec::new())
    }
}

impl Formatter for FormatterChain {
    fn format(&self, tag: &str, raw: &str, final_: bool) -> Option<String> {
        for formatter in &self.formatters {
            if let Some(text) = formatter.format(tag, raw, final_) {
                return Some(text);
            }
        }
        self.fallback.format(tag, raw, final_)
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

    #[test]
    fn plain_formatter_trims() {
        let plain = PlainFormatter;
        assert_eq!(plain.format("prose", "  Hello there.  ", false).unwrap(), "Hello there.");
        assert_eq!(plain.format("prose", "   ", true).unwrap(), "");
        assert_eq!(plain.format("unknown", "x", false).unwrap(), "x");
    }

    struct Wrapper;
    impl Formatter for Wrapper {
        fn format(&self, tag: &str, raw: &str, final_: bool) -> Option<String> {
            if tag != "thought" {
                return None;
            }
            let body = raw.trim();
            if body.is_empty() {
                return Some(String::new());
            }
            let escaped = body.replace('*', "\\*");
            if final_ {
                Some(format!("*{escaped}*"))
            } else {
                Some(format!("*{escaped}"))
            }
        }
    }

    #[test]
    fn chain_falls_through_to_plain() {
        let chain = FormatterChain::new(vec![Arc::new(Wrapper)]);
        assert_eq!(chain.format("thought", "hi", true).unwrap(), "*hi*");
        assert_eq!(chain.format("prose", " hi ", false).unwrap(), "hi");
    }
}
