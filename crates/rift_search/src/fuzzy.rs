//! Hand-rolled fuzzy matcher replacing `fzf -f` filter mode.
//!
//! Scoring is fzf-inspired but deliberately simple: a leftmost subsequence
//! match with bonuses for consecutive characters, word boundaries, and
//! camelCase transitions, plus small penalties for gaps and long candidates.
//! Matching is smart-case like fzf: case-insensitive unless the query
//! contains an uppercase character.

const BASE: i64 = 1;
const CONSECUTIVE_BONUS: i64 = 8;
const BOUNDARY_BONUS: i64 = 6;
const CAMEL_BONUS: i64 = 6;
const GAP_PENALTY: i64 = 1;

/// Characters after which a match counts as a word boundary.
fn is_boundary(c: char) -> bool {
    matches!(c, '/' | '\\' | '_' | '-' | ' ' | '.' | ':')
}

fn smart_case_insensitive(query: &str) -> bool {
    !query.chars().any(|c| c.is_uppercase())
}

/// Scores `candidate` against `query`. Returns `None` when `query` is not a
/// subsequence of `candidate`. An empty query scores every candidate 0.
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let case_insensitive = smart_case_insensitive(query);
    let query_chars: Vec<char> = if case_insensitive {
        query.to_lowercase().chars().collect()
    } else {
        query.chars().collect()
    };
    let candidate_orig: Vec<char> = candidate.chars().collect();
    // Fold per character (taking the first lowercase char) so indices stay
    // aligned with `candidate_orig` even for chars that lowercase to
    // multiple code points (e.g. 'İ').
    let candidate_folded: Vec<char> = if case_insensitive {
        candidate_orig
            .iter()
            .map(|c| c.to_lowercase().next().unwrap_or(*c))
            .collect()
    } else {
        candidate_orig.clone()
    };

    let mut score: i64 = 0;
    let mut prev_match: Option<usize> = None;
    let mut search_from = 0;

    for &qc in &query_chars {
        let mut found = None;
        for (i, &cc) in candidate_folded.iter().enumerate().skip(search_from) {
            if cc == qc {
                found = Some(i);
                break;
            }
        }
        let i = found?;

        let gap = i - search_from;
        score -= gap as i64 * GAP_PENALTY;
        score += BASE;

        if i > 0 && prev_match == Some(i - 1) {
            score += CONSECUTIVE_BONUS;
        }
        if i == 0 || is_boundary(candidate_orig[i - 1]) {
            score += BOUNDARY_BONUS;
        }
        if i > 0 && candidate_orig[i].is_uppercase() && candidate_orig[i - 1].is_lowercase() {
            score += CAMEL_BONUS;
        }

        prev_match = Some(i);
        search_from = i + 1;
    }

    // Mild preference for shorter candidates, like fzf.
    score -= candidate_orig.len() as i64 / 8;
    Some(score)
}

/// Filters and ranks `candidates` against `query`, like `fzf -f`.
///
/// An empty query returns all candidates in their original order. Otherwise
/// non-matching candidates are dropped and the rest are sorted by score
/// descending, then alphabetically for determinism.
pub fn fuzzy_filter(query: &str, candidates: &[String]) -> Vec<String> {
    if query.is_empty() {
        return candidates.to_vec();
    }
    let mut scored: Vec<(i64, &String)> = candidates
        .iter()
        .filter_map(|c| fuzzy_score(query, c).map(|score| (score, c)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    scored.into_iter().map(|(_, c)| c.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn non_subsequence_scores_none() {
        assert_eq!(fuzzy_score("xyz", "abc"), None);
        assert_eq!(fuzzy_score("aaa", "ab"), None);
    }

    #[test]
    fn empty_query_matches_everything() {
        assert_eq!(fuzzy_score("", "anything"), Some(0));
        let candidates = s(&["b.rs", "a.rs"]);
        assert_eq!(fuzzy_filter("", &candidates), candidates);
    }

    #[test]
    fn consecutive_matches_outrank_scattered() {
        let consecutive = fuzzy_score("main", "domain").unwrap();
        let scattered = fuzzy_score("main", "m_a_i_n").unwrap();
        assert!(consecutive > scattered);
    }

    #[test]
    fn boundary_matches_outrank_mid_word() {
        let boundary = fuzzy_score("main", "src/main.rs").unwrap();
        let mid_word = fuzzy_score("main", "domain.rs").unwrap();
        assert!(boundary > mid_word);
    }

    #[test]
    fn smart_case() {
        // Lowercase query matches case-insensitively.
        assert!(fuzzy_score("foo", "FooBar").is_some());
        // Uppercase query requires an exact-case subsequence.
        assert_eq!(fuzzy_score("Foo", "foobar"), None);
        assert!(fuzzy_score("Foo", "FooBar").is_some());
    }

    #[test]
    fn camel_case_bonus() {
        let camel = fuzzy_score("fb", "FooBar").unwrap();
        let plain = fuzzy_score("fb", "foobar").unwrap();
        assert!(camel > plain);
    }

    #[test]
    fn filter_drops_non_matches_and_ranks() {
        let candidates = s(&["lib.rs", "src/main.rs", "main_test.rs", "README.md"]);
        let results = fuzzy_filter("main", &candidates);
        assert_eq!(results.len(), 2);
        assert!(!results.contains(&"lib.rs".to_string()));
        assert!(!results.contains(&"README.md".to_string()));
        // Both contain "main"; the start-of-string consecutive match in
        // main_test.rs outranks the mid-path match in src/main.rs (same
        // preference fzf shows).
        assert_eq!(results[0], "main_test.rs");
        assert_eq!(results[1], "src/main.rs");
    }

    #[test]
    fn filter_is_deterministic_for_equal_scores() {
        let candidates = s(&["b.rs", "a.rs", "c.rs"]);
        let results = fuzzy_filter("rs", &candidates);
        assert_eq!(results, s(&["a.rs", "b.rs", "c.rs"]));
    }
}
