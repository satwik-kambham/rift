use std::path::Path;

use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkMatch};

use crate::walk::{absolute_root, walk_files};
use crate::{SearchError, SearchMatch, Submatch};

/// Limits applied to a content search.
#[derive(Debug, Clone, Copy)]
pub struct SearchOptions {
    /// Maximum number of matching lines reported per file (rg `--max-count`).
    pub max_per_file: u64,
    /// Maximum total number of matching lines across the whole search.
    /// `None` means no total limit.
    pub max_total: Option<usize>,
}

/// Smart-case (rg/fzf semantics): case-insensitive unless the pattern
/// contains an uppercase literal. Escaped characters are skipped so `\S`
/// does not trigger case-sensitive matching.
fn smart_case_insensitive(pattern: &str) -> bool {
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            chars.next();
            continue;
        }
        if c.is_uppercase() {
            return false;
        }
    }
    true
}

/// Collects matching lines from a single file. Offsets are computed by
/// re-running the matcher over the matched line, yielding non-overlapping
/// submatches relative to the line start (same as rg's JSON submatches).
struct LineSink<'a> {
    matcher: &'a RegexMatcher,
    path: &'a Path,
    matches: Vec<SearchMatch>,
    max_per_file: usize,
}

impl Sink for LineSink<'_> {
    type Error = std::io::Error;

    fn matched(&mut self, _searcher: &Searcher, mat: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        if self.matches.len() >= self.max_per_file {
            return Ok(false);
        }
        let line_bytes = mat.bytes();
        let mut submatches = Vec::new();
        if let Err(err) = self.matcher.find_iter(line_bytes, |m| {
            submatches.push(Submatch {
                start: m.start(),
                end: m.end(),
            });
            true
        }) {
            tracing::warn!(%err, "rift_search: submatch scan failed");
        }
        self.matches.push(SearchMatch {
            path: self.path.to_path_buf(),
            line: mat.line_number().unwrap_or(0),
            text: String::from_utf8_lossy(line_bytes)
                .trim_end_matches(['\r', '\n'])
                .to_string(),
            submatches,
        });
        Ok(true)
    }
}

