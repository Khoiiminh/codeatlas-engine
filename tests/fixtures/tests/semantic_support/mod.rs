//! Shared by the ENG-04 and ENG-05 tests: the analyzer of this checkout, one semantic pass, one
//! full analysis, and a resolver that is never available.

#![allow(dead_code)]

use std::env;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::Command;

use codeatlas_application::{
    Analysis, AnalyzeOptions, AnalyzeRepository, ParseLimits, ParseSources, ResolveSemantics,
    RunContext, ScanOptions, ScanRepository, SemanticError, SemanticOutput, SemanticReport,
    SemanticResolver,
};
use codeatlas_core::{AnalyzerName, SourceFile};
use codeatlas_parser_treesitter::TreeSitterParser;
use codeatlas_scanner_fs::{FsSourceReader, FsSourceScanner};
use codeatlas_semantic_typescript::{AnalyzerCommand, TypeScriptResolver};

pub fn engine_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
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

/// The analyzer of this checkout, or `None` when it cannot run here.
pub fn analyzer() -> Option<TypeScriptResolver> {
    let node = env::var_os("CODEATLAS_NODE").map_or_else(|| PathBuf::from("node"), PathBuf::from);
    let package = engine_root().join("packages/typescript-analyzer");
    let runs = Command::new(&node)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    let installed = package
        .join("node_modules/typescript/package.json")
        .is_file();
    if !(runs && installed) {
        cannot_run("Install Node and run npm ci in packages/typescript-analyzer first");
        return None;
    }
    Some(TypeScriptResolver::new(AnalyzerCommand::node(
        node,
        package.join("src/main.ts"),
    )))
}

/// Scan, parse and resolve `root`, on four threads.
pub fn analyse(root: &Path, resolver: &TypeScriptResolver) -> SemanticReport {
    let run = RunContext::detached().with_workers(NonZeroUsize::new(4).unwrap());
    let inventory = ScanRepository::new(&FsSourceScanner)
        .execute(root.to_path_buf(), &ScanOptions::default(), &run)
        .unwrap();
    let parsed = ParseSources::new(&FsSourceReader, &TreeSitterParser)
        .execute(root, &inventory, &ParseLimits::default(), &run)
        .unwrap();
    assert!(parsed.failed.is_empty(), "{:?}", parsed.failed);
    ResolveSemantics::new(resolver)
        .execute(root, &inventory, &parsed, &run)
        .unwrap()
}

/// The whole analysis of `root` (ENG-05), on `workers` threads.
pub fn full_analysis(root: &Path, resolver: &dyn SemanticResolver, workers: usize) -> Analysis {
    let run = RunContext::detached().with_workers(NonZeroUsize::new(workers).unwrap());
    AnalyzeRepository::new(
        &FsSourceScanner,
        &FsSourceReader,
        &TreeSitterParser,
        resolver,
    )
    .execute(root, &AnalyzeOptions::default(), &run)
    .unwrap()
}

/// A semantic resolver that cannot run, as when Node is missing.
pub struct Unavailable;

impl SemanticResolver for Unavailable {
    fn analyzer(&self) -> AnalyzerName {
        AnalyzerName::new("typescript").unwrap()
    }

    fn resolve(
        &self,
        _: &Path,
        _: &[SourceFile],
        _: &RunContext<'_>,
    ) -> Result<SemanticOutput, SemanticError> {
        Err(SemanticError::Unavailable("no Node.js runtime".into()))
    }
}

#[test]
fn only_explicit_one_skips_outside_ci() {
    for value in [None, Some(""), Some("0"), Some("true"), Some("1")] {
        let setting = value.map(std::ffi::OsStr::new);
        assert_eq!(skip_allowed(setting, false), value == Some("1"));
        assert!(!skip_allowed(setting, true));
    }
}
