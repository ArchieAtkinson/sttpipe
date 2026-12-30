use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tag {
    Prose,
    Comment,
    Thought,
}

impl Tag {
    pub fn parse(s: &str) -> Option<Tag> {
        match s {
            "prose" => Some(Tag::Prose),
            "comment" => Some(Tag::Comment),
            "thought" => Some(Tag::Thought),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Tag::Prose => "prose",
            Tag::Comment => "comment",
            Tag::Thought => "thought",
        }
    }

    fn open(&self) -> &'static str {
        match self {
            Tag::Prose => "",
            Tag::Thought => "*",
            Tag::Comment => "<!-- ",
        }
    }

    fn close(&self) -> &'static str {
        match self {
            Tag::Prose => "",
            Tag::Thought => "*",
            Tag::Comment => " -->",
        }
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn format_block(text: &str, tag: Tag) -> String {
    let body = text.trim();
    if body.is_empty() {
        return String::new();
    }
    match tag {
        Tag::Prose => body.to_string(),
        Tag::Thought => format!("*{}*", body.replace('*', "\\*")),
        Tag::Comment => format!("<!-- {} -->", body.replace("--", "- -")),
    }
}

pub fn format_chunk(text: &str, tag: Tag, paragraph_end: bool) -> String {
    let block = format_block(text, tag);
    if block.is_empty() {
        return String::new();
    }
    let separator = if paragraph_end { "\n\n" } else { " " };
    block + separator
}

/// Formats a growing, append-only text prefix so it can be typed live.
///
/// `feed` returns only text that is stable once more input arrives. Leading
/// and trailing whitespace is held back, and comment `-` characters are
/// held until the next character shows whether they begin `--`. Call
/// `finish` at the segment boundary to flush held text and close the tag
/// wrapper. The concatenation of every `feed` result and `finish` equals
/// `format_block(full_text, tag)`.
pub struct IncrementalFormatter {
    tag: Tag,
    has_content: bool,
    pending_ws: String,
    pending_dash: bool,
    done: bool,
}

impl IncrementalFormatter {
    pub fn new(tag: Tag) -> Self {
        Self {
            tag,
            has_content: false,
            pending_ws: String::new(),
            pending_dash: false,
            done: false,
        }
    }

    fn body_char(&mut self, ch: char, out: &mut String) {
        match self.tag {
            Tag::Thought => {
                if ch == '*' {
                    out.push_str("\\*");
                } else {
                    out.push(ch);
                }
            }
            Tag::Comment => {
                if self.pending_dash {
                    self.pending_dash = false;
                    if ch == '-' {
                        out.push_str("- -");
                    } else {
                        out.push('-');
                        out.push(ch);
                    }
                } else if ch == '-' {
                    self.pending_dash = true;
                } else {
                    out.push(ch);
                }
            }
            Tag::Prose => out.push(ch),
        }
    }

    pub fn feed(&mut self, delta: &str) -> String {
        if self.done {
            panic!("incremental formatter already finished");
        }
        let mut out = String::new();
        for ch in delta.chars() {
            if !self.has_content {
                if ch.is_whitespace() {
                    continue;
                }
                out.push_str(self.tag.open());
                self.body_char(ch, &mut out);
                self.has_content = true;
                continue;
            }
            if ch.is_whitespace() {
                if self.pending_dash {
                    out.push('-');
                    self.pending_dash = false;
                }
                self.pending_ws.push(ch);
                continue;
            }
            if !self.pending_ws.is_empty() {
                out.push_str(&self.pending_ws);
                self.pending_ws.clear();
            }
            self.body_char(ch, &mut out);
        }
        out
    }

    /// Drop held trailing whitespace before feeding a final suffix.
    pub fn discard_pending_whitespace(&mut self) {
        self.pending_ws.clear();
    }

    pub fn finish(&mut self) -> String {
        if self.done {
            return String::new();
        }
        self.done = true;
        self.pending_ws.clear();
        if !self.has_content {
            self.pending_dash = false;
            return String::new();
        }
        let mut out = String::new();
        if self.pending_dash {
            out.push('-');
            self.pending_dash = false;
        }
        out.push_str(self.tag.close());
        out
    }

