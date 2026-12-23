//! ENG-04 with the real analyzer (`packages/typescript-analyzer`) on small repositories built
//! in a temporary folder: positions, deep import chains, configuration problems and unreadable
//! files. What the facts mean, with symbol ids, is tested end to end in `tests/fixtures`.

mod support;

use std::collections::BTreeSet;
use std::path::Path;

use codeatlas_application::{RunContext, SemanticFailureReason, SemanticOutput, SemanticResolver};
use codeatlas_core::{
    DeclarationSite, ModuleTarget, Position, Range, ReferenceKind, ReferenceTarget, RepoPath,
};
use codeatlas_semantic_typescript::{AnalyzerSettings, TypeScriptResolver};
use support::{analyzer, sources, write};

#[test]
fn compiler_host_limits_jsdoc_parsing_to_type_errors() {
    // J5 (muts2-t22): deleting the host policy caused a missing file result in the
    // recorded bounded-heap experiment. Assert the policy itself: a fixed heap
    // threshold would depend on the runtime and platform.
    let Some(_) = analyzer() else { return };
    let script = r#"
import assert from 'node:assert/strict';
import ts from 'typescript';
import { createAnalysisHost } from './src/analysis/host.ts';
import { Inventory, toSlashes } from './src/analysis/inventory.ts';

const literal = String.raw`/tmp/one\two`;
assert.equal(toSlashes(literal, 'linux'), literal);
assert.equal(toSlashes(literal, 'win32'), '/tmp/one/two');
const { host } = createAnalysisHost({}, new Inventory(process.cwd(), []), new Map());
assert.equal(
    host.jsDocParsingMode,
    ts.JSDocParsingMode.ParseForTypeErrors,
    'J5: the compiler host must explicitly use ParseForTypeErrors for JSDoc parsing',
);
"#;
    run_host_check(script);
}

#[test]
fn scanned_ceiling_bounds_reads_and_allocations_in_both_host_methods() {
    let Some(_) = analyzer() else { return };
    run_host_check(
        r#"
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { syncBuiltinESMExports } from 'node:module';
import ts from 'typescript';
import { createAnalysisHost } from './src/analysis/host.ts';
import { Inventory } from './src/analysis/inventory.ts';

// Use a real, longer file. For growth, return the old metadata while
// leaving the actual bytes readable through the same descriptor.
const limit = 8;
assert.ok(fs.statSync('package.json').size > limit + 1);
const inventory = new Inventory(process.cwd(), [{path:'package.json', sizeBytes:limit}]);
const name = inventory.files[0].fileName;
const { openSync, fstatSync, readSync, closeSync, readFileSync } = fs;
let fd, grew, consumed, closes, allocations, fullReads;
fs.openSync = (...args) => (fd = openSync(...args));
fs.fstatSync = n => {
    const stat = fstatSync(n);
    if (grew && n === fd) stat.size = limit;
    return stat;
};
fs.readSync = (n,...args) => {
    const count = readSync(n,...args);
    if (n === fd) consumed += count;
    return count;
};
fs.readFileSync = (...args) => { fullReads++; return readFileSync(...args); };
fs.closeSync = n => { if (n === fd) closes++; closeSync(n); };
syncBuiltinESMExports();
for (const key of ['alloc', 'allocUnsafe', 'allocUnsafeSlow']) {
    const allocate = Buffer[key];
    Buffer[key] = (size,...args) => { allocations.push(size); return allocate(size,...args); };
}
for (grew of [false,true]) {
    for (const method of ['readFile','getSourceFile']) {
        allocations = [];
        consumed = closes = fullReads = 0;
        const {host, reads} = createAnalysisHost({}, inventory, new Map());
        const result = host[method](name, ts.ScriptTarget.Latest);
        const observed = {consumed, closes, fullReads, allocations: [...allocations]};
        assert.equal(result, undefined);
        if (method === 'getSourceFile') assert.match(reads.get('package.json').error, /scanned size/);
        assert.deepEqual(observed, {
            consumed: grew ? limit + 1 : 0, closes: 1, fullReads: 0,
            allocations: grew ? [limit, 1] : [],
        }, method);
    }
}
"#,
    );
}

