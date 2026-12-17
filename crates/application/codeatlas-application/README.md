# codeatlas-application

**Layer:** Application

Use cases that orchestrate the domain, and the **port traits** they need from the outside world. This is the single API that every driving adapter (CLI, stdio runtime, future MCP server) calls.

**May depend on:** `codeatlas-core`, `codeatlas-graph`, `codeatlas-impact`.

**Must not depend on:** any adapter or entrypoint crate; concrete infrastructure (`rusqlite`, `tree-sitter`, filesystem walking, JSON-RPC)

**Contains:**
- Use cases: `ScanRepository` (ENG-01), `ParseSources` (ENG-02/03), `ResolveSemantics` (ENG-04), `BuildGraph` and `AnalyzeRepository` (ENG-05: scan, parse, resolve and graph as one analysis), `QueryGraph` (LOC-02); later the incremental path of `AnalyzeRepository`, `ComputeImpact`, `ManageSnapshots`
- Re-exports of the graph types the use cases return (`Graph`, `Node`, `Edge`, ...), so adapters reach them without depending on `codeatlas-graph` (ADR-0010 rule 7)
- Driven ports: `SourceScanner`, `LanguageParser`, `SemanticResolver`, `SnapshotStore`, `GraphReader`, `ArtifactStore`, `ProgressReporter`, `CancellationToken`, `Clock`
- Application request/response types (not the wire contracts)
- In-memory port fakes for unit tests (behind a `test-support` feature)

See [ADR-0010](../../../docs/adr/0010-engine-clean-architecture-layering.md) and the [dependency matrix](../../README.md).

`QueryGraph::new(&reader).execute(&QueryGraphRequest { snapshot_id, query }, &run)` queries a persisted snapshot through `GraphReader`, without rescanning. It rejects malformed input (including empty required values, unknown/duplicate edge kinds and out-of-range bounds) before calling the port. For valid queries, the port retains snapshot-not-found, snapshot-not-complete, node-not-found error precedence. Valid edge filters on non-neighbor queries are ignored; an empty neighbors filter selects no edges.

The use case passes every stored result field through unchanged, including legacy ids, evidence detail and `truncated`. It checks `RunContext` before and after the port call and returns no partial result on cancellation. SQLite retains its existing query implementation. Pure queries over a graph already in memory are re-exported as `query_graph`, `QuerySpec` and `QuerySelection`; integration tests compare both implementations. CLI/runtime wire mapping is deferred to CLI-02/RT-01. Query latency and the end-to-end cancellation budget have not been benchmarked here.
