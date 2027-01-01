use crate::formatting::{Formatter, PlainFormatter, Tag};
use std::fmt;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputError(pub String);

impl fmt::Display for OutputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for OutputError {}

fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn skip_chars(s: &str, n: usize) -> String {
    s.chars().skip(n).collect()
}

fn common_prefix_chars(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count()
}

pub struct SegmentOutput {
    tag: Option<Tag>,
    formatter: Arc<dyn Formatter>,
    raw: String,
    emitted: String,
    closed: bool,
    degraded: bool,
    degraded_pending: String,
}

impl SegmentOutput {
    pub fn new(tag: Option<Tag>, formatter: Arc<dyn Formatter>) -> Self {
        Self {
            tag,
            formatter,
            raw: String::new(),
            emitted: String::new(),
            closed: false,
            degraded: false,
            degraded_pending: String::new(),
        }
    }

    /// Relabels the segment before any text has been formatted.
    pub fn set_tag(&mut self, tag: Option<Tag>) {
        self.tag = tag;
    }

    pub fn raw(&self) -> &str {
        &self.raw
    }

    pub fn emitted(&self) -> &str {
        &self.emitted
    }

    pub fn content(&self) -> bool {
        !self.raw.trim().is_empty()
    }

    pub fn closed(&self) -> bool {
        self.closed
    }

    fn format_text(&self, raw: &str, final_: bool) -> String {
        let tag = self.tag.as_ref().map(Tag::as_str).unwrap_or("");
        self.formatter
            .format(tag, raw, final_)
            .unwrap_or_else(|| {
                PlainFormatter
                    .format(tag, raw, final_)
                    .unwrap_or_default()
            })
    }

    fn format_raw(&self, final_: bool) -> String {
        self.format_text(&self.raw, final_)
    }

    /// Diff a newly formatted string against the old emitted text. Returns the
    /// number of chars to delete from the tail and the text to append.
    fn apply_formatted(&mut self, formatted: String) -> (usize, String) {
        let old_len = self.emitted.chars().count();
        let common = common_prefix_chars(&self.emitted, &formatted);
        let delete_count = old_len.saturating_sub(common);
        let appended = skip_chars(&formatted, common);
        self.emitted = formatted;
        (delete_count, appended)
    }

    fn append_degraded(&mut self, raw_delta: &str) -> String {
        self.degraded_pending.push_str(raw_delta);
        let trimmed_len = self.degraded_pending.trim_end().len();
        if trimmed_len == 0 {
            return String::new();
        }
        let emit = self.degraded_pending[..trimmed_len].to_string();
        self.degraded_pending = self.degraded_pending[trimmed_len..].to_string();
        self.emitted.push_str(&emit);
        emit
    }

    pub fn feed(&mut self, raw_delta: &str) -> String {
        if self.closed {
            panic!("incremental formatter already finished");
        }
        self.raw.push_str(raw_delta);
        if self.degraded {
            return self.append_degraded(raw_delta);
        }
        let formatted = self.format_raw(false);
        let old_len = self.emitted.chars().count();
        let common = common_prefix_chars(&self.emitted, &formatted);
        if common < old_len {
            // The formatter stopped extending what is already typed. Never
            // delete earlier output; continue with plain raw deltas instead.
            self.degraded = true;
            return self.append_degraded(raw_delta);
        }
        let appended = skip_chars(&formatted, common);
        self.emitted = formatted;
        appended
    }

    pub fn finish(&mut self) -> String {
        self.closed = true;
        if self.degraded {
            self.degraded_pending.clear();
            return String::new();
        }
        let formatted = self.format_raw(true);
        let old_len = self.emitted.chars().count();
        let common = common_prefix_chars(&self.emitted, &formatted);
        if common < old_len {
            self.degraded = true;
            self.degraded_pending.clear();
            return String::new();
        }
        let appended = skip_chars(&formatted, common);
        self.emitted = formatted;
        appended
    }

    /// Replaces the raw segment text and resets incremental formatter state.
    /// Used by draft editing (deleting text from the open segment) and by the
    /// draft final-pass replacement.
    pub fn set_raw_for_draft(&mut self, raw: &str) {
        self.raw = raw.to_string();
        self.degraded = false;
        self.degraded_pending.clear();
        self.emitted = self.format_raw(false);
    }

    pub fn discard_pending_whitespace(&mut self) {
        self.raw = self.raw.trim_end().to_string();
        if self.degraded {
            self.degraded_pending.clear();
            return;
        }
        let formatted = self.format_raw(false);
        let old_len = self.emitted.chars().count();
        if common_prefix_chars(&self.emitted, &formatted) < old_len {
            self.degraded = true;
            return;
        }
        self.emitted = formatted;
    }

