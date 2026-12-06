//! ENG-05 graph tests, pure and without I/O: building a graph from files, symbols and
//! relationships, dropping what contradicts it, and every invariant the checker enforces.

use std::collections::BTreeSet;

use codeatlas_core::{
    AnalyzerName, ContentHash, Declaration, DeclaredSymbol, Endpoint, Evidence, EvidenceKind,
    Language, Position, Range, RelationKind, RelationTarget, Relationship, RepoPath,
    SourceLocation, Symbol, SymbolId, SymbolKind, UnresolvedReason, build_symbols,
};
use codeatlas_graph::{
    DropReason, Edge, EdgeTarget, FileNode, Graph, GraphBuilder, Invariant, Node, NodeId, Site,
};

fn path(p: &str) -> RepoPath {
    RepoPath::new(p).unwrap()
}

fn name(n: &str) -> AnalyzerName {
    AnalyzerName::new(n).unwrap()
}

fn evidence(kind: EvidenceKind, analyzer: &str) -> Evidence {
    Evidence::new(kind, &name(analyzer))
}

fn file(p: &str) -> FileNode {
    FileNode {
        path: path(p),
        language: Language::TypeScript,
        size_bytes: 100,
        content_hash: ContentHash::from_bytes([7; 32]),
        end: Some(Position::new(20, 0)),
    }
}

fn range(sl: u32, sc: u32, el: u32, ec: u32) -> Range {
    Range::new(Position::new(sl, sc), Position::new(el, ec)).unwrap()
}

fn at(p: &str, line: u32) -> SourceLocation {
    SourceLocation {
        path: path(p),
        range: range(line, 4, line, 10),
    }
}

fn declared(qualified: &str, kind: SymbolKind, from: u32, to: u32) -> DeclaredSymbol {
    DeclaredSymbol {
        qualified_name: qualified.split('.').map(str::to_string).collect(),
        declaration: Declaration {
            range: range(from, 0, to, 1),
            name_range: range(from, 6, from, 10),
            kind,
        },
        exported: true,
    }
}

/// `a.ts`: class `Room` (lines 2-9) with method `open` (3-5), function `start` (11-13).
/// `b.ts`: function `helper` (0-2).
fn symbols() -> Vec<Symbol> {
    let mut all = build_symbols(
        &path("a.ts"),
        vec![
            declared("Room", SymbolKind::Class, 2, 9),
            declared("Room.open", SymbolKind::Method, 3, 5),
            declared("start", SymbolKind::Function, 11, 13),
        ],
        &BTreeSet::new(),
    );
    all.extend(build_symbols(
        &path("b.ts"),
        vec![declared("helper", SymbolKind::Function, 0, 2)],
        &BTreeSet::new(),
    ));
    all
}

fn sym(p: &str, q: &str) -> Endpoint {
    Endpoint::Symbol(SymbolId::new(&path(p), q))
}

fn relationship(
    kind: RelationKind,
    from: Endpoint,
    target: RelationTarget,
    location: SourceLocation,
    evidence: Vec<Evidence>,
) -> Relationship {
    Relationship {
        kind,
        from,
        target,
        location,
        type_only: false,
        evidence,
    }
}

fn semantic() -> Vec<Evidence> {
    vec![evidence(EvidenceKind::Semantic, "typescript")]
}

