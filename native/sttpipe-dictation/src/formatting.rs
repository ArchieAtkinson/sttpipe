pub use crate::tag::Tag;

use std::sync::Arc;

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
    fn plain_formatter_trims() {
        let plain = PlainFormatter;
        assert_eq!(
            plain.format("prose", "  Hello there.  ", false).unwrap(),
            "Hello there."
        );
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
