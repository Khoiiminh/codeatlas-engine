//! ENG-05 fallback: analyse each FND-04 fixture as if Node were missing. The graph must still
//! hold every file, symbol and `contains` edge, and every import and re-export site the
//! compiler would report, with targets inferred by the language-neutral rules
//! (`codeatlas_core::resolution`) and labelled `inferred` (or `syntactic` for a computed
//! specifier). Calls, references and heritage clauses need the compiler, so there are none, and
//! one `CA2001` warning says so.
//!
//! Where the inferred target differs from the compiler's, the difference is listed below with
//! the reason, so the fallback's limits are known and any change to them shows up here. Of the
//! 63 golden import and re-export sites, the fallback answers 52 exactly like the compiler
//! (every relative path, package, built-in, JSON module, missing module and computed
//! specifier). The other 11 need the configuration the fallback does not read.

mod golden_support;
mod semantic_support;

use codeatlas_application::EdgeTarget;
use codeatlas_core::{EvidenceKind, RelationKind};
use golden_support::{differences, fixtures, resolved_key, unresolved_key};
use semantic_support::{Unavailable, full_analysis};

/// Golden module sites the fallback answers differently: (fixture, compiler, fallback).
const KNOWN_DIFFERENCES: &[(&str, &str, &str)] = &[
    // A workspace package looks like an installed one; the compiler follows the `paths` entry
    // to its source.
    (
        "monorepo",
        "imports file:packages/app/src/audit-logger.ts -> file:packages/shared/src/index.ts at packages/app/src/audit-logger.ts:1",
        "imports file:packages/app/src/audit-logger.ts -> external:@mono/shared at packages/app/src/audit-logger.ts:1",
    ),
    (
        "monorepo",
        "imports file:packages/app/src/main.mts -> file:packages/shared/src/index.ts at packages/app/src/main.mts:1",
        "imports file:packages/app/src/main.mts -> external:@mono/shared at packages/app/src/main.mts:1",
    ),
    (
        "monorepo",
        "imports file:packages/web/src/main.ts -> file:packages/shared/src/index.ts at packages/web/src/main.ts:1",
        "imports file:packages/web/src/main.ts -> external:@mono/shared at packages/web/src/main.ts:1",
    ),
    // `@/…` is a `paths` alias: only the project's configuration says where it leads.
    (
        "monorepo",
        "imports file:packages/app/src/main.mts -> file:packages/app/src/lib/format.ts at packages/app/src/main.mts:2",
        "imports file:packages/app/src/main.mts -> ? @/lib/format (not_found) at packages/app/src/main.mts:2",
    ),
    (
        "monorepo",
        "imports file:packages/web/src/main.ts -> file:packages/web/src/mount.ts at packages/web/src/main.ts:2",
        "imports file:packages/web/src/main.ts -> ? @/mount (not_found) at packages/web/src/main.ts:2",
    ),
    (
        "monorepo",
        "imports file:packages/web/src/main.ts -> file:packages/web/src/lib/format.ts at packages/web/src/main.ts:3",
        "imports file:packages/web/src/main.ts -> ? @/lib/format (not_found) at packages/web/src/main.ts:3",
    ),
    (
        "synchrostream",
        "imports file:web/src/app/party/[roomCode]/page.tsx -> file:web/src/features/party/ui/party-room-view.tsx at web/src/app/party/[roomCode]/page.tsx:1",
        "imports file:web/src/app/party/[roomCode]/page.tsx -> ? @/features/party/ui/party-room-view (not_found) at web/src/app/party/[roomCode]/page.tsx:1",
    ),
    (
        "synchrostream",
        "imports file:web/src/app/party/[roomCode]/page.tsx -> file:web/src/shared/ui/legacy-banner.jsx at web/src/app/party/[roomCode]/page.tsx:2",
        "imports file:web/src/app/party/[roomCode]/page.tsx -> ? @/shared/ui/legacy-banner (not_found) at web/src/app/party/[roomCode]/page.tsx:2",
    ),
    (
        "synchrostream",
        "imports file:web/src/features/party/api/party-api.ts -> file:web/src/shared/lib/http.ts at web/src/features/party/api/party-api.ts:1",
        "imports file:web/src/features/party/api/party-api.ts -> ? @/shared/lib/http (not_found) at web/src/features/party/api/party-api.ts:1",
    ),
    (
        "synchrostream",
        "imports file:web/src/features/party/ui/party-room-view.tsx -> file:web/src/shared/ui/index.ts at web/src/features/party/ui/party-room-view.tsx:2",
        "imports file:web/src/features/party/ui/party-room-view.tsx -> ? @/shared/ui (not_found) at web/src/features/party/ui/party-room-view.tsx:2",
    ),
    (
        "synchrostream",
        "imports file:web/src/features/party/ui/playback-controls.tsx -> file:web/src/shared/lib/index.ts at web/src/features/party/ui/playback-controls.tsx:1",
        "imports file:web/src/features/party/ui/playback-controls.tsx -> ? @/shared/lib (not_found) at web/src/features/party/ui/playback-controls.tsx:1",
    ),
];