/// Searches file contents under `root` for the regex `pattern`.
///
/// Mirrors `rg` defaults: smart-case, gitignore-aware walking, binary files
/// skipped on NUL bytes, line-oriented matches. Files that fail to read are
/// skipped with a warning rather than aborting the search. Matching is
/// byte-based; non-UTF-8 line content is reported lossily.
pub fn search_workspace(
    root: &Path,
    pattern: &str,
    opts: &SearchOptions,
) -> Result<Vec<SearchMatch>, SearchError> {
    let matcher = RegexMatcherBuilder::new()
        .case_insensitive(smart_case_insensitive(pattern))
        .build(pattern)
        .map_err(|err| SearchError::InvalidRegex(err.to_string()))?;

    let mut searcher = SearcherBuilder::new()
        .line_number(true)
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .build();

    let max_total = opts.max_total.unwrap_or(usize::MAX);
    let max_per_file = opts.max_per_file as usize;
    let mut matches = Vec::new();

    for path in walk_files(&absolute_root(root)) {
        if matches.len() >= max_total {
            break;
        }
        let mut sink = LineSink {
            matcher: &matcher,
            path: &path,
            matches: Vec::new(),
            max_per_file,
        };
        if let Err(err) = searcher.search_path(&matcher, &path, &mut sink) {
            tracing::warn!(%err, path = %path.display(), "rift_search: skipping unreadable file");
            continue;
        }
        matches.extend(sink.matches);
    }
    matches.truncate(max_total);
    Ok(matches)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{create_dir_all, write};
    use std::path::PathBuf;

    struct Fixture {
        _tmp: tempfile::TempDir,
        root: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        create_dir_all(&root).unwrap();
        write(
            root.join("a.rs"),
            "fn main() {\n    let x = foo;\n    foo += 1;\n}\n",
        )
        .unwrap();
        write(root.join("b.rs"), "Foo bar\nfoo baz\nnothing here\n").unwrap();
        write(root.join("bin.dat"), b"foo\x00bar\n").unwrap();
        Fixture { _tmp: tmp, root }
    }

    fn opts(max_per_file: u64, max_total: Option<usize>) -> SearchOptions {
        SearchOptions {
            max_per_file,
            max_total,
        }
    }

    #[test]
    fn smart_case_detection() {
        assert!(smart_case_insensitive("foo"));
        assert!(smart_case_insensitive(r"\S+"));
        assert!(!smart_case_insensitive("Foo"));
        assert!(!smart_case_insensitive("fooBar"));
    }

    #[test]
    fn finds_matches_with_line_offsets() {
        let f = fixture();
        let matches = search_workspace(&f.root, "foo", &opts(100, None)).unwrap();

        // a.rs lines 2-3, b.rs lines 1-2 (case-insensitive); bin.dat skipped.
        assert_eq!(matches.len(), 4);
        assert!(matches.iter().all(|m| m.path.is_absolute()));
        assert!(!matches.iter().any(|m| m.path.ends_with("bin.dat")));

        let m = matches
            .iter()
            .find(|m| m.path.ends_with("a.rs") && m.line == 2)
            .unwrap();
        assert_eq!(m.text, "    let x = foo;");
        assert_eq!(m.submatches, vec![Submatch { start: 12, end: 15 }]);

        let m = matches
            .iter()
            .find(|m| m.path.ends_with("a.rs") && m.line == 3)
            .unwrap();
        assert_eq!(m.submatches, vec![Submatch { start: 4, end: 7 }]);

        // Case-insensitive match reports the actual line content.
        let m = matches
            .iter()
            .find(|m| m.path.ends_with("b.rs") && m.line == 1)
            .unwrap();
        assert_eq!(m.text, "Foo bar");
        assert_eq!(m.submatches, vec![Submatch { start: 0, end: 3 }]);
    }

    #[test]
    fn multiple_submatches_per_line() {
        let f = fixture();
        let matches = search_workspace(&f.root, "o", &opts(100, None)).unwrap();
        let m = matches
            .iter()
            .find(|m| m.path.ends_with("b.rs") && m.line == 2)
            .unwrap();
        // "foo baz": two 'o' submatches.
        assert_eq!(
            m.submatches,
            vec![Submatch { start: 1, end: 2 }, Submatch { start: 2, end: 3 }]
        );
    }

    #[test]
    fn uppercase_pattern_is_case_sensitive() {
        let f = fixture();
        let matches = search_workspace(&f.root, "Foo", &opts(100, None)).unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].line, 1);
        assert!(matches[0].path.ends_with("b.rs"));
    }

    #[test]
    fn respects_max_per_file() {
        let f = fixture();
        let matches = search_workspace(&f.root, "foo", &opts(1, None)).unwrap();
        // Each file with matches contributes exactly 1 line (a.rs and b.rs).
        assert_eq!(matches.len(), 2);
        assert_eq!(
            matches.iter().filter(|m| m.path.ends_with("a.rs")).count(),
            1
        );
        assert_eq!(
            matches.iter().filter(|m| m.path.ends_with("b.rs")).count(),
            1
        );
    }

    #[test]
    fn respects_max_total() {
        let f = fixture();
        let matches = search_workspace(&f.root, "foo", &opts(100, Some(1))).unwrap();
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn no_matches_returns_empty() {
        let f = fixture();
        let matches = search_workspace(&f.root, "zzz", &opts(100, None)).unwrap();
        assert!(matches.is_empty());
    }

    #[test]
    fn rejects_invalid_regex() {
        let f = fixture();
        match search_workspace(&f.root, "([", &opts(100, None)) {
            Err(SearchError::InvalidRegex(_)) => {}
            other => panic!("expected InvalidRegex, got {other:?}"),
        }
    }
}
