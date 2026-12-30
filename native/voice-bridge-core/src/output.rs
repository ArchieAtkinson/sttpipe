use crate::formatting::{IncrementalFormatter, Tag};
use std::fmt;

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

pub struct SegmentOutput {
    tag: Tag,
    formatter: IncrementalFormatter,
    raw: String,
    raw_len_chars: usize,
    emitted: String,
    origin: Vec<usize>,
    closed: bool,
}

impl SegmentOutput {
    pub fn new(tag: Tag) -> Self {
        Self {
            tag,
            formatter: IncrementalFormatter::new(tag),
            raw: String::new(),
            raw_len_chars: 0,
            emitted: String::new(),
            origin: Vec::new(),
            closed: false,
        }
    }

    pub fn raw(&self) -> &str {
        &self.raw
    }

    pub fn emitted(&self) -> &str {
        &self.emitted
    }

    pub fn content(&self) -> bool {
        self.formatter.content()
    }

    pub fn closed(&self) -> bool {
        self.closed
    }

    pub fn feed(&mut self, raw_delta: &str) -> String {
        if self.closed {
            panic!("incremental formatter already finished");
        }
        let mut out = String::new();
        for ch in raw_delta.chars() {
            let raw_index = self.raw_len_chars;
            self.raw.push(ch);
            self.raw_len_chars += 1;
            let produced = self.formatter.feed(&ch.to_string());
            let produced_chars = produced.chars().count();
            self.origin
                .extend(std::iter::repeat(raw_index).take(produced_chars));
            self.emitted.push_str(&produced);
            out.push_str(&produced);
        }
        out
    }

    pub fn finish(&mut self) -> String {
        let produced = self.formatter.finish();
        self.closed = true;
        if !produced.is_empty() {
            let last_index = if self.raw_len_chars == 0 {
                0
            } else {
                self.raw_len_chars - 1
            };
            let produced_chars = produced.chars().count();
            self.origin
                .extend(std::iter::repeat(last_index).take(produced_chars));
            self.emitted.push_str(&produced);
        }
        produced
    }

    pub fn discard_pending_whitespace(&mut self) {
        self.formatter.discard_pending_whitespace();
        self.raw = self.raw.trim_end().to_string();
        self.raw_len_chars = self.raw.chars().count();
    }

