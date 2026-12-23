use std::path::{Path, PathBuf};

use ignore::WalkBuilder;
use regex::Regex;

use crate::SearchError;

/// Returns the root as an absolute path without resolving symlinks.
///
/// Unlike `fd`, which prints the OS-resolved working directory, we keep the
/// path the caller gave us so results stay consistent with the rest of the
/// editor (which also uses the unresolved workspace path).
pub(crate) fn absolute_root(root: &Path) -> PathBuf {
    if root.is_absolute() {
        root.to_path_buf()
    } else {
        std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf())
    }
}

/// Collects all files under `root` with the same defaults as `fd`/`ripgrep`:
/// hidden files are skipped, and git-related ignore rules (`.gitignore`,
/// `.git/info/exclude`, global gitignore) apply inside git repositories only
/// (`require_git(true)`, matching fd's default). Unreadable entries are
/// skipped with a warning rather than aborting the whole walk.
pub(crate) fn walk_files(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = WalkBuilder::new(root)
        .hidden(true)
        .require_git(true)
        .build()
        .filter_map(|entry| match entry {
            Ok(entry) => match entry.file_type() {
                Some(file_type) if file_type.is_file() => Some(entry.into_path()),
                _ => None,
            },
            Err(err) => {
                tracing::warn!(%err, "rift_search: skipping unreadable entry during walk");
                None
            }
        })
        .collect();
    files.sort();
    files
}

/// Lists all files under `root` as absolute paths, sorted for determinism.
pub fn list_files(root: &Path) -> Result<Vec<PathBuf>, SearchError> {
    Ok(walk_files(&absolute_root(root)))
}

/// Finds files under `root` whose absolute path matches the regex `pattern`,
/// mirroring `fd --full-path --absolute-path` (verified against fd 10.5:
/// the pattern is matched against the absolute path, so a pattern containing
/// the workspace directory name matches every file). Returns absolute paths,
/// sorted.
pub fn find_files(root: &Path, pattern: &str) -> Result<Vec<PathBuf>, SearchError> {
    let regex = Regex::new(pattern).map_err(|err| SearchError::InvalidRegex(err.to_string()))?;
    Ok(walk_files(&absolute_root(root))
        .into_iter()
        .filter(|path| regex.is_match(&path.to_string_lossy()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{create_dir_all, write};

    struct Fixture {
        _tmp: tempfile::TempDir,
        root: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        create_dir_all(root.join("src")).unwrap();
        create_dir_all(root.join("sub")).unwrap();
        write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        write(root.join("src/lib.rs"), "pub fn lib() {}\n").unwrap();
        write(root.join("top.rs"), "// top\n").unwrap();
        write(root.join("sub/inner.rs"), "// inner\n").unwrap();
        write(root.join(".hidden.rs"), "// hidden\n").unwrap();
        Fixture { _tmp: tmp, root }
    }

    fn rel_paths(root: &Path, paths: &[PathBuf]) -> Vec<String> {
        paths
            .iter()
            .map(|p| p.strip_prefix(root).unwrap().to_string_lossy().to_string())
            .collect()
    }

    #[test]
    fn list_files_skips_hidden_and_sorts() {
        let f = fixture();
        let files = list_files(&f.root).unwrap();
        assert!(files.iter().all(|p| p.is_absolute()));
        assert_eq!(
            rel_paths(&f.root, &files),
            vec!["src/lib.rs", "src/main.rs", "sub/inner.rs", "top.rs"]
        );
    }

    #[test]
    fn list_files_applies_gitignore_only_inside_git_repo() {
        let f = fixture();
        write(f.root.join(".gitignore"), "sub/\n").unwrap();

        // Without a .git dir, gitignore rules do not apply (fd/rg parity).
        let files = list_files(&f.root).unwrap();
        assert!(rel_paths(&f.root, &files).contains(&"sub/inner.rs".to_string()));

        create_dir_all(f.root.join(".git")).unwrap();
        let files = list_files(&f.root).unwrap();
        let rel = rel_paths(&f.root, &files);
        assert!(!rel.contains(&"sub/inner.rs".to_string()));
        assert!(rel.contains(&"top.rs".to_string()));
    }

    #[test]
    fn find_files_matches_against_absolute_path() {
        let f = fixture();
        // "proj" only appears in the absolute prefix, not in relative paths.
        let files = find_files(&f.root, "proj").unwrap();
        assert_eq!(files.len(), 4);
    }

    #[test]
    fn find_files_filters_by_regex() {
        let f = fixture();

        let files = find_files(&f.root, r"src/.*\.rs$").unwrap();
        assert_eq!(
            rel_paths(&f.root, &files),
            vec!["src/lib.rs", "src/main.rs"]
        );

        let files = find_files(&f.root, r"\.toml$").unwrap();
        assert!(files.is_empty());
    }

    #[test]
    fn find_files_rejects_invalid_regex() {
        let f = fixture();
        match find_files(&f.root, "([") {
            Err(SearchError::InvalidRegex(_)) => {}
            other => panic!("expected InvalidRegex, got {other:?}"),
        }
    }
}
