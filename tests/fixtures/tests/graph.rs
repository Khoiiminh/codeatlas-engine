//! ENG-05 end to end: analyse each FND-04 fixture with `AnalyzeRepository` (scan, parse,
//! TypeScript analyzer, graph) and compare the graph with its `expected.json`:
//!
//! - the nodes are exactly the golden files, symbols and external modules, with their kinds
//!   and export flags;
//! - the `contains` edges are exactly the golden symbol parents (or files);
//! - every other edge, site by site, is exactly a golden edge or unresolved reference, and its
//!   place is inside the golden `text`;
//! - every site has the evidence the precedence rules give it: imports and re-exports from
//!   both analysers (the parser corroborates every one), calls, references and heritage from
//!   the compiler, `contains` from the parser;
//! - the analysis has no diagnostics, every invariant holds, and the graph does not depend on
//!   the number of threads;
//! - mapped to the contract (`codeatlas-protocol`), every node and edge is valid against the
//!   schema.
//!
//! The analyzer needs Node and `npm ci` in `packages/typescript-analyzer`. Without them the
//! tests skip on a developer's machine and fail in CI (ADR-0014 decision 7).

mod golden_support;
mod semantic_support;

use std::collections::BTreeMap;

use codeatlas_application::{EdgeTarget, Graph, NodeKind};
use codeatlas_core::RelationKind;
use golden_support::{
    differences, fixtures, golden_keys, resolved_key, span_on_line, unresolved_key,
};
use semantic_support::{analyzer, engine_root, full_analysis};
use serde_json::{Value, json};

/// Every non-`contains` site as a golden line, with its location.
fn site_keys(graph: &Graph) -> Vec<(String, codeatlas_core::SourceLocation)> {
    let mut keys = Vec::new();
    for edge in graph.edges() {
        if edge.kind() == RelationKind::Contains {
            continue;
        }
        for site in edge.sites() {
            let line = site.location.range.start().line + 1;
            let path = site.location.path.as_str();
            let key = match edge.target() {
                EdgeTarget::Node(to) => resolved_key(
                    edge.kind().as_str(),
                    edge.source().as_str(),
                    to.as_str(),
                    path,
                    line,
                    site.type_only,
                ),
                EdgeTarget::Unresolved { specifier, reason } => unresolved_key(
                    edge.kind().as_str(),
                    edge.source().as_str(),
                    specifier,
                    reason.as_str(),
                    path,
                    line,
                ),
            };
            keys.push((key, site.location.clone()));
        }
    }
    keys
}