    pub fn remove(&mut self, count: usize) -> Result<(usize, String), OutputError> {
        if self.closed {
            return Err(OutputError("cannot modify closed output".to_string()));
        }
        let emitted_len = self.emitted.chars().count();
        if count > emitted_len {
            return Err(OutputError("remove count out of range".to_string()));
        }
        if count == 0 {
            return Ok((0, String::new()));
        }
        let cut = emitted_len - count;
        let keep_raw = if cut == 0 {
            String::new()
        } else {
            take_chars(&self.raw, self.origin[cut])
        };
        let mut new_formatter = IncrementalFormatter::new(self.tag);
        let mut new_emitted = String::new();
        let mut new_origin = Vec::new();
        for (raw_index, ch) in keep_raw.chars().enumerate() {
            let produced = new_formatter.feed(&ch.to_string());
            let produced_chars = produced.chars().count();
            new_origin.extend(std::iter::repeat(raw_index).take(produced_chars));
            new_emitted.push_str(&produced);
        }
        let old_emitted = self.emitted.clone();
        let common = old_emitted
            .chars()
            .zip(new_emitted.chars())
            .take_while(|(old_char, new_char)| old_char == new_char)
            .count();
        let delete_count = old_emitted.chars().count() - common;
        let retype = skip_chars(&new_emitted, common);
        self.formatter = new_formatter;
        self.raw = keep_raw.clone();
        self.raw_len_chars = keep_raw.chars().count();
        self.emitted = new_emitted;
        self.origin = new_origin;
        Ok((delete_count, retype))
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
    use crate::formatting::Tag;

    fn common_prefix(a: &str, b: &str) -> usize {
        a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count()
    }

    #[test]
    fn feed_finish_match_formatter() {
        let mut out = SegmentOutput::new(Tag::Thought);
        let chunks = [out.feed("hel"), out.feed("lo "), out.finish()];
        assert_eq!(chunks.concat(), "*hello*");
        assert_eq!(out.emitted(), "*hello*");
        assert!(out.content());
    }

    #[test]
    fn remove_retypes_only_needed_suffix() {
        let mut out = SegmentOutput::new(Tag::Thought);
        assert_eq!(out.feed("hello"), "*hello");
        assert_eq!(out.remove(2).unwrap(), (2, String::new()));
        assert_eq!(out.emitted(), "*hel");
        assert_eq!(out.feed("p"), "p");
        assert_eq!(out.emitted(), "*help");

        let mut out = SegmentOutput::new(Tag::Thought);
        out.feed("hello *x*");
        let old = out.emitted().to_string();
        let (delete, retype) = out.remove(2).unwrap();
        let new = out.emitted();
        let kept: String = old.chars().take(old.chars().count() - delete).collect();
        assert_eq!(format!("{}{}", kept, retype), new);
        assert_eq!(delete, old.chars().count() - common_prefix(&old, new));
    }

    #[test]
    fn remove_through_escaped_thought_content() {
        let mut out = SegmentOutput::new(Tag::Thought);
        assert_eq!(out.feed("a*b"), "*a\\*b");
        assert_eq!(out.remove(1).unwrap(), (1, String::new()));
        assert_eq!(out.emitted(), "*a\\*");
        assert_eq!(out.finish(), "*");
    }

    #[test]
    fn replace_trailing_text() {
        let mut out = SegmentOutput::new(Tag::Prose);
        out.feed("hello");
        assert_eq!(out.replace(2, "XY").unwrap(), (2, "XY".to_string()));
        assert_eq!(out.emitted(), "helXY");
    }

    #[test]
    fn remove_entire_output() {
        let mut out = SegmentOutput::new(Tag::Prose);
        out.feed("hi");
        assert_eq!(out.remove(2).unwrap(), (2, String::new()));
        assert_eq!(out.emitted(), "");
        assert!(!out.content());
    }

    #[test]
    fn remove_out_of_range_and_closed() {
        let mut out = SegmentOutput::new(Tag::Prose);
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
        let mut out = SegmentOutput::new(Tag::Comment);
        assert_eq!(out.feed("a--b"), "<!-- a- -b");
        assert_eq!(out.remove(1).unwrap(), (1, String::new()));
        assert_eq!(out.emitted(), "<!-- a- -");
        let mut fresh = crate::formatting::IncrementalFormatter::new(Tag::Comment);
        let raw = out.raw().to_string();
        let mut fresh_out = String::new();
        for ch in raw.chars() {
            fresh_out.push_str(&fresh.feed(&ch.to_string()));
        }
        assert_eq!(fresh_out, out.emitted());
        assert_eq!(out.finish(), " -->");
        assert_eq!(out.emitted(), "<!-- a- - -->");
        assert_eq!(fresh.finish(), " -->");
    }

    #[test]
    fn comment_double_dash_replace_and_finish() {
        let mut out = SegmentOutput::new(Tag::Comment);
        assert_eq!(out.feed("a--b"), "<!-- a- -b");
        assert_eq!(out.replace(1, "c").unwrap(), (1, "c".to_string()));
        assert_eq!(out.emitted(), "<!-- a- -c");
        assert_eq!(out.finish(), " -->");
        assert_eq!(out.emitted(), "<!-- a- -c -->");
    }

    #[test]
    fn discard_pending_whitespace_trims_raw() {
        let mut out = SegmentOutput::new(Tag::Prose);
        assert_eq!(out.feed("Hello "), "Hello");
        out.discard_pending_whitespace();
        assert_eq!(out.raw(), "Hello");
    }

    #[test]
    fn discard_pending_whitespace_trims_raw_for_later_remove() {
        let mut out = SegmentOutput::new(Tag::Prose);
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
        let mut out = SegmentOutput::new(Tag::Prose);
        assert_eq!(out.feed("Hello "), "Hello");
        out.discard_pending_whitespace();
        assert_eq!(out.feed(". "), ".");
        assert_eq!(out.emitted(), "Hello.");
        assert_eq!(out.replace(1, "!").unwrap(), (1, "!".to_string()));
        assert_eq!(out.emitted(), "Hello!");
        assert_eq!(out.raw(), "Hello!");
        assert_eq!(out.finish(), "");
    }

    #[test]
    fn remove_and_replace_respect_unicode_origin() {
        let mut out = SegmentOutput::new(Tag::Prose);
        assert_eq!(out.feed("héllo🌍"), "héllo🌍");
        assert_eq!(out.remove(1).unwrap(), (1, String::new()));
        assert_eq!(out.emitted(), "héllo");
        assert_eq!(out.feed("✓"), "✓");
        assert_eq!(out.emitted(), "héllo✓");

        let mut out = SegmentOutput::new(Tag::Prose);
        out.feed("héllo");
        assert_eq!(out.replace(1, "🌍").unwrap(), (1, "🌍".to_string()));
        assert_eq!(out.emitted(), "héll🌍");
    }
}