fn run_host_check(script: &str) {
    let mut child = std::process::Command::new(support::node_program())
        .current_dir(support::engine_root().join("packages/typescript-analyzer"))
        .args(["--input-type=module", "--eval", script])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("start Node for the compiler host check");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if child
            .try_wait()
            .expect("poll compiler host check")
            .is_some()
        {
            break;
        }
        if std::time::Instant::now() >= deadline {
            child.kill().expect("stop timed-out compiler host check");
            let output = child.wait_with_output().expect("reap compiler host check");
            panic!(
                "compiler host check timed out after 15 seconds: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let output = child
        .wait_with_output()
        .expect("collect compiler host check");
    assert!(
        output.status.success(),
        "compiler host check failed ({}):\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn run(resolver: &TypeScriptResolver, root: &Path, files: &[&str]) -> SemanticOutput {
    let mut scanned = sources(files);
    for file in &mut scanned {
        file.size_bytes = root
            .join(file.path.as_str())
            .metadata()
            .map_or(0, |m| m.len());
    }
    resolver
        .resolve(root, &scanned, &RunContext::detached())
        .unwrap()
}

fn range(sl: u32, sc: u32, el: u32, ec: u32) -> Range {
    Range::new(Position::new(sl, sc), Position::new(el, ec)).unwrap()
}

fn file<'a>(output: &'a SemanticOutput, path: &str) -> &'a codeatlas_application::ResolvedFile {
    output
        .files
        .iter()
        .find(|f| f.path.as_str() == path)
        .unwrap_or_else(|| panic!("no result for {path}: {:?}", output.failed))
}

#[test]
fn positions_use_utf16_characters_and_the_engines_line_breaks() {
    let Some(resolver) = analyzer() else { return };
    let dir = tempfile::tempdir().unwrap();
    // A byte order mark (not counted), CRLF, characters outside the BMP (two UTF-16 units each),
    // U+2028 inside a string (not a line break for the engine, unlike TypeScript), and a lone CR.
    write(
        dir.path(),
        "a.ts",
        "\u{feff}import { f } from \"./b\";\r\nconst s = \"😀😀\"; f();\r\nconst t = \"x\u{2028}y\"; f();\nf();\rf();\n",
    );
    write(dir.path(), "b.ts", "export function f() {}\n");
    let output = run(&resolver, dir.path(), &["a.ts", "b.ts"]);
    assert!(output.failed.is_empty(), "{:?}", output.failed);
    let a = file(&output, "a.ts");
    assert_eq!(a.facts.modules.len(), 1);
    assert_eq!(a.facts.modules[0].range, range(0, 18, 0, 23));
    assert_eq!(
        a.facts.modules[0].target,
        ModuleTarget::File(RepoPath::new("b.ts").unwrap())
    );
    let calls: Vec<Range> = a
        .facts
        .references
        .iter()
        .inspect(|r| {
            assert_eq!(r.kind, ReferenceKind::Call);
            assert_eq!(
                r.target,
                ReferenceTarget::Declarations(vec![DeclarationSite {
                    path: RepoPath::new("b.ts").unwrap(),
                    name_start: Position::new(0, 16),
                }])
            );
        })
        .map(|r| r.range)
        .collect();
    assert_eq!(
        calls,
        [
            range(1, 18, 1, 19),
            range(2, 17, 2, 18),
            range(3, 0, 3, 1),
            range(4, 0, 4, 1)
        ]
    );
}

#[test]
fn only_declarations_that_could_be_symbols_are_reported() {
    // A parameter property is a class member, so it could be a symbol; a plain parameter
    // (`x`, `n`) could not, so a reference to it is not reported (references.ts, header).
    let Some(resolver) = analyzer() else { return };
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "a.ts",
        "export function keep(n: number) { return n; }
export class C {
    constructor(x: number, public z: number) {
        keep(x);
        keep(z);
    }
}
",
    );
    let output = run(&resolver, dir.path(), &["a.ts"]);
    assert!(output.failed.is_empty(), "{:?}", output.failed);
    let site = |line, character| {
        ReferenceTarget::Declarations(vec![DeclarationSite {
            path: RepoPath::new("a.ts").unwrap(),
            name_start: Position::new(line, character),
        }])
    };
    let mut got: Vec<_> = file(&output, "a.ts")
        .facts
        .references
        .iter()
        .map(|r| (r.kind, r.range, r.target.clone()))
        .collect();
    got.sort_by_key(|(_, range, _)| range.start());
    assert_eq!(
        got,
        [
            (ReferenceKind::Call, range(3, 8, 3, 12), site(0, 16)),
            (ReferenceKind::Call, range(4, 8, 4, 12), site(0, 16)),
            (ReferenceKind::Reference, range(4, 13, 4, 14), site(2, 34)),
        ]
    );
}

