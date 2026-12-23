//! Shared test support: finding Node and the analyzer in this checkout.

#![allow(dead_code)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use codeatlas_core::{ContentHash, Language, RepoPath, SourceFile};
use codeatlas_semantic_typescript::{AnalyzerCommand, TypeScriptResolver};

pub fn engine_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// `CODEATLAS_NODE`, or `node` on `PATH`.
pub fn node_program() -> PathBuf {
    env::var_os("CODEATLAS_NODE").map_or_else(|| PathBuf::from("node"), PathBuf::from)
}

fn skip_allowed(value: Option<&std::ffi::OsStr>, ci: bool) -> bool {
    !ci && value == Some(std::ffi::OsStr::new("1"))
}

/// Tests that need Node fail without it, so a missing tool cannot look like a passing test. On a
/// machine without Node, CODEATLAS_SKIP_NODE_TESTS=1 skips them; CI must run them (ADR-0017).
fn cannot_run(reason: &str) {
    let skip = skip_allowed(
        env::var_os("CODEATLAS_SKIP_NODE_TESTS").as_deref(),
        env::var_os("CI").is_some(),
    );
    assert!(
        skip,
        "{reason}. To skip these tests outside CI, set CODEATLAS_SKIP_NODE_TESTS=1."
    );
    eprintln!("{reason}; skipped because CODEATLAS_SKIP_NODE_TESTS is set");
}

/// Node, if it runs here.
pub fn node() -> Option<PathBuf> {
    let program = node_program();
    let runs = Command::new(&program)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if runs {
        return Some(program);
    }
    cannot_run(&format!("Node does not run here ({})", program.display()));
    None
}

/// The real analyzer, if Node runs and `npm ci` has installed TypeScript next to it.
pub fn analyzer() -> Option<TypeScriptResolver> {
    let node = node()?;
    let package = engine_root().join("packages/typescript-analyzer");
    if !package
        .join("node_modules/typescript/package.json")
        .is_file()
    {
        cannot_run("Run npm ci in packages/typescript-analyzer first");
        return None;
    }
    Some(TypeScriptResolver::new(AnalyzerCommand::node(
        node,
        package.join("src/main.ts"),
    )))
}

pub fn write(root: &Path, path: &str, content: &str) {
    let full = root.join(path);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, content).unwrap();
}

/// Inventory entries for `paths`. The adapter does not check hashes (the use case does), so
/// a placeholder is enough.
pub fn sources(paths: &[&str]) -> Vec<SourceFile> {
    paths
        .iter()
        .map(|p| {
            let path = RepoPath::new(*p).unwrap();
            SourceFile {
                language: Language::detect(&path).unwrap_or(Language::TypeScript),
                path,
                size_bytes: 0,
                content_hash: ContentHash::from_bytes([0; 32]),
            }
        })
        .collect()
}

#[test]
fn only_explicit_one_skips_outside_ci() {
    for value in [None, Some(""), Some("0"), Some("true"), Some("1")] {
        let setting = value.map(std::ffi::OsStr::new);
        assert_eq!(skip_allowed(setting, false), value == Some("1"));
        assert!(!skip_allowed(setting, true));
    }
}
