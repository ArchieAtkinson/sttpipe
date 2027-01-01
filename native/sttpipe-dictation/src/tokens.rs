use crate::tag::Tag;
use serde::{Deserialize, Serialize};
pub use sttpipe_core::tokens::SttToken;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Token {
    pub text: String,
    pub segment: u64,
    pub tag: Option<Tag>,
    pub t0_sample: Option<i64>,
    pub t1_sample: Option<i64>,
}