fn strings(values: &Value) -> Vec<String> {
    values
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn every_fixture_becomes_exactly_its_golden_graph() {
    let Some(resolver) = analyzer() else { return };
    let mut sites_compared = 0;
    for (name, expected, root) in fixtures() {
        let analysis = full_analysis(&root, &resolver, 4);
        assert!(
            analysis.diagnostics.is_empty(),
            "[{name}] {:?}",
            analysis.diagnostics
        );
        let graph = &analysis.graph;

        // Nodes, with kinds and export flags.
        let mut want_nodes: Vec<String> = Vec::new();
        for f in expected["files"].as_array().unwrap() {
            want_nodes.push(format!("file:{} file", f["path"].as_str().unwrap()));
        }
        for s in expected["symbols"].as_array().unwrap() {
            want_nodes.push(format!(
                "{} {} exported={}",
                s["id"].as_str().unwrap(),
                s["kind"].as_str().unwrap(),
                s["exported"]
            ));
        }
        for e in strings(&expected["externalModules"]) {
            want_nodes.push(format!("external:{e} external_module"));
        }
        let got_nodes: Vec<String> = graph
            .nodes()
            .iter()
            .map(|n| match n.kind() {
                NodeKind::Symbol(s) => {
                    format!("{} {} exported={}", n.id(), n.kind_name(), s.exported())
                }
                _ => format!("{} {}", n.id(), n.kind_name()),
            })
            .collect();
        let (missing, extra) = differences(&want_nodes, &got_nodes);
        assert!(
            missing.is_empty() && extra.is_empty(),
            "[{name}] nodes\n  missing: {missing:#?}\n  extra: {extra:#?}"
        );

        // `contains`: from the parent, or the file at module scope.
        let want_contains: Vec<String> = expected["symbols"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                let owner = s.get("parent").map_or_else(
                    || format!("file:{}", s["path"].as_str().unwrap()),
                    |p| p.as_str().unwrap().to_string(),
                );
                format!("{owner} -> {}", s["id"].as_str().unwrap())
            })
            .collect();
        let got_contains: Vec<String> = graph
            .edges()
            .iter()
            .filter(|e| e.kind() == RelationKind::Contains)
            .map(|e| match e.target() {
                EdgeTarget::Node(t) => format!("{} -> {t}", e.source()),
                EdgeTarget::Unresolved { .. } => unreachable!("contains is always resolved"),
            })
            .collect();
        let (missing, extra) = differences(&want_contains, &got_contains);
        assert!(
            missing.is_empty() && extra.is_empty(),
            "[{name}] contains\n  missing: {missing:#?}\n  extra: {extra:#?}"
        );

        // Every other edge, site by site.
        let golden = golden_keys(&expected);
        let mut texts: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (k, text) in &golden {
            texts.entry(k.clone()).or_default().push(text.clone());
        }
        let want: Vec<String> = golden.iter().map(|(k, _)| k.clone()).collect();
        let got_sites = site_keys(graph);
        let got: Vec<String> = got_sites.iter().map(|(k, _)| k.clone()).collect();
        let (missing, extra) = differences(&want, &got);
        assert!(
            missing.is_empty() && extra.is_empty(),
            "[{name}] edges\n  missing: {missing:#?}\n  extra: {extra:#?}"
        );
        for (key, location) in &got_sites {
            let range = location.range;
            let inside = texts[key].iter().any(|text| {
                span_on_line(&root, location.path.as_str(), range.start().line, text).is_some_and(
                    |(from, to)| from <= range.start().character && range.end().character <= to,
                )
            });
            assert!(inside, "[{name}] {key}: not inside {:?}", texts[key]);
        }
        sites_compared += got.len();

        // Evidence by the precedence rules.
        for edge in graph.edges() {
            let want: &[&str] = match edge.kind() {
                RelationKind::Contains => &["syntactic/tree-sitter"],
                RelationKind::Imports | RelationKind::Exports => {
                    &["semantic/typescript", "syntactic/tree-sitter"]
                }
                _ => &["semantic/typescript"],
            };
            for site in edge.sites() {
                let got: Vec<String> = site
                    .evidence
                    .iter()
                    .map(|e| format!("{}/{}", e.kind, e.analyzer))
                    .collect();
                assert_eq!(got, want, "[{name}] {} at {:?}", edge.id(), site.location);
            }
        }
        let modules = expected["edges"]
            .as_array()
            .unwrap()
            .iter()
            .chain(expected["unresolved"].as_array().unwrap())
            .filter(|e| matches!(e["kind"].as_str(), Some("imports" | "exports")))
            .count();
        let files = expected["files"].as_array().unwrap().len();
        let evidence = analysis.evidence;
        assert_eq!(
            (
                evidence.semantic_files,
                evidence.inferred_files,
                evidence.corroborated_sites,
                evidence.semantic_only_sites,
                evidence.unconfirmed_sites
            ),
            (files, 0, modules, 0, 0),
            "[{name}] evidence"
        );

        // The graph does not depend on the number of threads.
        assert_eq!(&full_analysis(&root, &resolver, 1).graph, graph, "[{name}]");
    }
    assert!(sites_compared >= 96, "compared only {sites_compared} sites");
}

#[test]
fn every_fixture_graph_is_valid_contract_data() {
    let Some(resolver) = analyzer() else { return };
    let bundle: Value = serde_json::from_str(
        &std::fs::read_to_string(engine_root().join("contracts/schemas/codeatlas.schema.json"))
            .unwrap(),
    )
    .unwrap();
    let validator = |definition: &str| {
        let mut schema = bundle.clone();
        schema["$ref"] = json!(format!("#/$defs/{definition}"));
        jsonschema::options()
            .should_validate_formats(true)
            .build(&schema)
            .unwrap()
    };
    let (node_schema, edge_schema) = (validator("Node"), validator("Edge"));
    for (name, _, root) in fixtures() {
        let graph = full_analysis(&root, &resolver, 4).graph;
        let (nodes, edges) = codeatlas_protocol::mapping::graph(&graph);
        assert_eq!(
            (nodes.len(), edges.len()),
            (graph.nodes().len(), graph.edges().len())
        );
        for (kind, items, schema) in [
            ("node", serde_json::to_value(&nodes).unwrap(), &node_schema),
            ("edge", serde_json::to_value(&edges).unwrap(), &edge_schema),
        ] {
            for item in items.as_array().unwrap() {
                let problems: Vec<String> = schema
                    .iter_errors(item)
                    .map(|e| format!("{e} at {}", e.instance_path()))
                    .collect();
                assert!(
                    problems.is_empty(),
                    "[{name}] {kind} {}: {problems:?}",
                    item["id"]
                );
            }
        }
        // Type-only sites say so in their evidence.
        let type_only = edges
            .iter()
            .flat_map(|e| &e.evidence)
            .filter(|e| e.detail.as_deref() == Some(codeatlas_protocol::mapping::TYPE_ONLY_DETAIL))
            .count();
        let golden_type_only = graph
            .edges()
            .iter()
            .flat_map(|e| e.sites())
            .filter(|s| s.type_only)
            .map(|s| s.evidence.len())
            .sum::<usize>();
        assert_eq!(type_only, golden_type_only, "[{name}]");
    }
}