#[test]
fn without_the_compiler_imports_are_inferred_and_nothing_else_is_guessed() {
    let mut differ = Vec::new();
    for (name, expected, root) in fixtures() {
        let analysis = full_analysis(&root, &Unavailable, 4);
        let codes: Vec<String> = analysis
            .diagnostics
            .iter()
            .map(|d| d.code.to_string())
            .collect();
        assert_eq!(codes, ["CA2001"], "[{name}]");
        assert_eq!(analysis.evidence.semantic_files, 0);

        let symbols = expected["symbols"].as_array().unwrap().len();
        let files = expected["files"].as_array().unwrap().len();
        let stats = analysis.graph.stats();
        assert_eq!((stats.files, stats.symbols), (files, symbols), "[{name}]");

        let mut got = Vec::new();
        for edge in analysis.graph.edges() {
            match edge.kind() {
                RelationKind::Contains => continue,
                RelationKind::Imports | RelationKind::Exports => {}
                other => panic!(
                    "[{name}] a {other} edge without the compiler: {}",
                    edge.id()
                ),
            }
            for site in edge.sites() {
                let line = site.location.range.start().line + 1;
                let path = site.location.path.as_str();
                let (key, evidence) = match edge.target() {
                    EdgeTarget::Node(to) => (
                        resolved_key(
                            edge.kind().as_str(),
                            edge.source().as_str(),
                            to.as_str(),
                            path,
                            line,
                            site.type_only,
                        ),
                        EvidenceKind::Inferred,
                    ),
                    EdgeTarget::Unresolved { specifier, reason } => (
                        unresolved_key(
                            edge.kind().as_str(),
                            edge.source().as_str(),
                            specifier,
                            reason.as_str(),
                            path,
                            line,
                        ),
                        if reason.as_str() == "dynamic" {
                            EvidenceKind::Syntactic
                        } else {
                            EvidenceKind::Inferred
                        },
                    ),
                };
                let kinds: Vec<EvidenceKind> = site.evidence.iter().map(|e| e.kind).collect();
                assert_eq!(kinds, [evidence], "[{name}] {key}");
                got.push(key);
            }
        }
        let want: Vec<String> = golden_support::golden_keys(&expected)
            .into_iter()
            .map(|(k, _)| k)
            .filter(|k| k.starts_with("imports ") || k.starts_with("exports "))
            .collect();
        let (missing, extra) = differences(&want, &got);
        for m in &missing {
            differ.push(format!("[{name}] compiler: {m}"));
        }
        for e in &extra {
            differ.push(format!("[{name}] fallback: {e}"));
        }
    }
    let known: Vec<String> = KNOWN_DIFFERENCES
        .iter()
        .flat_map(|(fixture, compiler, fallback)| {
            [
                format!("[{fixture}] compiler: {compiler} [1x]"),
                format!("[{fixture}] fallback: {fallback} [1x]"),
            ]
        })
        .collect();
    let mut differ_sorted = differ.clone();
    differ_sorted.sort();
    let mut known_sorted = known;
    known_sorted.sort();
    assert_eq!(
        differ_sorted,
        known_sorted,
        "differences:\n{}",
        differ.join("\n")
    );
}
