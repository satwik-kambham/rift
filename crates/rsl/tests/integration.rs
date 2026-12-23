// Test script index: tests/scripts/TEST_INDEX.md
//
// These tests exercise the standalone RSL interpreter without RPC. Under
// `cargo test --workspace`, Cargo unifies features and rift_core pulls in
// rift_rpc, changing the RSL::new signature. The justfile runs `cargo test
// -p rsl` separately to avoid feature unification; this gate ensures the
// file still compiles when built as part of the full workspace.
#![cfg(not(feature = "rift_rpc"))]

use std::collections::HashMap;
use std::path::PathBuf;

fn run_rsl_script(path: &PathBuf) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let source = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let mut rsl = rsl::RSL::new(None, rt.handle().clone(), HashMap::new());
    rsl.run(source)
        .unwrap_or_else(|e| panic!("{} failed: {e}", path.display()));
}

#[test]
fn rsl_scripts() {
    let scripts_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/scripts");
    let mut scripts: Vec<_> = std::fs::read_dir(&scripts_dir)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", scripts_dir.display()))
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            if path.extension().is_some_and(|ext| ext == "rsl") {
                Some(path)
            } else {
                None
            }
        })
        .collect();
    scripts.sort();

    assert!(!scripts.is_empty(), "no .rsl test scripts found");

    for script in &scripts {
        let name = script.file_stem().unwrap().to_string_lossy();
        println!("running {name}...");
        run_rsl_script(script);
    }
}

fn run_rsl_source(source: &str) -> Result<(), rsl::errors::RSLError> {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut rsl = rsl::RSL::new(None, rt.handle().clone(), HashMap::new());
    rsl.run(source.to_string())
}

#[test]
fn undefined_variable_read_is_an_error() {
    let err = run_rsl_source("let x = 1\nlet z = x + y").unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("Undefined variable 'y'"),
        "unexpected error: {message}"
    );
}

#[test]
fn declared_null_and_table_misses_still_read_as_null() {
    run_rsl_source("let x = null\nassert(isNull(x))").unwrap();
    run_rsl_source("let t = {}\nassert(isNull(t[\"missing\"]))").unwrap();
}

#[test]
fn unknown_callee_keeps_function_not_found_error() {
    // Call resolution stays lenient so native/RPC dispatch is unaffected: an
    // unknown callee must not surface as an undefined-variable read.
    let err = run_rsl_source("foo(1)").unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("Function 'foo' not found"),
        "unexpected error: {message}"
    );
}

#[test]
fn loop_body_locals_do_not_leak() {
    // A `let` inside a while body is scoped to that iteration; reading it
    // after the loop is an undefined-variable error.
    let err = run_rsl_source(
        "let i = 0\nwhile i < 1 {\n    let inner = i\n    i = i + 1\n}\nlet z = inner",
    )
    .unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("Undefined variable 'inner'"),
        "unexpected error: {message}"
    );
}