    pub fn remove(&mut self, count: usize) -> Result<(usize, String), OutputError> {
        if self.closed {
            return Err(OutputError("cannot modify closed output".to_string()));
        }
        if self.degraded {
            return Err(OutputError(
                "cannot modify output after formatter fell back".to_string(),
            ));
        }
        let emitted_len = self.emitted.chars().count();
        if count > emitted_len {
            return Err(OutputError("remove count out of range".to_string()));
        }
        if count == 0 {
            return Ok((0, String::new()));
        }
        let target = take_chars(&self.emitted, emitted_len - count);
        let raw_chars: Vec<char> = self.raw.chars().collect();
        let mut chosen: Option<String> = None;
        for k in (0..=raw_chars.len()).rev() {
            let prefix: String = raw_chars[..k].iter().collect();
            let formatted = self.format_text(&prefix, false);
            if formatted == target {
                chosen = Some(prefix);
                break;
            }
            if chosen.is_none() && target.starts_with(&formatted) {
                chosen = Some(prefix);
            }
        }
        self.raw = chosen.unwrap_or_default();
        let formatted = self.format_raw(false);
        Ok(self.apply_formatted(formatted))
    }

    pub fn replace(
        &mut self,
        count: usize,
        raw_delta: &str,
    ) -> Result<(usize, String), OutputError> {
        if self.closed {
            return Err(OutputError("cannot modify closed output".to_string()));
        }
        let (delete_count, retype) = self.remove(count)?;
        let appended = self.feed(raw_delta);
        Ok((delete_count, format!("{retype}{appended}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formatting::{Formatter, PlainFormatter, Tag};

    struct TestMarkdown;
    impl Formatter for TestMarkdown {
        fn format(&self, tag: &str, raw: &str, final_: bool) -> Option<String> {
            let body = raw.trim();
            match tag {
                "thought" => {
                    if body.is_empty() {
                        return Some(String::new());
                    }
                    let escaped = body.replace('*', "\\*");
                    Some(if final_ {
                        format!("*{escaped}*")
                    } else {
                        format!("*{escaped}")
                    })
                }
                "comment" => {
                    if body.is_empty() {
                        return Some(String::new());
                    }
                    let mut body = body.to_string();
                    if !final_ {
                        let trailing_dashes = body.chars().rev().take_while(|c| *c == '-').count();
                        if trailing_dashes % 2 == 1 {
                            body.pop();
                        }
                    }
                    let escaped = body.replace("--", "- -");
                    Some(if final_ {
                        format!("<!-- {escaped} -->")
                    } else {
                        format!("<!-- {escaped}")
                    })
                }
                _ => None,
            }
        }
    }

    fn seg(tag: &str) -> SegmentOutput {
        SegmentOutput::new(Some(Tag::new(tag)), Arc::new(TestMarkdown))
    }

    fn plain() -> SegmentOutput {
        SegmentOutput::new(Some(Tag::prose()), Arc::new(PlainFormatter))
    }

    #[test]
    fn feed_finish_match_formatter() {
        let mut out = seg("thought");
        let chunks = [out.feed("hel"), out.feed("lo "), out.finish()];
        assert_eq!(chunks.concat(), "*hello*");
        assert_eq!(out.emitted(), "*hello*");
        assert!(out.content());
    }

    #[test]
    fn remove_retypes_only_needed_suffix() {
        let mut out = seg("thought");
        assert_eq!(out.feed("hello"), "*hello");
        assert_eq!(out.remove(2).unwrap(), (2, String::new()));
        assert_eq!(out.emitted(), "*hel");
        assert_eq!(out.feed("p"), "p");
        assert_eq!(out.emitted(), "*help");

        let mut out = seg("thought");
        out.feed("hello *x*");
        let old = out.emitted().to_string();
        let (delete, retype) = out.remove(2).unwrap();
        let new = out.emitted();
        let kept: String = old.chars().take(old.chars().count() - delete).collect();
        assert_eq!(format!("{}{}", kept, retype), new);
        assert_eq!(delete, old.chars().count() - common_prefix_chars(&old, new));
    }

    #[test]
    fn remove_through_escaped_thought() {
        let mut out = seg("thought");
        assert_eq!(out.feed("a*b"), "*a\\*b");
        assert_eq!(out.remove(1).unwrap(), (1, String::new()));
        assert_eq!(out.emitted(), "*a\\*");
        assert_eq!(out.finish(), "*");
    }

    #[test]
    fn replace_trailing_text() {
        let mut out = plain();
        out.feed("hello");
        assert_eq!(out.replace(2, "XY").unwrap(), (2, "XY".to_string()));
        assert_eq!(out.emitted(), "helXY");
    }

    #[test]
    fn remove_entire_output() {
        let mut out = plain();
        out.feed("hi");
        assert_eq!(out.remove(2).unwrap(), (2, String::new()));
        assert_eq!(out.emitted(), "");
        assert!(!out.content());
    }

    #[test]
    fn remove_out_of_range_and_closed() {
        let mut out = plain();
        out.feed("hi");
        assert_eq!(
            out.remove(3).unwrap_err().to_string(),
            "remove count out of range"
        );
        out.finish();
        assert_eq!(
            out.remove(1).unwrap_err().to_string(),
            "cannot modify closed output"
        );
        assert_eq!(
            out.replace(1, "x").unwrap_err().to_string(),
            "cannot modify closed output"
        );
    }

    #[test]
    fn comment_double_dash_remove() {
        let mut out = seg("comment");
        assert_eq!(out.feed("a--b"), "<!-- a- -b");
        assert_eq!(out.remove(1).unwrap(), (1, String::new()));
        assert_eq!(out.emitted(), "<!-- a- -");
        assert_eq!(out.finish(), " -->");
        assert_eq!(out.emitted(), "<!-- a- - -->");
    }

    #[test]
    fn comment_double_dash_replace_and_finish() {
        let mut out = seg("comment");
        assert_eq!(out.feed("a--b"), "<!-- a- -b");
        assert_eq!(out.replace(1, "c").unwrap(), (1, "c".to_string()));
        assert_eq!(out.emitted(), "<!-- a- -c");
        assert_eq!(out.finish(), " -->");
        assert_eq!(out.emitted(), "<!-- a- -c -->");
    }

    #[test]
    fn discard_pending_whitespace_trims_raw() {
        let mut out = plain();
        assert_eq!(out.feed("Hello "), "Hello");
        out.discard_pending_whitespace();
        assert_eq!(out.raw(), "Hello");
    }

    #[test]
    fn discard_pending_whitespace_trims_raw_for_later_remove() {
        let mut out = plain();
        assert_eq!(out.feed("Hello "), "Hello");
        out.discard_pending_whitespace();
        assert_eq!(out.raw(), "Hello");
        assert_eq!(out.feed("."), ".");
        assert_eq!(out.emitted(), "Hello.");
        assert_eq!(out.raw(), "Hello.");
        assert_eq!(out.remove(1).unwrap(), (1, String::new()));
        assert_eq!(out.emitted(), "Hello");
        assert_eq!(out.finish(), "");
    }

    #[test]
    fn discard_pending_whitespace_trims_raw_for_later_replace() {
        let mut out = plain();
        assert_eq!(out.feed("Hello "), "Hello");
        out.discard_pending_whitespace();
        assert_eq!(out.feed(". "), ".");
        assert_eq!(out.emitted(), "Hello.");
        assert_eq!(out.replace(1, "!").unwrap(), (1, "!".to_string()));
        assert_eq!(out.emitted(), "Hello!");
        assert_eq!(out.raw(), "Hello!");
        assert_eq!(out.finish(), "");
    }

    struct ChangingFormatter;
    impl Formatter for ChangingFormatter {
        fn format(&self, _tag: &str, raw: &str, _final_: bool) -> Option<String> {
            let body = raw.trim();
            if body.is_empty() {
                return Some(String::new());
            }
            if body.len() < 3 {
                Some(format!("[{body}"))
            } else {
                Some(format!("<{body}"))
            }
        }
    }

    #[test]
    fn formatter_change_degrades_without_deleting_typed_text() {
        let mut out = SegmentOutput::new(Some(Tag::prose()), Arc::new(ChangingFormatter));
        let chunks = [out.feed("he"), out.feed("llo"), out.finish()];
        assert_eq!(chunks.concat(), "[hello");
        assert_eq!(out.emitted(), "[hello");
        assert!(out.remove(1).is_err());
    }

    #[test]
    fn remove_and_replace_respect_unicode_origin() {
        let mut out = plain();
        assert_eq!(out.feed("héllo🌍"), "héllo🌍");
        assert_eq!(out.remove(1).unwrap(), (1, String::new()));
        assert_eq!(out.emitted(), "héllo");
        assert_eq!(out.feed("✓"), "✓");
        assert_eq!(out.emitted(), "héllo✓");

        let mut out = plain();
        out.feed("héllo");
        assert_eq!(out.replace(1, "🌍").unwrap(), (1, "🌍".to_string()));
        assert_eq!(out.emitted(), "héll🌍");
    }
}