/// `c0000.ts` imports `c0001.ts`, which imports `c0002.ts`, and so on: the type of each `box`
/// needs the type of the next one, so the checker recurses once per file.
fn chain(root: &Path, length: usize) -> Vec<String> {
    let mut names = Vec::new();
    for i in 0..length {
        let name = format!("c{i:04}.ts");
        let text = if i + 1 == length {
            "export const box = { depth: 0 };\n".to_string()
        } else {
            format!(
                "import {{ box as next }} from \"./c{:04}\";\nexport const box = {{ next, depth: next.depth + 1 }};\nexport function read(): number {{\n    return box.next.depth;\n}}\n",
                i + 1
            )
        };
        write(root, &name, &text);
        names.push(name);
    }
    names
}

#[test]
fn a_3000_file_import_chain_does_not_overflow_the_stack() {
    let Some(resolver) = analyzer() else { return };
    let dir = tempfile::tempdir().unwrap();
    let names = chain(dir.path(), 3000);
    let files: Vec<&str> = names.iter().map(String::as_str).collect();
    let output = run(&resolver, dir.path(), &files);
    assert!(
        output.failed.is_empty(),
        "{} failed, first: {:?}",
        output.failed.len(),
        output.failed.first()
    );
    assert_eq!(output.files.len(), 3000);
    // c0000.ts imports c0001.ts.
    assert_eq!(
        file(&output, "c0000.ts").facts.modules[0].target,
        ModuleTarget::File(RepoPath::new("c0001.ts").unwrap())
    );

    // The stack is what makes it work: on the default thread stack, the checker overflows.
    let small = resolver.with_settings(AnalyzerSettings {
        stack_size_mb: Some(1),
        ..AnalyzerSettings::default()
    });
    let output = run(&small, dir.path(), &files);
    assert!(!output.failed.is_empty(), "expected a stack overflow");
    // Every file is reported exactly once, the one that TypeScript failed on included, and the
    // error names it.
    let reported: BTreeSet<&str> = output
        .files
        .iter()
        .map(|f| f.path.as_str())
        .chain(output.failed.iter().map(|f| f.path.as_str()))
        .collect();
    assert_eq!(reported, files.iter().copied().collect());
    assert_eq!(output.files.len() + output.failed.len(), files.len());
    let first = &output.failed[0];
    assert!(
        matches!(
            &first.reason,
            SemanticFailureReason::AnalyzerFailed(m)
                if m.contains(&format!("TypeScript failed in {}:", first.path))
        ),
        "{first:?}"
    );
    assert!(
        output.failed.iter().all(|f| matches!(
            &f.reason,
            SemanticFailureReason::AnalyzerFailed(m) if m.contains("RangeError")
        )),
        "{:?}",
        output.failed.first()
    );
}

#[test]
fn configuration_problems_are_reported_and_the_files_still_analysed() {
    let Some(resolver) = analyzer() else { return };
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "tsconfig.json",
        "{\n  \"compilerOptions\": {\n    \"strictt\": true\n  }\n}\n",
    );
    write(dir.path(), "a.ts", "import { b } from \"./b\";\nb();\n");
    write(dir.path(), "b.ts", "export function b() {}\n");
    let output = run(&resolver, dir.path(), &["a.ts", "b.ts"]);
    assert!(output.failed.is_empty(), "{:?}", output.failed);
    assert_eq!(output.files.len(), 2);
    assert_eq!(output.problems.len(), 1, "{:?}", output.problems);
    let problem = &output.problems[0];
    assert!(problem.message.contains("strictt"), "{}", problem.message);
    let location = problem.location.as_ref().unwrap();
    assert_eq!(location.path.as_str(), "tsconfig.json");
    assert_eq!(location.range.start().line, 2);
}

