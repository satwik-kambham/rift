//! Integration tests for the `rift_search` native bindings, run through the
//! actual RSL interpreter.
//!
//! The module parse test reads the editor's embedded RSL scripts from
//! `rift_core/modules` (relative to this crate) to guard the scripts against
//! syntax regressions, since they are only parsed at runtime in production.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rsl::RSL;
use rsl::primitive::Primitive;

fn start_interpreter(root: &Path) -> (tokio::runtime::Runtime, RSL<'static>) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let rsl = RSL::new(
        Some(root.to_path_buf()),
        rt.handle().clone(),
        HashMap::new(),
    );
    (rt, rsl)
}

fn get<'a>(rsl: &'a RSL, name: &str) -> Primitive {
    rsl.environment.get_value(name)
}

fn number(value: &Primitive) -> f32 {
    match value {
        Primitive::Number(n) => *n,
        other => panic!("expected Number, got {other:?}"),
    }
}

fn string(value: &Primitive) -> String {
    match value {
        Primitive::String(s) => s.clone(),
        other => panic!("expected String, got {other:?}"),
    }
}

fn array_strings(value: &Primitive) -> Vec<String> {
    match value {
        Primitive::Array(items) => items
            .borrow()
            .items()
            .iter()
            .map(|item| match item {
                Primitive::String(s) => s.clone(),
                other => panic!("expected String array item, got {other:?}"),
            })
            .collect(),
        other => panic!("expected Array, got {other:?}"),
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("proj");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(
        root.join("src/main.rs"),
        "fn main() {\n    let x = foo;\n}\n",
    )
    .unwrap();
    std::fs::write(root.join("src/lib.rs"), "pub fn lib() {}\n").unwrap();
    std::fs::write(root.join("top.rs"), "foo bar\n").unwrap();
    std::fs::write(root.join("sub/inner.rs"), "nothing\n").unwrap();
    std::fs::write(root.join(".hidden.rs"), "foo hidden\n").unwrap();
    Fixture { _tmp: tmp, root }
}

fn rsl_string(path: &Path) -> String {
    let s = path.to_string_lossy().to_string();
    assert!(
        !s.contains('"') && !s.contains('\\'),
        "unsafe test path: {s}"
    );
    s
}

#[test]
fn native_bindings_work_end_to_end() {
    let f = fixture();
    let dir = rsl_string(&f.root);
    let (_rt, mut rsl) = start_interpreter(&f.root);

    let source = format!(
        r#"
let files = listWorkspaceFiles("{dir}")
let fileCount = arrayLen(files)
let fuzzyCount = arrayLen(fuzzyFilter("main", ["src/main.rs", "lib.rs", "main_test.rs"]))
let fuzzyFirst = fuzzyFilter("main", ["src/main.rs", "lib.rs", "main_test.rs"])[0]
let matches = searchWorkspaceMatches("{dir}", "foo", 100)
let matchCount = arrayLen(matches)
let firstPath = matches[0]["path"]
let firstLine = matches[0]["line"]
let firstText = matches[0]["text"]
let firstStart = matches[0]["submatches"][0]["start"]
let findJson = agentFindFileTool("{dir}", "[.]rs$")
let searchJson = agentSearchWorkspaceTool("{dir}", "foo")
let badRegexJson = agentSearchWorkspaceTool("{dir}", "([")
let noResultsJson = agentFindFileTool("{dir}", "zzz")
let degradedCount = arrayLen(searchWorkspaceMatches("{dir}", "([", 100))
"#
    );
    rsl.run(source).expect("RSL source should run");

    // listWorkspaceFiles: 4 files, hidden excluded, absolute paths.
    assert_eq!(number(&get(&rsl, "fileCount")), 4.0);
    let files = array_strings(&get(&rsl, "files"));
    assert!(files.iter().all(|p| p.starts_with('/')));
    for suffix in ["src/main.rs", "src/lib.rs", "top.rs", "sub/inner.rs"] {
        assert!(
            files.iter().any(|p| p.ends_with(suffix)),
            "missing {suffix} in {files:?}"
        );
    }
    assert!(!files.iter().any(|p| p.ends_with(".hidden.rs")));

    // fuzzyFilter: ranks and filters deterministically.
    assert_eq!(number(&get(&rsl, "fuzzyCount")), 2.0);
    assert_eq!(string(&get(&rsl, "fuzzyFirst")), "main_test.rs");

    // searchWorkspaceMatches: structured matches with submatch offsets.
    assert_eq!(number(&get(&rsl, "matchCount")), 2.0);
    assert!(string(&get(&rsl, "firstPath")).ends_with("src/main.rs"));
    assert_eq!(number(&get(&rsl, "firstLine")), 2.0);
    assert_eq!(string(&get(&rsl, "firstText")), "    let x = foo;");
    assert_eq!(number(&get(&rsl, "firstStart")), 12.0);

    // agentFindFileTool: JSON contract preserved.
    let find: serde_json::Value = serde_json::from_str(&string(&get(&rsl, "findJson"))).unwrap();
    assert_eq!(find["ok"], true);
    assert_eq!(find["tool"], "find_file");
    assert_eq!(find["data"]["count"], 4);
    assert_eq!(find["data"]["paths"].as_array().unwrap().len(), 4);

    // agentSearchWorkspaceTool: JSON contract preserved.
    let search: serde_json::Value =
        serde_json::from_str(&string(&get(&rsl, "searchJson"))).unwrap();
    assert_eq!(search["ok"], true);
    assert_eq!(search["tool"], "search_workspace");
    let matches = search["data"]["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 2);
    assert!(
        matches[0]["path"]
            .as_str()
            .unwrap()
            .ends_with("src/main.rs")
    );
    assert_eq!(matches[0]["line"], 2);
    assert_eq!(matches[0]["column"], 13);
    assert_eq!(matches[0]["text"], "    let x = foo;");
    assert_eq!(search["data"]["truncated"], false);

    // Error paths: invalid regex and no results keep structured error codes.
    let bad: serde_json::Value = serde_json::from_str(&string(&get(&rsl, "badRegexJson"))).unwrap();
    assert_eq!(bad["ok"], false);
    assert_eq!(bad["error_code"], "INVALID_REGEX");

    let none: serde_json::Value =
        serde_json::from_str(&string(&get(&rsl, "noResultsJson"))).unwrap();
    assert_eq!(none["ok"], false);
    assert_eq!(none["error_code"], "NO_RESULTS");

    // UI natives degrade to empty arrays on error instead of raising.
    assert_eq!(number(&get(&rsl, "degradedCount")), 0.0);
}

#[test]
fn editor_module_scripts_parse() {
    let modules = Path::new(env!("CARGO_MANIFEST_DIR")).join("../rift_core/modules");
    let mut scripts = Vec::new();
    collect_scripts(&modules, &mut scripts);
    assert!(!scripts.is_empty(), "no module scripts found");

    for script in scripts {
        let source = std::fs::read_to_string(&script).unwrap();
        let mut scanner = rsl::scanner::Scanner::new(source);
        let tokens = scanner
            .scan()
            .unwrap_or_else(|err| panic!("scan {:?}: {err:?}", script.file_name()));
        let mut parser = rsl::parser::Parser::new(tokens);
        parser
            .parse()
            .unwrap_or_else(|err| panic!("parse {:?}: {err:?}", script.file_name()));
    }
}

fn collect_scripts(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_scripts(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rsl") {
            out.push(path);
        }
    }
}
