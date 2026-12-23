//! Native bindings for `rift_search`: file listing, file finding, content
//! search, and fuzzy filtering. Replaces the previous shell-outs to the
//! external `fd`, `ripgrep`, and `fzf` binaries.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rsl_macros::rsl_native;
use serde_json::json;

use crate::array::Array;
use crate::primitive::Primitive;
use crate::std_lib::args;
use crate::std_lib::io::tool_response;
use crate::table::Table;

/// Cap on total matches returned by a single search (interactive and agent).
const MAX_TOTAL_MATCHES: usize = 200;

/// Default per-file match cap for interactive searches.
const DEFAULT_MAX_PER_FILE: u64 = 100;

fn string_array(items: Vec<String>) -> Primitive {
    Primitive::Array(Rc::new(RefCell::new(Array::new(
        items.into_iter().map(Primitive::String).collect(),
    ))))
}

fn empty_array() -> Primitive {
    string_array(Vec::new())
}

fn path_strings(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect()
}

#[rsl_native]
pub fn list_workspace_files(arguments: Vec<Primitive>) -> Primitive {
    let workspace_dir = args!(arguments; workspace_dir: String);
    match rift_search::list_files(Path::new(&workspace_dir)) {
        Ok(paths) => string_array(path_strings(&paths)),
        Err(err) => {
            tracing::warn!(%err, "listWorkspaceFiles failed");
            empty_array()
        }
    }
}

#[rsl_native]
pub fn find_workspace_files(arguments: Vec<Primitive>) -> Primitive {
    let (workspace_dir, pattern) = args!(arguments; workspace_dir: String, pattern: String);
    match rift_search::find_files(Path::new(&workspace_dir), &pattern) {
        Ok(paths) => string_array(path_strings(&paths)),
        Err(err) => {
            tracing::warn!(%err, "findWorkspaceFiles failed");
            empty_array()
        }
    }
}

#[rsl_native]
pub fn search_workspace_matches(arguments: Vec<Primitive>) -> Primitive {
    let (workspace_dir, pattern, max_per_file) =
        args!(arguments; workspace_dir: String, pattern: String, max_per_file: Number);
    let max_per_file = if max_per_file.is_finite() && max_per_file >= 1.0 {
        max_per_file as u64
    } else {
        DEFAULT_MAX_PER_FILE
    };
    let opts = rift_search::SearchOptions {
        max_per_file,
        max_total: Some(MAX_TOTAL_MATCHES),
    };
    match rift_search::search_workspace(Path::new(&workspace_dir), &pattern, &opts) {
        Ok(matches) => {
            let items = matches
                .into_iter()
                .map(|m| {
                    let mut table = Table::new();
                    table.set_value(
                        "path".to_string(),
                        Primitive::String(m.path.to_string_lossy().to_string()),
                    );
                    table.set_value("line".to_string(), Primitive::Number(m.line as f64));
                    table.set_value("text".to_string(), Primitive::String(m.text));
                    let submatches = m
                        .submatches
                        .into_iter()
                        .map(|s| {
                            let mut submatch = Table::new();
                            submatch
                                .set_value("start".to_string(), Primitive::Number(s.start as f64));
                            submatch.set_value("end".to_string(), Primitive::Number(s.end as f64));
                            Primitive::Table(Rc::new(RefCell::new(submatch)))
                        })
                        .collect();
                    table.set_value(
                        "submatches".to_string(),
                        Primitive::Array(Rc::new(RefCell::new(Array::new(submatches)))),
                    );
                    Primitive::Table(Rc::new(RefCell::new(table)))
                })
                .collect();
            Primitive::Array(Rc::new(RefCell::new(Array::new(items))))
        }
        Err(err) => {
            tracing::warn!(%err, "searchWorkspaceMatches failed");
            empty_array()
        }
    }
}

#[rsl_native]
pub fn fuzzy_filter(arguments: Vec<Primitive>) -> Primitive {
    let (query, candidates) = args!(arguments; query: String, candidates: Array);
    let candidates: Vec<String> = candidates
        .borrow()
        .items()
        .iter()
        .filter_map(|item| match item {
            Primitive::String(s) => Some(s.clone()),
            _ => None,
        })
        .collect();
    string_array(rift_search::fuzzy_filter(&query, &candidates))
}

