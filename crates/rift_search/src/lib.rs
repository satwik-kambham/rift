//! Native file discovery, content search, and fuzzy matching for rift.
//!
//! Replaces the previous reliance on external `fd`, `ripgrep`, and `fzf`
//! binaries so the editor ships without runtime tool dependencies.

mod fuzzy;
mod search;
mod walk;

pub use fuzzy::{fuzzy_filter, fuzzy_score};
pub use search::{SearchOptions, search_workspace};
pub use walk::{find_files, list_files};

use std::path::PathBuf;

/// A single regex submatch within a line, as 0-based byte offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Submatch {
    pub start: usize,
    pub end: usize,
}

/// A single matching line found by content search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchMatch {
    /// Absolute path of the file containing the match.
    pub path: PathBuf,
    /// 1-based line number.
    pub line: u64,
    /// Line content without the trailing newline.
    pub text: String,
    /// All non-overlapping submatches within the line.
    pub submatches: Vec<Submatch>,
}

#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error("invalid regex: {0}")]
    InvalidRegex(String),
    #[error("io error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}
