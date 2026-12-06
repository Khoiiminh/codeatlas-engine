//! ENG-04 end to end: scan each FND-04 fixture, parse it, resolve it with the TypeScript
//! analyzer through the `ResolveSemantics` use case, and compare the relationships with the
//! `edges` and `unresolved` lists of its `expected.json`: the same kinds, sources, targets,
//! files, lines, type-only flags, specifiers and reasons, and nothing more or less. Each
//! relationship must also point at the name or specifier inside the golden `text` on its line,
//! and the external modules must be exactly `externalModules`.
//!
//! The analyzer needs Node and `npm ci` in `packages/typescript-analyzer`. Without them the
//! test fails, unless CODEATLAS_SKIP_NODE_TESTS=1 skips it outside CI (ADR-0017).

mod golden_support;
mod semantic_support;

use std::collections::BTreeMap;

use codeatlas_core::{Endpoint, RelationTarget, Relationship};
use golden_support::{fixtures, golden_keys, resolved_key, span_on_line, unresolved_key};
use semantic_support::{analyse, analyzer};

/// A relationship in the golden file's terms: one line of `edges` or of `unresolved`.
fn key(r: &Relationship) -> String {
    let line = r.location.range.start().line + 1;
    let path = r.location.path.as_str();
    let kind = r.kind.as_str();
    let from = r.from.id();
    match &r.target {
        RelationTarget::Resolved(to) => {
            resolved_key(kind, &from, &to.id(), path, line, r.type_only)
        }
        RelationTarget::Unresolved { specifier, reason } => {
            unresolved_key(kind, &from, specifier, reason.as_str(), path, line)
        }
    }
}

#[test]
fn every_fixture_relationship_is_resolved_exactly() {
    let Some(resolver) = analyzer() else { return };
    let mut compared = 0;
    for (name, expected, root) in fixtures() {
        let report = analyse(&root, &resolver);
        assert_eq!(report.unavailable, None, "[{name}]");
        assert!(report.failed.is_empty(), "[{name}] {:?}", report.failed);
        assert!(report.problems.is_empty(), "[{name}] {:?}", report.problems);

        let mut got: BTreeMap<String, Vec<&Relationship>> = BTreeMap::new();
        for r in &report.relationships {
            got.entry(key(r)).or_default().push(r);
        }
        let mut want: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (k, text) in golden_keys(&expected) {
            want.entry(k).or_default().push(text);
        }
        let mut missing = Vec::new();
        let mut extra = Vec::new();
        for (k, texts) in &want {
            let n = got.get(k).map_or(0, Vec::len);
            if n < texts.len() {
                missing.push(format!("{k} [{}x]", texts.len() - n));
            }
        }
        for (k, rels) in &got {
            let n = want.get(k).map_or(0, Vec::len);
            if rels.len() > n {
                extra.push(format!("{k} [{}x]", rels.len() - n));
            }
        }
        assert!(
            missing.is_empty() && extra.is_empty(),
            "[{name}]\n  missing:\n    {}\n  extra:\n    {}",
            missing.join("\n    "),
            extra.join("\n    ")
        );

        // Every relationship points into the golden text on its line.
        for (k, rels) in &got {
            let texts = &want[k];
            for r in rels {
                let range = r.location.range;
                assert_eq!(range.start().line, range.end().line, "[{name}] {k}");
                let inside = texts.iter().any(|text| {
                    span_on_line(&root, r.location.path.as_str(), range.start().line, text)
                        .is_some_and(|(from, to)| {
                            from <= range.start().character && range.end().character <= to
                        })
                });
                assert!(
                    inside,
                    "[{name}] {k}: {}..{} is not inside {texts:?}",
                    range.start(),
                    range.end()
                );
            }
        }

        let mut externals: Vec<String> = report
            .relationships
            .iter()
            .filter_map(|r| match &r.target {
                RelationTarget::Resolved(Endpoint::External(s)) => Some(s.clone()),
                _ => None,
            })
            .collect();
        externals.sort();
        externals.dedup();
        let mut want_externals: Vec<String> = expected["externalModules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        want_externals.sort();
        assert_eq!(externals, want_externals, "[{name}] external modules");
        compared += report.relationships.len();
    }
    assert!(
        compared >= 96,
        "expected the fixture relationships, compared {compared}"
    );
}
