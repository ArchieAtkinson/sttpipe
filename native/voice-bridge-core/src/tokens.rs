use crate::formatting::Tag;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

impl Serialize for Tag {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Tag {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Tag::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("unknown tag: {s}")))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SttToken {
    pub text: String,
    pub t0_ms: Option<i64>,
    pub t1_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Token {
    pub text: String,
    pub segment: u64,
    pub tag: Tag,
    pub t0_sample: Option<i64>,
    pub t1_sample: Option<i64>,
}

pub fn split_delta(delta: &str) -> Vec<String> {
    let chars: Vec<char> = delta.chars().collect();
    let mut pieces = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let start = i;
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i < chars.len() {
            while i < chars.len() && !chars[i].is_whitespace() {
                i += 1;
            }
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
        }
        pieces.push(chars[start..i].iter().collect());
    }
    pieces
}

fn find_chars(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || from > haystack.len() || needle.len() > haystack.len() {
        return None;
    }
    for start in from..=haystack.len() - needle.len() {
        if haystack[start..start + needle.len()] == *needle {
            return Some(start);
        }
    }
    None
}

pub struct TokenBuilder {
    segment: u64,
    tag: Tag,
    start_sample: i64,
    cursor: usize,
    last_sample: i64,
}

impl TokenBuilder {
    pub fn new(segment: u64, tag: Tag, start_sample: i64) -> Self {
        Self {
            segment,
            tag,
            start_sample,
            cursor: 0,
            last_sample: start_sample,
        }
    }