fn relationships() -> Vec<Relationship> {
    vec![
        relationship(
            RelationKind::Imports,
            Endpoint::File(path("a.ts")),
            RelationTarget::Resolved(Endpoint::File(path("b.ts"))),
            at("a.ts", 0),
            vec![
                evidence(EvidenceKind::Syntactic, "tree-sitter"),
                evidence(EvidenceKind::Semantic, "typescript"),
            ],
        ),
        relationship(
            RelationKind::Imports,
            Endpoint::File(path("a.ts")),
            RelationTarget::Resolved(Endpoint::External("react".into())),
            at("a.ts", 1),
            semantic(),
        ),
        // Two calls from `Room.open` to `helper`: one edge, two sites.
        relationship(
            RelationKind::Calls,
            sym("a.ts", "Room.open"),
            RelationTarget::Resolved(sym("b.ts", "helper")),
            at("a.ts", 4),
            semantic(),
        ),
        relationship(
            RelationKind::Calls,
            sym("a.ts", "Room.open"),
            RelationTarget::Resolved(sym("b.ts", "helper")),
            at("a.ts", 3),
            semantic(),
        ),
        relationship(
            RelationKind::Calls,
            sym("a.ts", "start"),
            RelationTarget::Unresolved {
                specifier: "track".into(),
                reason: UnresolvedReason::NotFound,
            },
            at("a.ts", 12),
            semantic(),
        ),
    ]
}

fn build(
    files: &[&str],
    symbols: Vec<Symbol>,
    relationships: Vec<Relationship>,
) -> codeatlas_graph::GraphBuild {
    let mut builder = GraphBuilder::new(name("tree-sitter"));
    for f in files {
        builder.add_file(file(f));
    }
    builder.add_symbols(symbols);
    builder.add_relationships(relationships);
    builder.finish().unwrap()
}

fn summary(graph: &Graph) -> Vec<String> {
    graph
        .edges()
        .iter()
        .map(|e| {
            let sites: Vec<String> = e
                .sites()
                .iter()
                .map(|s| {
                    let evidence: Vec<String> = s
                        .evidence
                        .iter()
                        .map(|e| format!("{}/{}", e.kind, e.analyzer))
                        .collect();
                    format!(
                        "{}:{} {}",
                        s.location.path,
                        s.location.range.start().line,
                        evidence.join("+")
                    )
                })
                .collect();
            format!("{} [{}]", e.id(), sites.join(", "))
        })
        .collect()
}

#[test]
fn files_symbols_and_relationships_become_one_graph() {
    let built = build(&["a.ts", "b.ts"], symbols(), relationships());
    assert!(built.dropped.is_empty(), "{:?}", built.dropped);
    let graph = built.graph;
    let nodes: Vec<(&str, &str)> = graph
        .nodes()
        .iter()
        .map(|n| (n.id().as_str(), n.kind_name()))
        .collect();
    assert_eq!(
        nodes,
        [
            ("external:react", "external_module"),
            ("file:a.ts", "file"),
            ("file:b.ts", "file"),
            ("symbol:a.ts#Room", "class"),
            ("symbol:a.ts#Room.open", "method"),
            ("symbol:a.ts#start", "function"),
            ("symbol:b.ts#helper", "function"),
        ]
    );
    assert_eq!(
        summary(&graph),
        [
            "edge:calls:symbol:a.ts#Room.open->symbol:b.ts#helper [a.ts:3 semantic/typescript, a.ts:4 semantic/typescript]",
            "edge:calls:symbol:a.ts#start->?not_found:track [a.ts:12 semantic/typescript]",
            "edge:contains:file:a.ts->symbol:a.ts#Room [a.ts:2 syntactic/tree-sitter]",
            "edge:contains:file:a.ts->symbol:a.ts#start [a.ts:11 syntactic/tree-sitter]",
            "edge:contains:file:b.ts->symbol:b.ts#helper [b.ts:0 syntactic/tree-sitter]",
            "edge:contains:symbol:a.ts#Room->symbol:a.ts#Room.open [a.ts:3 syntactic/tree-sitter]",
            "edge:imports:file:a.ts->external:react [a.ts:1 semantic/typescript]",
            "edge:imports:file:a.ts->file:b.ts [a.ts:0 semantic/typescript+syntactic/tree-sitter]",
        ]
    );
    let stats = graph.stats();
    assert_eq!(
        (
            stats.files,
            stats.symbols,
            stats.external_modules,
            stats.nodes()
        ),
        (2, 4, 1, 7)
    );
    assert_eq!(
        (stats.edges, stats.unresolved_edges, stats.sites),
        (8, 1, 9)
    );
    assert_eq!(stats.edges_by_evidence, [4, 4, 0]);
    assert!(graph.node("symbol:a.ts#Room").is_some());
    assert!(graph.node("symbol:a.ts#Nope").is_none());
    assert_eq!(
        graph
            .edge("edge:imports:file:a.ts->external:react")
            .map(Edge::kind),
        Some(RelationKind::Imports)
    );
}