    pub fn content(&self) -> bool {
        self.has_content
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_block_prose_thought_comment() {
        assert_eq!(format_block("x", Tag::Prose), "x");
        assert_eq!(
            format_chunk("  Hello there.  ", Tag::Prose, false),
            "Hello there. "
        );
        assert_eq!(
            format_chunk("Hello there.", Tag::Prose, true),
            "Hello there.\n\n"
        );
        assert_eq!(
            format_chunk("maybe *this* works", Tag::Thought, false),
            r"*maybe \*this\* works* "
        );
        assert_eq!(
            format_chunk("a thought", Tag::Thought, true),
            "*a thought*\n\n"
        );
        assert_eq!(
            format_chunk("check -- this", Tag::Comment, false),
            "<!-- check - - this --> "
        );
        assert_eq!(
            format_chunk("check this", Tag::Comment, true),
            "<!-- check this -->\n\n"
        );
    }

    #[test]
    fn empty_body_is_empty() {
        assert_eq!(format_chunk("   ", Tag::Prose, false), "");
        assert_eq!(format_chunk("", Tag::Thought, true), "");
        assert_eq!(format_block(" \n\t ", Tag::Comment), "");
    }

    #[test]
    fn format_chunk_separators() {
        assert_eq!(format_chunk("a", Tag::Prose, false), "a ");
        assert_eq!(format_chunk("a", Tag::Prose, true), "a\n\n");
        assert_eq!(format_chunk("  ", Tag::Prose, true), "");
    }

    #[test]
    fn tag_parse_and_display_round_trip() {
        assert_eq!(Tag::parse("prose"), Some(Tag::Prose));
        assert_eq!(Tag::parse("comment"), Some(Tag::Comment));
        assert_eq!(Tag::parse("thought"), Some(Tag::Thought));
        assert_eq!(Tag::parse("aside"), None);
        assert_eq!(Tag::Prose.as_str(), "prose");
        assert_eq!(Tag::Comment.as_str(), "comment");
        assert_eq!(Tag::Thought.as_str(), "thought");
        assert_eq!(Tag::Prose.to_string(), "prose");
        assert_eq!(Tag::Comment.to_string(), "comment");
        assert_eq!(Tag::Thought.to_string(), "thought");
    }

    const TAGS: [Tag; 3] = [Tag::Prose, Tag::Comment, Tag::Thought];

    fn check_incremental(text: &str, tag: Tag) {
        let expected = format_block(text, tag);
        let chars: Vec<char> = text.chars().collect();
        for split in 0..=chars.len() {
            let prefix: String = chars[..split].iter().collect();
            let suffix: String = chars[split..].iter().collect();
            let mut formatter = IncrementalFormatter::new(tag);
            let mut out = String::new();
            out.push_str(&formatter.feed(&prefix));
            out.push_str(&formatter.feed(&suffix));
            out.push_str(&formatter.finish());
            assert_eq!(out, expected, "tag={:?} text={:?} split={}", tag, text, split);
        }
        let mut formatter = IncrementalFormatter::new(tag);
        let mut out = String::new();
        for ch in chars {
            out.push_str(&formatter.feed(&ch.to_string()));
        }
        out.push_str(&formatter.finish());
        assert_eq!(out, expected, "tag={:?} text={:?} char-by-char", tag, text);
    }

    #[test]
    fn incremental_matches_block_for_every_split() {
        let inputs = [
            "",
            "   ",
            "  Hello there.  ",
            "check -- this -- please",
            "---",
            "-a--b---c-",
            "maybe *this* works",
            "a * b ** c",
            "line one\nline two  ",
            "a -- b",
            "*x*",
            "  hello   world  ",
            "héllo 🌍",
            "\u{00a0}hello\u{00a0}",
        ];
        for tag in TAGS {
            for text in inputs {
                check_incremental(text, tag);
            }
        }
    }

    #[test]
    fn comment_dash_released_only_when_resolved() {
        let mut formatter = IncrementalFormatter::new(Tag::Comment);
        assert_eq!(formatter.feed("a-"), "<!-- a");
        assert_eq!(formatter.feed("-"), "- -");
        assert_eq!(formatter.feed("b-"), "b");
        assert_eq!(formatter.finish(), "- -->");
        assert_eq!(
            ["<!-- a", "- -", "b", "- -->"].concat(),
            format_block("a--b-", Tag::Comment)
        );
    }

    #[test]
    fn finish_twice_returns_empty() {
        let mut formatter = IncrementalFormatter::new(Tag::Thought);
        assert!(!formatter.content());
        assert_eq!(formatter.feed("hello"), "*hello");
        assert!(formatter.content());
        assert_eq!(formatter.finish(), "*");
        assert_eq!(formatter.finish(), "");
    }

    #[test]
    fn discard_pending_whitespace_drops_held_whitespace() {
        let mut formatter = IncrementalFormatter::new(Tag::Prose);
        assert_eq!(formatter.feed("hi   "), "hi");
        formatter.discard_pending_whitespace();
        assert_eq!(formatter.feed("there"), "there");
        assert_eq!(formatter.finish(), "");
    }

    #[test]
    #[should_panic]
    fn feed_after_finish_panics() {
        let mut formatter = IncrementalFormatter::new(Tag::Prose);
        formatter.finish();
        formatter.feed("x");
    }
}