    pub fn feed(
        &mut self,
        delta: &str,
        stt_tokens: &[SttToken],
        audio_end_sample: i64,
    ) -> Vec<Token> {
        let mut concat: Vec<char> = Vec::new();
        let mut rows: Vec<(usize, usize, &SttToken)> = Vec::new();
        for token in stt_tokens {
            let offset = concat.len();
            concat.extend(token.text.chars());
            rows.push((offset, concat.len(), token));
        }

        let mut result = Vec::new();
        for piece in split_delta(delta) {
            let needle: Vec<char> = piece.trim().chars().collect();
            let mut matched: Option<(usize, usize)> = None;
            if !needle.is_empty() {
                if let Some(index) = find_chars(&concat, &needle, self.cursor) {
                    let match_end = index + needle.len();
                    self.cursor = match_end;
                    matched = Some((index, match_end));
                }
            }

            let mut t0: Option<i64> = None;
            let mut t1: Option<i64> = None;
            if let Some((match_start, match_end)) = matched {
                let mut t0_values = Vec::new();
                let mut t1_values = Vec::new();
                for (row_start, row_end, token) in &rows {
                    if *row_end > match_start && *row_start < match_end {
                        if let Some(v) = token.t0_ms {
                            t0_values.push(v);
                        }
                        if let Some(v) = token.t1_ms {
                            t1_values.push(v);
                        }
                    }
                }
                if !t0_values.is_empty() && !t1_values.is_empty() {
                    let min_t0 = *t0_values.iter().min().unwrap();
                    let max_t1 = *t1_values.iter().max().unwrap();
                    t0 = Some(self.start_sample + min_t0 * 16);
                    t1 = Some(self.start_sample + max_t1 * 16);
                }
            }

            let (t0, t1) = if t0.is_some() && t1.is_some() {
                (t0, t1)
            } else {
                let start = self.last_sample;
                (Some(start), Some(start.max(audio_end_sample)))
            };
            self.last_sample = t1.unwrap();
            result.push(Token {
                text: piece,
                segment: self.segment,
                tag: self.tag,
                t0_sample: t0,
                t1_sample: t1,
            });
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formatting::Tag;

    fn stt(text: &str, t0: Option<i64>, t1: Option<i64>) -> SttToken {
        SttToken {
            text: text.to_string(),
            t0_ms: t0,
            t1_ms: t1,
        }
    }

    #[test]
    fn split_delta_keeps_whitespace() {
        assert_eq!(split_delta("Hello world"), vec!["Hello ", "world"]);
        assert_eq!(split_delta(" leading"), vec![" leading"]);
        assert_eq!(split_delta("  "), vec!["  "]);
    }

    #[test]
    fn token_times_use_stt_rows() {
        let mut builder = TokenBuilder::new(2, Tag::Thought, 16000);
        let tokens = builder.feed(
            "Hello world",
            &[stt("Hello", Some(0), Some(400)), stt("world", Some(400), Some(800))],
            30000,
        );
        let got: Vec<(&str, Option<i64>, Option<i64>)> = tokens
            .iter()
            .map(|t| (t.text.as_str(), t.t0_sample, t.t1_sample))
            .collect();
        assert_eq!(got, vec![("Hello ", Some(16000), Some(22400)), ("world", Some(22400), Some(28800))]);
        assert!(tokens.iter().all(|t| t.segment == 2 && t.tag == Tag::Thought));
    }

    #[test]
    fn token_times_fall_back_to_audio_bounds() {
        let mut builder = TokenBuilder::new(0, Tag::Prose, 8000);
        let tokens = builder.feed("Hello", &[stt("Hello", None, None)], 16000);
        let got: Vec<(Option<i64>, Option<i64>)> =
            tokens.iter().map(|t| (t.t0_sample, t.t1_sample)).collect();
        assert_eq!(got, vec![(Some(8000), Some(16000))]);
    }

    #[test]
    fn token_times_fall_back_when_rows_do_not_match_text() {
        let mut builder = TokenBuilder::new(0, Tag::Prose, 0);
        let tokens = builder.feed("Hello", &[stt("unrelated", Some(0), Some(100))], 3200);
        let got: Vec<(Option<i64>, Option<i64>)> =
            tokens.iter().map(|t| (t.t0_sample, t.t1_sample)).collect();
        assert_eq!(got, vec![(Some(0), Some(3200))]);
    }

    #[test]
    fn token_times_align_across_cumulative_snapshot_feeds() {
        let mut builder = TokenBuilder::new(0, Tag::Prose, 0);
        let snapshot = [stt("Hello ", Some(0), Some(200)), stt("world", Some(200), Some(400))];
        let first = builder.feed("Hello ", &snapshot, 8000);
        let second = builder.feed("world", &snapshot, 16000);
        let first_got: Vec<(&str, Option<i64>, Option<i64>)> = first
            .iter()
            .map(|t| (t.text.as_str(), t.t0_sample, t.t1_sample))
            .collect();
        let second_got: Vec<(&str, Option<i64>, Option<i64>)> = second
            .iter()
            .map(|t| (t.text.as_str(), t.t0_sample, t.t1_sample))
            .collect();
        assert_eq!(first_got, vec![("Hello ", Some(0), Some(3200))]);
        assert_eq!(second_got, vec![("world", Some(3200), Some(6400))]);
    }

    #[test]
    fn repeated_words_match_successive_rows() {
        let mut builder = TokenBuilder::new(0, Tag::Prose, 0);
        let tokens = builder.feed(
            "go go",
            &[stt("go ", Some(0), Some(100)), stt("go", Some(100), Some(200))],
            16000,
        );
        let got: Vec<(&str, Option<i64>, Option<i64>)> = tokens
            .iter()
            .map(|t| (t.text.as_str(), t.t0_sample, t.t1_sample))
            .collect();
        assert_eq!(
            got,
            vec![("go ", Some(0), Some(1600)), ("go", Some(1600), Some(3200))]
        );
    }

    #[test]
    fn tentative_rows_do_not_shift_committed_times() {
        let mut builder = TokenBuilder::new(0, Tag::Prose, 0);
        let tokens = builder.feed(
            "Hello",
            &[stt("Hello", Some(0), Some(100)), stt(" there", Some(100), Some(200))],
            16000,
        );
        let got: Vec<(&str, Option<i64>, Option<i64>)> = tokens
            .iter()
            .map(|t| (t.text.as_str(), t.t0_sample, t.t1_sample))
            .collect();
        assert_eq!(got, vec![("Hello", Some(0), Some(1600))]);
    }

    #[test]
    fn repeated_committed_word_uses_first_snapshot_row() {
        let mut builder = TokenBuilder::new(0, Tag::Prose, 0);
        let tokens = builder.feed(
            "go",
            &[stt("go", Some(0), Some(100)), stt(" go", Some(100), Some(200))],
            16000,
        );
        let got: Vec<(&str, Option<i64>, Option<i64>)> = tokens
            .iter()
            .map(|t| (t.text.as_str(), t.t0_sample, t.t1_sample))
            .collect();
        assert_eq!(got, vec![("go", Some(0), Some(1600))]);
    }

    #[test]
    fn missing_token_rows_fall_back_to_audio_bounds() {
        let mut builder = TokenBuilder::new(0, Tag::Prose, 0);
        let tokens = builder.feed("Hello", &[], 3200);
        let got: Vec<(Option<i64>, Option<i64>)> =
            tokens.iter().map(|t| (t.t0_sample, t.t1_sample)).collect();
        assert_eq!(got, vec![(Some(0), Some(3200))]);
    }
}
