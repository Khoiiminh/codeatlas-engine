# codeatlas-parser-treesitter

**Layer:** Adapter (driven)

Implements `LanguageParser` (analyser name `tree-sitter`): Tree-sitter parsing, symbol extraction and module sites for TS/JS/TSX/JSX. New languages are added here (or as sibling crates) without touching domain or application code.

**May depend on:** `codeatlas-application`, `codeatlas-core`, `tree-sitter` and grammar crates.

**Must not depend on:** other adapter crates (except `codeatlas-protocol` where stated); entrypoints

**Contains:**
- Grammar registry
- CST to domain symbol extraction (`symbols`, ENG-03)
- Module sites (`modules`, ENG-05): every module a file names, by the same rules as the TypeScript analyzer, as syntactic evidence
- Syntax-error tolerant parsing

Tests: `tests/cases` (syntax problems), `tests/symbols` (symbols) and `tests/modules` (module sites), each with a README.

See [ADR-0010](../../../docs/adr/0010-engine-clean-architecture-layering.md) and the [dependency matrix](../../README.md).
