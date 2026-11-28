# codeatlas-core

**Layer:** Domain

The language-neutral analysis model: what a repository, file, symbol, relationship, snapshot and piece of evidence *is*, plus the rules that keep them valid.

**May depend on:** Rust `std` and small utility crates (for example `thiserror`).

**Must not depend on:** any adapter or entrypoint crate; I/O, async runtimes, `serde_json`, `rusqlite`, `tree-sitter`, process spawning

**Contains:**
- Entities and value objects: `RepositoryId`, `SourceFile`, `SourceSpan`, `Symbol`, `Relationship`, `Snapshot`, `Evidence`, `Diagnostic`
- Stable symbol identity rules
- Semantic facts and their linking to symbol ids (`semantic`, ENG-04): an analyser reports places; `link` turns them into relationships
- Evidence and its precedence (`evidence`, ENG-05): `Evidence` (semantic, syntactic or inferred, and the analyser), and `combine`, which decides each file's relationships from the semantic resolver and the parser's module sites (ADR-0016)
- Language-neutral module resolution (`resolution`, ENG-05): where a specifier leads without the project's configuration, for files no semantic resolver analysed
- Bounded ids (`bounded_id`): every graph id fits the contract's 512 characters
- Domain error types

See [ADR-0010](../../../docs/adr/0010-engine-clean-architecture-layering.md) and the [dependency matrix](../../README.md).
