use crate::tag::Tag;
use serde::{Deserialize, Serialize};
use voice_bridge_core::tokens::{TokenBuilder as CoreTokenBuilder, TokenTiming};
pub use voice_bridge_core::tokens::SttToken;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Token {
    pub text: String,
    pub segment: u64,
    pub tag: Option<Tag>,
    pub t0_sample: Option<i64>,
    pub t1_sample: Option<i64>,
}

pub struct TokenBuilder {
    segment: u64,
    tag: Option<Tag>,
    inner: CoreTokenBuilder,
}

impl TokenBuilder {
    pub fn new(segment: u64, tag: Option<Tag>, start_sample: i64) -> Self {
        Self {
            segment,
            tag,
            inner: CoreTokenBuilder::new(start_sample),
        }
    }

    pub fn feed(
        &mut self,
        delta: &str,
        stt_tokens: &[SttToken],
        audio_end_sample: i64,
    ) -> Vec<Token> {
        self.inner
            .feed(delta, stt_tokens, audio_end_sample)
            .into_iter()
            .map(|TokenTiming { text, t0_sample, t1_sample }| Token {
                text,
                segment: self.segment,
                tag: self.tag.clone(),
                t0_sample: Some(t0_sample),
                t1_sample: Some(t1_sample),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stt(text: &str, t0: Option<i64>, t1: Option<i64>) -> SttToken {
        SttToken {
            text: text.to_string(),
            t0_ms: t0,
            t1_ms: t1,
        }
    }

    #[test]
    fn token_builder_attaches_segment_and_tag() {
        let mut builder = TokenBuilder::new(2, Some(Tag::new("thought")), 16000);
        let tokens = builder.feed(
            "Hello world",
            &[stt("Hello", Some(0), Some(400)), stt("world", Some(400), Some(800))],
            30000,
        );
        assert_eq!(tokens.len(), 2);
        assert!(tokens.iter().all(|t| t.segment == 2 && t.tag == Some(Tag::new("thought"))));
        assert_eq!(tokens[0].t0_sample, Some(16000));
        assert_eq!(tokens[0].t1_sample, Some(22400));
    }
}