#[test]
fn a_problem_outside_the_repository_has_no_location_in_it() {
    let Some(resolver) = analyzer() else { return };
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "outer/base.json",
        "{ \"compilerOptions\": { \"bogusOption\": true } }\n",
    );
    write(
        dir.path(),
        "repo/tsconfig.json",
        "{ \"extends\": \"../outer/base.json\" }\n",
    );
    write(dir.path(), "repo/a.ts", "export const a = 1;\n");
    let output = run(&resolver, &dir.path().join("repo"), &["a.ts"]);
    assert_eq!(output.files.len(), 1);
    assert_eq!(output.problems.len(), 1, "{:?}", output.problems);
    let problem = &output.problems[0];
    assert!(
        problem.message.contains("bogusOption"),
        "{}",
        problem.message
    );
    assert_eq!(problem.location, None);
}

#[test]
fn a_file_that_cannot_be_read_fails_alone() {
    let Some(resolver) = analyzer() else { return };
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.ts", "export const a = 1;\n");
    let output = run(&resolver, dir.path(), &["a.ts", "gone.ts"]);
    assert_eq!(output.files.len(), 1);
    assert_eq!(output.failed.len(), 1);
    assert_eq!(output.failed[0].path.as_str(), "gone.ts");
    assert!(
        matches!(
            output.failed[0].reason,
            SemanticFailureReason::Unreadable(_)
        ),
        "{:?}",
        output.failed[0]
    );
    assert!(output.peak_memory_bytes.is_some_and(|b| b > 1_000_000));
}

#[test]
fn growth_past_the_scanned_size_is_reported_before_analysis() {
    let Some(resolver) = analyzer() else { return };
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "a.ts", "export const value = 1;");
    let mut scanned = sources(&["a.ts"]);
    scanned[0].size_bytes = 4;
    let result = resolver
        .resolve(dir.path(), &scanned, &RunContext::detached())
        .unwrap();
    assert!(result.files.is_empty());
    assert_eq!(result.failed.len(), 1);
    assert_eq!(result.failed[0].path.as_str(), "a.ts");
    assert!(
        matches!(&result.failed[0].reason, SemanticFailureReason::Unreadable(message) if message.contains("scanned size"))
    );
}

#[cfg(unix)]
#[test]
fn a_literal_backslash_in_a_native_root_is_not_a_directory_separator() {
    let Some(resolver) = analyzer() else { return };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join(r"one\two");
    write(
        &root,
        "tsconfig.json",
        r#"{"compilerOptions":{"paths":{"@local":["./real.ts"]}},"include":["*.ts"]}"#,
    );
    write(
        &root,
        "a.ts",
        "import { f } from '@local'; import './real'; f();",
    );
    write(&root, "real.ts", "export function f() {}");
    write(dir.path(), "one/two/a.ts", "import './wrong';");
    write(dir.path(), "one/two/real.ts", "export const wrong = 2;");
    write(dir.path(), "one/two/tsconfig.json", r#"{"files":["a.ts"]}"#);
    let output = run(&resolver, &root, &["a.ts", "real.ts"]);
    assert_eq!(output.files.len(), 2, "{:?}", output.failed);
    assert!(output.failed.is_empty());
    let facts = &file(&output, "a.ts").facts;
    assert_eq!(facts.modules.len(), 2);
    for (site, specifier) in facts.modules.iter().zip(["@local", "./real"]) {
        assert_eq!(site.specifier, specifier);
        assert_eq!(
            site.target,
            ModuleTarget::File(RepoPath::new("real.ts").unwrap())
        );
    }
    assert_eq!(facts.references.len(), 1);
    assert_eq!(
        facts.references[0].target,
        ReferenceTarget::Declarations(vec![DeclarationSite {
            path: RepoPath::new("real.ts").unwrap(),
            name_start: Position::new(0, 16)
        },])
    );
}