#[rsl_native]
pub fn agent_find_file_tool(arguments: Vec<Primitive>) -> Primitive {
    let mut iter = arguments.into_iter();
    let workspace_dir = match iter.next() {
        Some(Primitive::String(value)) => value,
        _ => {
            return tool_response(
                false,
                "find_file",
                Some("INVALID_ARGUMENT"),
                "workspace_dir must be a string.".to_string(),
                vec!["Pass workspace_dir and pattern as strings."],
                json!({ "paths": [], "count": 0 }),
            );
        }
    };
    let pattern = match iter.next() {
        Some(Primitive::String(value)) => value,
        _ => {
            return tool_response(
                false,
                "find_file",
                Some("INVALID_ARGUMENT"),
                "pattern must be a string.".to_string(),
                vec!["Pass workspace_dir and pattern as strings."],
                json!({ "paths": [], "count": 0 }),
            );
        }
    };
    if iter.next().is_some() {
        return tool_response(
            false,
            "find_file",
            Some("INVALID_ARGUMENT"),
            "Too many arguments passed to find_file.".to_string(),
            vec!["Provide only workspace_dir and pattern."],
            json!({ "paths": [], "count": 0 }),
        );
    }
    if pattern.trim().is_empty() {
        return tool_response(
            false,
            "find_file",
            Some("INVALID_ARGUMENT"),
            "pattern cannot be empty.".to_string(),
            vec!["Pass a non-empty regex pattern."],
            json!({ "paths": [], "count": 0 }),
        );
    }

    match rift_search::find_files(Path::new(&workspace_dir), &pattern) {
        Ok(paths) => {
            if paths.is_empty() {
                return tool_response(
                    false,
                    "find_file",
                    Some("NO_RESULTS"),
                    "No files matched the pattern.".to_string(),
                    vec!["Try a broader pattern like part of the filename."],
                    json!({ "paths": [], "count": 0 }),
                );
            }
            let paths = path_strings(&paths);
            let count = paths.len();
            tool_response(
                true,
                "find_file",
                None,
                format!("Found {count} file(s)."),
                vec![],
                json!({ "paths": paths, "count": count }),
            )
        }
        Err(rift_search::SearchError::InvalidRegex(err)) => tool_response(
            false,
            "find_file",
            Some("INVALID_REGEX"),
            format!("find_file failed: {err}"),
            vec!["Check regex syntax and try a simpler pattern."],
            json!({ "paths": [], "count": 0 }),
        ),
        Err(err) => tool_response(
            false,
            "find_file",
            Some("INTERNAL_ERROR"),
            format!("find_file failed: {err}"),
            vec!["Verify the workspace is accessible and retry."],
            json!({ "paths": [], "count": 0 }),
        ),
    }
}

#[rsl_native]
pub fn agent_search_workspace_tool(arguments: Vec<Primitive>) -> Primitive {
    let mut iter = arguments.into_iter();
    let workspace_dir = match iter.next() {
        Some(Primitive::String(value)) => value,
        _ => {
            return tool_response(
                false,
                "search_workspace",
                Some("INVALID_ARGUMENT"),
                "workspace_dir must be a string.".to_string(),
                vec!["Pass workspace_dir and pattern as strings."],
                json!({ "matches": [] }),
            );
        }
    };
    let pattern = match iter.next() {
        Some(Primitive::String(value)) => value,
        _ => {
            return tool_response(
                false,
                "search_workspace",
                Some("INVALID_ARGUMENT"),
                "pattern must be a string.".to_string(),
                vec!["Pass workspace_dir and pattern as strings."],
                json!({ "matches": [] }),
            );
        }
    };
    if iter.next().is_some() {
        return tool_response(
            false,
            "search_workspace",
            Some("INVALID_ARGUMENT"),
            "Too many arguments passed to search_workspace.".to_string(),
            vec!["Provide only workspace_dir and pattern."],
            json!({ "matches": [] }),
        );
    }
    if pattern.trim().is_empty() {
        return tool_response(
            false,
            "search_workspace",
            Some("INVALID_ARGUMENT"),
            "pattern cannot be empty.".to_string(),
            vec!["Pass a non-empty search pattern."],
            json!({ "matches": [] }),
        );
    }

    let opts = rift_search::SearchOptions {
        max_per_file: 200,
        max_total: Some(MAX_TOTAL_MATCHES),
    };
    match rift_search::search_workspace(Path::new(&workspace_dir), &pattern, &opts) {
        Ok(matches) => {
            if matches.is_empty() {
                return tool_response(
                    false,
                    "search_workspace",
                    Some("NO_RESULTS"),
                    "No matches found.".to_string(),
                    vec!["Try a broader pattern."],
                    json!({ "matches": [] }),
                );
            }
            let truncated = matches.len() >= MAX_TOTAL_MATCHES;
            let matches_json: Vec<serde_json::Value> = matches
                .iter()
                .map(|m| {
                    let column = m
                        .submatches
                        .first()
                        .map(|s| s.start as u64 + 1)
                        .unwrap_or(1);
                    json!({
                        "path": m.path.to_string_lossy().to_string(),
                        "line": m.line,
                        "column": column,
                        "text": m.text,
                    })
                })
                .collect();
            tool_response(
                true,
                "search_workspace",
                None,
                format!("Found {} match(es).", matches_json.len()),
                vec![],
                json!({ "matches": matches_json, "truncated": truncated }),
            )
        }
        Err(rift_search::SearchError::InvalidRegex(err)) => tool_response(
            false,
            "search_workspace",
            Some("INVALID_REGEX"),
            format!("search_workspace failed: {err}"),
            vec!["Use a simpler pattern first, then refine."],
            json!({ "matches": [] }),
        ),
        Err(err) => tool_response(
            false,
            "search_workspace",
            Some("INTERNAL_ERROR"),
            format!("search_workspace failed: {err}"),
            vec!["Verify the workspace is accessible and retry."],
            json!({ "matches": [] }),
        ),
    }
}
