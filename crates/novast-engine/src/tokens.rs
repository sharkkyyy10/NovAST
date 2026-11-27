//! Token counting with a real BPE vocabulary (o200k / cl100k), or a cheap fallback.

use crate::config::TokenizerKind;

#[derive(Clone, Copy, Debug)]
pub struct Tokenizer(pub TokenizerKind);

impl Tokenizer {
    pub fn count(&self, text: &str) -> u32 {
        if text.is_empty() {
            return 0;
        }
        match self.0 {
            TokenizerKind::O200k => tiktoken_rs::o200k_base_singleton().encode_ordinary(text).len() as u32,
            TokenizerKind::Cl100k => tiktoken_rs::cl100k_base_singleton().encode_ordinary(text).len() as u32,
            TokenizerKind::Chars => text.chars().count().div_ceil(4) as u32,
        }
    }
}