#[test]
fn a_contains_site_is_the_whole_declaration() {
    let graph = build(&["a.ts", "b.ts"], symbols(), vec![]).graph;
    let sites: Vec<(String, Range)> = graph
        .edges()
        .iter()
        .filter(|e| e.kind() == RelationKind::Contains)
        .flat_map(|e| {
            let EdgeTarget::Node(target) = e.target() else {
                panic!("{} is unresolved", e.id());
            };
            e.sites()
                .iter()
                .map(|s| (target.to_string(), s.location.range))
        })
        .collect();
    assert_eq!(
        sites,
        [
            ("symbol:a.ts#Room".into(), range(2, 0, 9, 1)),
            ("symbol:a.ts#start".into(), range(11, 0, 13, 1)),
            ("symbol:b.ts#helper".into(), range(0, 0, 2, 1)),
            ("symbol:a.ts#Room.open".into(), range(3, 0, 5, 1)),
        ]
    );
}

#[test]
fn the_graph_does_not_depend_on_the_order_things_are_added_in() {
    let one = build(&["a.ts", "b.ts"], symbols(), relationships());
    let mut reversed_symbols = symbols();
    reversed_symbols.reverse();
    let mut reversed = relationships();
    reversed.reverse();
    let two = build(&["b.ts", "a.ts"], reversed_symbols, reversed);
    assert_eq!(one, two);
}

#[test]
fn a_merged_declaration_is_one_symbol_contained_once_with_a_site_per_declaration() {
    let symbols = build_symbols(
        &path("a.ts"),
        vec![
            declared("Room", SymbolKind::Class, 0, 3),
            declared("Room", SymbolKind::Interface, 5, 6),
        ],
        &BTreeSet::new(),
    );
    let graph = build(&["a.ts"], symbols, vec![]).graph;
    assert_eq!(
        summary(&graph),
        [
            "edge:contains:file:a.ts->symbol:a.ts#Room [a.ts:0 syntactic/tree-sitter, a.ts:5 syntactic/tree-sitter]"
        ]
    );
}

#[test]
fn a_member_whose_owner_is_missing_is_contained_by_its_file() {
    // `build_symbols` requires owners, but a symbol limit can cut one off; the member must
    // not vanish from the graph.
    let member: Vec<Symbol> = build_symbols(
        &path("a.ts"),
        vec![
            declared("Room", SymbolKind::Class, 0, 9),
            declared("Room.open", SymbolKind::Method, 1, 2),
        ],
        &BTreeSet::new(),
    )
    .into_iter()
    .filter(|s| s.qualified_name() == "Room.open")
    .collect();
    let graph = build(&["a.ts"], member, vec![]).graph;
    assert_eq!(
        summary(&graph),
        ["edge:contains:file:a.ts->symbol:a.ts#Room.open [a.ts:1 syntactic/tree-sitter]"]
    );
}

