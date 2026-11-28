# codeatlas-graph

**Layer:** Domain

The repository graph and pure algorithms over it (ENG-05, [ADR-0016](../../../docs/adr/0016-unified-graph-and-evidence-precedence.md)).

**May depend on:** `codeatlas-core`.

**Must not depend on:** any adapter or entrypoint crate; I/O, async runtimes, `serde_json`, `rusqlite`, `tree-sitter`, process spawning

**Contains:**
- The model: `Node` (file, symbol, external module), `Edge` (one per kind and pair of ends, with a `Site` and evidence for each place it occurs), `EdgeTarget`, and the ids `NodeId` and `EdgeId`
- `GraphBuilder`: nodes, `contains` edges from the symbols, relationships merged into edges; a relationship that contradicts the graph is dropped and returned, for a `CA3001` warning
- The invariants and `check` (every edge has provenance and a status; ends exist and fit; one container per symbol); `Graph::from_parts` runs it for every graph
- Later (LOC-02): bounded traversal, callers, callees, dependencies, dependents

Tests: `tests/graph.rs` builds small graphs and checks that each invariant is found when broken.

See [ADR-0010](../../../docs/adr/0010-engine-clean-architecture-layering.md) and the [dependency matrix](../../README.md).
