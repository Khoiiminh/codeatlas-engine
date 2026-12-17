# codeatlas-graph

**Layer:** Domain

The repository graph and pure algorithms over it (ENG-05, [ADR-0016](../../../docs/adr/0016-unified-graph-and-evidence-precedence.md)).

**May depend on:** `codeatlas-core`.

**Must not depend on:** any adapter or entrypoint crate; I/O, async runtimes, `serde_json`, `rusqlite`, `tree-sitter`, process spawning

**Contains:**
- The model: `Node` (file, symbol, external module), `Edge` (one per kind and pair of ends, with a `Site` and evidence for each place it occurs), `EdgeTarget`, and the ids `NodeId` and `EdgeId`
- `GraphBuilder`: nodes, `contains` edges from the symbols, relationships merged into edges; a relationship that contradicts the graph is dropped and returned, for a `CA3001` warning
- The invariants and `check` (every edge has provenance and a status; ends exist and fit; one container per symbol); `Graph::from_parts` runs it for every graph
- LOC-02: `query::query` searches symbol names or follows callers, callees, dependencies, dependents and neighbors. `QuerySpec` validates depth (1–5, default 1), node limit (1–1000, default 200), required text/start id and unique edge filters. Search uses full Unicode case folding without normalization. Breadth-first traversal retains nodes by id after reachability, with an explicit `truncated` flag. Borrowed edges preserve every site and evidence item. A cancellation callback stops work without returning a partial selection.

The result is a selection, not a standalone graph: the start node is excluded. The node limit does not cap edges or total work. Only neighbors uses `edge_kinds`; absent means all kinds, an empty list means none. Valid filters on other kinds are ignored. Duplicate filters are invalid for every kind; unknown kinds cannot be represented by the typed domain API.

Tests: `tests/graph.rs` builds small graphs and checks that each invariant is found when broken.

See [ADR-0010](../../../docs/adr/0010-engine-clean-architecture-layering.md) and the [dependency matrix](../../README.md).