#[test]
fn relationships_that_contradict_the_graph_are_dropped_and_reported() {
    let bad = vec![
        relationship(
            RelationKind::Imports,
            Endpoint::File(path("gone.ts")),
            RelationTarget::Resolved(Endpoint::File(path("b.ts"))),
            at("gone.ts", 0),
            semantic(),
        ),
        relationship(
            RelationKind::Calls,
            sym("a.ts", "start"),
            RelationTarget::Resolved(sym("b.ts", "nothing")),
            at("a.ts", 12),
            semantic(),
        ),
        relationship(
            RelationKind::Calls,
            sym("a.ts", "start"),
            RelationTarget::Resolved(sym("b.ts", "helper")),
            at("b.ts", 1),
            semantic(),
        ),
        relationship(
            RelationKind::Calls,
            sym("a.ts", "start"),
            RelationTarget::Resolved(Endpoint::External("react".into())),
            at("a.ts", 12),
            semantic(),
        ),
        relationship(
            RelationKind::Imports,
            sym("a.ts", "start"),
            RelationTarget::Resolved(Endpoint::File(path("b.ts"))),
            at("a.ts", 12),
            semantic(),
        ),
        relationship(
            RelationKind::Calls,
            sym("a.ts", "start"),
            RelationTarget::Resolved(sym("b.ts", "helper")),
            at("a.ts", 12),
            vec![],
        ),
        relationship(
            RelationKind::Calls,
            sym("a.ts", "start"),
            RelationTarget::Unresolved {
                specifier: String::new(),
                reason: UnresolvedReason::NotFound,
            },
            at("a.ts", 12),
            semantic(),
        ),
    ];
    let built = build(&["a.ts", "b.ts"], symbols(), bad);
    let reasons: Vec<DropReason> = built.dropped.iter().map(|d| d.reason.clone()).collect();
    assert_eq!(
        reasons,
        [
            DropReason::UnknownSource(NodeId::file(&path("gone.ts"))),
            DropReason::UnknownTarget(NodeId::symbol(&SymbolId::new(&path("b.ts"), "nothing"))),
            DropReason::OutsideSourceFile,
            DropReason::EndpointKinds,
            DropReason::EndpointKinds,
            DropReason::NoEvidence,
            DropReason::EmptySpecifier,
        ]
    );
    // Only `contains` edges remain, and no external node without an edge.
    assert!(
        built
            .graph
            .edges()
            .iter()
            .all(|e| e.kind() == RelationKind::Contains)
    );
    assert!(built.graph.node("external:react").is_none());
    let diagnostic = built.dropped[1].diagnostic();
    assert_eq!(diagnostic.code.as_str(), "CA3001");
    assert_eq!(
        diagnostic.message,
        "The 'calls' relationship here was left out of the graph because its target symbol:b.ts#nothing is not in the graph. This is an analyser defect."
    );
    assert_eq!(diagnostic.location, Some(at("a.ts", 12)));
}

#[test]
fn files_and_symbols_that_break_an_invariant_fail_the_build() {
    let mut builder = GraphBuilder::new(name("tree-sitter"));
    builder.add_file(file("a.ts"));
    builder.add_file(file("a.ts"));
    let violations = builder.finish().unwrap_err();
    assert_eq!(violations[0].invariant, Invariant::UniqueNodeIds);

    // A symbol of a file that was not added: its `contains` edge has no source, so the
    // symbol has no container either.
    let mut builder = GraphBuilder::new(name("tree-sitter"));
    builder.add_symbols(symbols());
    let violations = builder.finish().unwrap_err();
    let broken: BTreeSet<Invariant> = violations.iter().map(|v| v.invariant).collect();
    assert_eq!(
        broken,
        BTreeSet::from([Invariant::SourceExists, Invariant::OneContainer])
    );
}

// The checker, on nodes and edges built by hand (as a storage adapter would reload them).

fn site(p: &str, line: u32) -> Site {
    Site {
        location: at(p, line),
        type_only: false,
        evidence: vec![evidence(EvidenceKind::Syntactic, "tree-sitter")],
    }
}

fn edge(kind: RelationKind, source: NodeId, target: EdgeTarget, sites: Vec<Site>) -> Edge {
    Edge::new(kind, source, target, sites)
}

