//! ENG-05: the parser and the TypeScript analyzer report the same module sites.
//!
//! The parser's module cases (`crates/adapters/codeatlas-parser-treesitter/tests/modules`) cover
//! every form a file can name a module in, including the ones the FND-04 fixtures do not
//! contain (`import x = require`, type `import(…)` in every type position, `require` with
//! several arguments or a comment, templates, escapes, `declare module`). Both analysers run on
//! a copy of them, and must agree on every site: its kind, its exact range, its specifier, and
//! whether it is type-only or computed. The golden graph test (`tests/graph.rs`) checks the same
//! agreement on the fixtures, where every compiler site must be corroborated.

mod semantic_support;

use std::collections::BTreeSet;
use std::fs;

use codeatlas_application::{
    ParseLimits, ParseSources, RunContext, ScanOptions, ScanRepository, SemanticResolver,
};
use codeatlas_core::{ModuleReferenceKind, ModuleTarget, UnresolvedReason};
use codeatlas_parser_treesitter::TreeSitterParser;
use codeatlas_scanner_fs::{FsSourceReader, FsSourceScanner};
use semantic_support::{analyzer, engine_root};

type Site = (String, String, String, bool, bool);

fn row(
    kind: ModuleReferenceKind,
    range: codeatlas_core::Range,
    specifier: &str,
    type_only: bool,
    computed: bool,
) -> Site {
    let kind = match kind {
        ModuleReferenceKind::Import => "import",
        ModuleReferenceKind::ReExport => "re-export",
    };
    (
        kind.to_string(),
        format!("{}-{}", range.start(), range.end()),
        specifier.to_string(),
        type_only,
        computed,
    )
}

#[test]
fn the_parser_and_the_compiler_find_the_same_module_sites() {
    let Some(resolver) = analyzer() else { return };
    let cases = engine_root().join("crates/adapters/codeatlas-parser-treesitter/tests/modules");
    let dir = tempfile::tempdir().unwrap();
    let mut copied = 0;
    for entry in fs::read_dir(&cases).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name != "README.md" {
            fs::copy(entry.path(), dir.path().join(&name)).unwrap();
            copied += 1;
        }
    }
    assert!(copied >= 4, "the module cases are missing");

    let run = RunContext::detached();
    let root = dir.path();
    let inventory = ScanRepository::new(&FsSourceScanner)
        .execute(root.to_path_buf(), &ScanOptions::default(), &run)
        .unwrap();
    let parsed = ParseSources::new(&FsSourceReader, &TreeSitterParser)
        .execute(root, &inventory, &ParseLimits::default(), &run)
        .unwrap();
    let output = resolver.resolve(root, inventory.files(), &run).unwrap();
    assert!(output.failed.is_empty(), "{:?}", output.failed);
    assert_eq!(output.files.len(), copied);

    let mut compared = 0;
    for file in &output.files {
        let compiler: BTreeSet<Site> = file
            .facts
            .modules
            .iter()
            .map(|m| {
                let computed = m.target == ModuleTarget::Unresolved(UnresolvedReason::Dynamic);
                row(m.kind, m.range, &m.specifier, m.type_only, computed)
            })
            .collect();
        let source = parsed
            .parsed
            .iter()
            .find(|p| p.path() == &file.path)
            .unwrap();
        let parser: BTreeSet<Site> = source
            .modules()
            .iter()
            .map(|m| row(m.kind, m.range, &m.specifier, m.type_only, m.computed))
            .collect();
        let only_compiler: Vec<&Site> = compiler.difference(&parser).collect();
        let only_parser: Vec<&Site> = parser.difference(&compiler).collect();
        assert!(
            only_compiler.is_empty() && only_parser.is_empty(),
            "{}\n  only the compiler: {only_compiler:#?}\n  only the parser: {only_parser:#?}",
            file.path
        );
        compared += compiler.len();
    }
    assert!(compared >= 40, "compared only {compared} sites");
}
