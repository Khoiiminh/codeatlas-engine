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
//!   schema, and says what the golden file says. A wrong value can be valid, so this does not
//!   compare the wire data with the engine's own graph.
//!
//! The analyzer needs Node and `npm ci` in `packages/typescript-analyzer`. Without them the
//! tests fail, unless CODEATLAS_SKIP_NODE_TESTS=1 skips them outside CI (ADR-0017).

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
    // The golden files of `synchrostream` (89 edges, 7 unresolved) and `monorepo` (27 and 1).
    assert!(
        sites_compared >= 124,
        "compared only {sites_compared} sites"
    );
}

/// The wire value `at`, for example `/location/path`.
fn text<'a>(item: &'a Value, at: &str) -> &'a str {
    item.pointer(at)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("no text at {at} in {item}"))
}

fn number(item: &Value, at: &str) -> u32 {
    let value = item.pointer(at).and_then(Value::as_u64);
    value.unwrap_or_else(|| panic!("no number at {at} in {item}")) as u32
}

#[test]
fn the_wire_data_says_exactly_what_the_golden_file_says() {
    let Some(resolver) = analyzer() else { return };
    for (name, expected, root) in fixtures() {
        let graph = full_analysis(&root, &resolver, 4).graph;
        let (nodes, edges) = codeatlas_protocol::mapping::graph(&graph);
        let nodes = serde_json::to_value(nodes).unwrap();
        let edges = serde_json::to_value(edges).unwrap();
        let languages: BTreeMap<&str, &str> = expected["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (text(f, "/path"), text(f, "/language")))
            .collect();

        // Nodes, rebuilt from the golden lists.
        let mut want: Vec<String> = languages
            .iter()
            .map(|(path, language)| {
                let name = path.rsplit('/').next().unwrap();
                format!("file:{path} file {name} {language} in {path}")
            })
            .collect();
        want.extend(
            strings(&expected["externalModules"])
                .iter()
                .map(|e| format!("external:{e} external_module {e}")),
        );
        let golden_symbols = expected["symbols"].as_array().unwrap();
        want.extend(golden_symbols.iter().map(|s| {
            let (id, path) = (text(s, "/id"), text(s, "/path"));
            let qualified = id.split_once('#').unwrap().1;
            format!(
                "{id} {} {} {} in {path} as {qualified} exported={}",
                text(s, "/kind"),
                text(s, "/name"),
                languages[path],
                s["exported"]
            )
        }));
        let got: Vec<String> = nodes
            .as_array()
            .unwrap()
            .iter()
            .map(|n| {
                let mut line = format!(
                    "{} {} {}",
                    text(n, "/id"),
                    text(n, "/kind"),
                    text(n, "/name")
                );
                if n.get("language").is_some() {
                    line += &format!(" {} in {}", text(n, "/language"), text(n, "/location/path"));
                }
                if n.get("qualifiedName").is_some() {
                    line += &format!(
                        " as {} exported={}",
                        text(n, "/qualifiedName"),
                        n["exported"]
                    );
                }
                line
            })
            .collect();
        let (missing, extra) = differences(&want, &got);
        assert!(
            missing.is_empty() && extra.is_empty(),
            "[{name}] nodes\n  missing: {missing:#?}\n  extra: {extra:#?}"
        );

        // Where they are: a file as a whole, and a symbol around its golden line.
        let lines: BTreeMap<&str, u32> = golden_symbols
            .iter()
            .map(|s| (text(s, "/id"), number(s, "/line")))
            .collect();
        for node in nodes.as_array().unwrap() {
            let id = text(node, "/id");
            let span = |at: &str| number(node, &format!("/location/range/{at}"));
            if let Some(line) = lines.get(id) {
                let declared = span("start/line") + 1..=span("end/line") + 1;
                assert!(
                    declared.contains(line),
                    "[{name}] {id}: line {line} not in {declared:?}"
                );
            } else if let Some(path) = id.strip_prefix("file:") {
                let source = std::fs::read_to_string(root.join(path)).unwrap();
                let source = source.strip_prefix('\u{feff}').unwrap_or(&source);
                let last = source.rsplit('\n').next().unwrap();
                let end = (
                    source.matches('\n').count() as u32,
                    last.encode_utf16().count() as u32,
                );
                assert_eq!(
                    (span("start/line"), span("start/character")),
                    (0, 0),
                    "{id}"
                );
                assert_eq!(
                    (span("end/line"), span("end/character")),
                    end,
                    "[{name}] {id}"
                );
                assert_eq!(text(node, "/contentHash").len(), 64, "{id}");
            }
        }

        // Every piece of evidence, by analyser, as a golden line.
        let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for edge in edges.as_array().unwrap() {
            let (kind, source) = (text(edge, "/kind"), text(edge, "/source"));
            assert_eq!(text(edge, "/id").split(':').nth(1), Some(kind));
            for evidence in edge["evidence"].as_array().unwrap() {
                let by = format!(
                    "{}/{}",
                    text(evidence, "/kind"),
                    text(evidence, "/analyzer")
                );
                let path = text(evidence, "/location/path");
                let line = number(evidence, "/location/range/start/line") + 1;
                let type_only = match evidence.get("detail").and_then(Value::as_str) {
                    None => false,
                    Some("Type-only: erased at run time.") => true,
                    Some(other) => panic!("[{name}] unexpected detail {other:?}"),
                };
                let key = if text(edge, "/resolution") == "resolved" {
                    assert!(edge.get("unresolved").is_none());
                    let target = text(edge, "/target");
                    if kind == "contains" {
                        format!("contains {source} -> {target} in {path}")
                    } else {
                        resolved_key(kind, source, target, path, line, type_only)
                    }
                } else {
                    assert!(edge.get("target").is_none());
                    let specifier = text(edge, "/unresolved/specifier");
                    let reason = text(edge, "/unresolved/reason");
                    unresolved_key(kind, source, specifier, reason, path, line)
                };
                found.entry(by).or_default().push(key);
            }
        }
        let compiler: Vec<String> = golden_keys(&expected).into_iter().map(|(k, _)| k).collect();
        let mut parser: Vec<String> = compiler
            .iter()
            .filter(|k| k.starts_with("imports ") || k.starts_with("exports "))
            .cloned()
            .collect();
        parser.extend(golden_symbols.iter().map(|s| {
            let (id, path) = (text(s, "/id"), text(s, "/path"));
            let file = format!("file:{path}");
            let owner = s
                .get("parent")
                .map_or(file.as_str(), |p| p.as_str().unwrap());
            format!("contains {owner} -> {id} in {path}")
        }));
        let analysers: Vec<&str> = found.keys().map(String::as_str).collect();
        assert_eq!(
            analysers,
            ["semantic/typescript", "syntactic/tree-sitter"],
            "[{name}]"
        );
        for (by, want) in [
            ("semantic/typescript", compiler),
            ("syntactic/tree-sitter", parser),
        ] {
            let (missing, extra) = differences(&want, &found[by]);
            assert!(
                missing.is_empty() && extra.is_empty(),
                "[{name}] {by}\n  missing: {missing:#?}\n  extra: {extra:#?}"
            );
        }
    }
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

#[path = "sqlite_support/bridge.rs"]
mod bridge;

#[test]
fn current_analysis_graphs_preserve_every_mapped_node_edge_and_evidence_after_reopen() {
    use app::SnapshotStore;
    use codeatlas_application::{RunContext, storage as app};
    use codeatlas_fixture_tests::load_seeds;
    use codeatlas_protocol::analysis as wire;
    use codeatlas_storage_sqlite::SqliteStore;
    fn into_app<T: serde::Serialize, U: serde::de::DeserializeOwned>(value: T) -> U {
        serde_json::from_value(serde_json::to_value(value).unwrap()).unwrap()
    }
    let resolver = semantic_support::analyzer().expect("the CI analyzer must be available");
    for name in ["synchrostream", "monorepo"] {
        let root = codeatlas_fixture_tests::engine_root()
            .join("tests/fixtures")
            .join(name)
            .join("repo");
        let analysis = semantic_support::full_analysis(&root, &resolver, 4);
        let (nodes, edges) = codeatlas_protocol::mapping::graph(&analysis.graph);
        let diagnostics: Vec<_> = analysis
            .diagnostics
            .iter()
            .map(codeatlas_protocol::mapping::diagnostic)
            .collect();
        let mut seed = load_seeds().remove("codeatlas-demo-1").unwrap();
        seed.nodes = nodes;
        seed.edges = edges;
        seed.diagnostics = diagnostics;
        seed.info.stats = wire::SnapshotStats {
            files: seed
                .nodes
                .iter()
                .filter(|n| n.kind == wire::NodeKind::File)
                .count() as u64,
            nodes: seed.nodes.len() as u64,
            edges: seed.edges.len() as u64,
            unresolved_edges: seed
                .edges
                .iter()
                .filter(|e| e.resolution == wire::Resolution::Unresolved)
                .count() as u64,
            diagnostics: seed.diagnostics.len() as u64,
        };
        assert!(
            !seed.edges.is_empty(),
            "{name}: analysis must produce relationships"
        );
        let expected = seed.clone();
        let dto: bridge::Snapshot = into_app(seed);
        let original: app::Snapshot = dto.into();
        let dir = tempfile::Builder::new()
            .prefix("loc01-analysis-")
            .tempdir()
            .unwrap()
            .keep();
        let path = dir.join("store.sqlite");
        let store = SqliteStore::open(&path).unwrap();
        store.save(&original, &RunContext::detached()).unwrap();
        drop(store);
        let reloaded = SqliteStore::open(path)
            .unwrap()
            .get(&original.info.snapshot_id, &RunContext::detached())
            .unwrap();
        assert_eq!(
            reloaded, original,
            "{name}: application snapshot round trip"
        );
        let wire: wire::Snapshot = into_app(bridge::Snapshot::from(reloaded));
        assert_eq!(
            wire, expected,
            "{name}: every graph field and evidence detail survives"
        );
    }
}