/// A valid graph's parts: `a.ts` contains `start`, and imports `react`.
fn valid() -> (Vec<Node>, Vec<Edge>) {
    let start = build_symbols(
        &path("a.ts"),
        vec![declared("start", SymbolKind::Function, 1, 2)],
        &BTreeSet::new(),
    );
    let start_id = NodeId::symbol(start[0].id());
    let nodes = vec![
        Node::file(file("a.ts")),
        Node::symbol(start[0].clone()),
        Node::external("react".into()),
    ];
    let edges = vec![
        edge(
            RelationKind::Contains,
            NodeId::file(&path("a.ts")),
            EdgeTarget::Node(start_id),
            vec![site("a.ts", 1)],
        ),
        edge(
            RelationKind::Imports,
            NodeId::file(&path("a.ts")),
            EdgeTarget::Node(NodeId::external("react")),
            vec![site("a.ts", 0)],
        ),
    ];
    (nodes, edges)
}

fn violated(nodes: Vec<Node>, edges: Vec<Edge>) -> BTreeSet<Invariant> {
    match Graph::from_parts(nodes, edges) {
        Ok(_) => BTreeSet::new(),
        Err(violations) => violations.into_iter().map(|v| v.invariant).collect(),
    }
}

fn start() -> NodeId {
    NodeId::symbol(&SymbolId::new(&path("a.ts"), "start"))
}

#[test]
fn a_valid_graph_has_no_violations() {
    let (nodes, edges) = valid();
    assert_eq!(violated(nodes, edges), BTreeSet::new());
}

/// ADR-0016 decision 6: for each kind of edge, the only ends it may have. Every other pair, out
/// of all of them, must be a violation.
#[test]
fn the_checker_allows_exactly_the_documented_ends() {
    let code = ["file", "symbol"];
    let symbol = ["symbol", "unresolved"];
    let module = ["file", "external", "unresolved"];
    for kind in RelationKind::ALL {
        let (sources, targets): (&[&str], &[&str]) = match kind {
            RelationKind::Contains => (&code, &["symbol"]),
            RelationKind::Imports | RelationKind::Exports => (&["file"], &module),
            RelationKind::Calls
            | RelationKind::References
            | RelationKind::Extends
            | RelationKind::Implements => (&code, &symbol),
        };
        for source in ["file", "symbol", "external"] {
            for target in ["file", "symbol", "external", "unresolved"] {
                let id = |end: &str| match end {
                    "file" => NodeId::file(&path("a.ts")),
                    "symbol" => start(),
                    _ => NodeId::external("react"),
                };
                let to = match target {
                    "unresolved" => EdgeTarget::Unresolved {
                        specifier: "x".into(),
                        reason: UnresolvedReason::NotFound,
                    },
                    end => EdgeTarget::Node(id(end)),
                };
                let (nodes, mut edges) = valid();
                edges.push(edge(kind, id(source), to, vec![site("a.ts", 7)]));
                let allowed = sources.contains(&source) && targets.contains(&target);
                assert_eq!(
                    !violated(nodes, edges).contains(&Invariant::EndpointKinds),
                    allowed,
                    "{kind} from {source} to {target}"
                );
            }
        }
    }
}

