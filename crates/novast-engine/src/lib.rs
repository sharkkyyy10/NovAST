//! NovAST engine: a context compiler for code LLMs.
//!
//! index (tree-sitter, 12 languages) → rank (personalized PageRank + git co-change)
//! → pack (exact multiple-choice knapsack with container dependencies, real tokenizer)
//! → render (line masks, cache-stable ordering) — plus AST-anchored edits and a
//! git-history replay benchmark that measures all of it.

pub mod alias;
pub mod bench;
pub mod codemod;
pub mod config;
pub mod context;
pub mod git;
pub mod index;
pub mod knapsack;
pub mod lang;
pub mod model;
pub mod parse;
pub mod rank;
pub mod resolve;
pub mod task;
pub mod tokens;
pub mod weave;
pub mod workspace;

pub use config::Config;
pub use context::{Context, Mode, Request};
pub use workspace::Workspace;
