//! Parsing and wording of inbound patient replies, with no database.

pub mod messages;
mod outcome;
pub mod parser;

pub use outcome::*;
pub use parser::INTENT_WORDS;