#[test]
fn the_checker_finds_each_broken_invariant() {
    let a = || NodeId::file(&path("a.ts"));
    type Breaker = Box<dyn Fn(&mut Vec<Node>, &mut Vec<Edge>)>;
    let cases: Vec<(Invariant, Breaker)> = vec![
        (
            Invariant::UniqueNodeIds,
            Box::new(|nodes, _| nodes.push(Node::file(file("a.ts")))),
        ),
        (
            Invariant::UniqueEdgeIds,
            Box::new(|_, edges| {
                let again = edges[1].clone();
                edges.push(again);
            }),
        ),
        (
            Invariant::SourceExists,
            Box::new(|_, edges| {
                edges.push(edge(
                    RelationKind::Imports,
                    NodeId::file(&path("gone.ts")),
                    EdgeTarget::Node(NodeId::external("react")),
                    vec![site("gone.ts", 0)],
                ))
            }),
        ),
        (
            Invariant::TargetExists,
            Box::new(move |_, edges| {
                edges.push(edge(
                    RelationKind::Imports,
                    a(),
                    EdgeTarget::Node(NodeId::file(&path("gone.ts"))),
                    vec![site("a.ts", 3)],
                ))
            }),
        ),
        (
            Invariant::EndpointKinds,
            Box::new(|_, edges| {
                edges.push(edge(
                    RelationKind::Calls,
                    start(),
                    EdgeTarget::Node(NodeId::external("react")),
                    vec![site("a.ts", 1)],
                ))
            }),
        ),
        (
            Invariant::EndpointKinds,
            Box::new(|_, edges| {
                edges.push(edge(
                    RelationKind::Imports,
                    start(),
                    EdgeTarget::Node(NodeId::external("react")),
                    vec![site("a.ts", 1)],
                ))
            }),
        ),
        (
            Invariant::EndpointKinds,
            Box::new(move |_, edges| {
                edges.push(edge(
                    RelationKind::Contains,
                    a(),
                    EdgeTarget::Unresolved {
                        specifier: "x".into(),
                        reason: UnresolvedReason::NotFound,
                    },
                    vec![site("a.ts", 1)],
                ))
            }),
        ),
        (
            Invariant::UnresolvedSpecifier,
            Box::new(|_, edges| {
                edges.push(edge(
                    RelationKind::Calls,
                    start(),
                    EdgeTarget::Unresolved {
                        specifier: String::new(),
                        reason: UnresolvedReason::NotFound,
                    },
                    vec![site("a.ts", 1)],
                ))
            }),
        ),
        (
            Invariant::Evidence,
            Box::new(|_, edges| {
                edges.push(edge(
                    RelationKind::Calls,
                    start(),
                    EdgeTarget::Node(start()),
                    vec![],
                ))
            }),
        ),
        (
            Invariant::Evidence,
            Box::new(|_, edges| {
                let mut bare = site("a.ts", 1);
                bare.evidence.clear();
                edges.push(edge(
                    RelationKind::Calls,
                    start(),
                    EdgeTarget::Node(start()),
                    vec![bare],
                ))
            }),
        ),
        (
            Invariant::SitesInSourceFile,
            Box::new(|_, edges| {
                edges.push(edge(
                    RelationKind::Calls,
                    start(),
                    EdgeTarget::Node(start()),
                    vec![site("b.ts", 1)],
                ))
            }),
        ),
        (
            Invariant::OneContainer,
            Box::new(|_, edges| edges.retain(|e| e.kind() != RelationKind::Contains)),
        ),
        (
            Invariant::OneContainer,
            Box::new(|nodes, edges| {
                // A second container: another symbol that claims `start`.
                let other = build_symbols(
                    &path("a.ts"),
                    vec![declared("other", SymbolKind::Function, 5, 6)],
                    &BTreeSet::new(),
                );
                let other_id = NodeId::symbol(other[0].id());
                nodes.push(Node::symbol(other[0].clone()));
                edges.push(edge(
                    RelationKind::Contains,
                    NodeId::file(&path("a.ts")),
                    EdgeTarget::Node(other_id.clone()),
                    vec![site("a.ts", 5)],
                ));
                edges.push(edge(
                    RelationKind::Contains,
                    other_id,
                    EdgeTarget::Node(start()),
                    vec![site("a.ts", 1)],
                ));
            }),
        ),
        (
            Invariant::ExternalUsed,
            Box::new(|nodes, _| nodes.push(Node::external("lodash".into()))),
        ),
    ];
    for (want, breaker) in cases {
        let (mut nodes, mut edges) = valid();
        breaker(&mut nodes, &mut edges);
        assert_eq!(violated(nodes, edges), BTreeSet::from([want]), "{want:?}");
    }
}
