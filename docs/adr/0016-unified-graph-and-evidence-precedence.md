# ADR-0016: The unified graph: evidence precedence, edge identity and the syntactic fallback
- Status: Accepted
- Date: 2026-11-28
- Decision owners: Engine maintainers
- Repository scope: engine
- Supersedes: none. It makes concrete [ADR-0004](0004-hybrid-analysis-engine.md) decisions 3 and 4 (one graph, evidence for every relationship, explicit unresolved references), and the fallback [ADR-0015](0015-typescript-semantic-analysis.md) decision 2 promised.
- Superseded by: none

## Context

ENG-03 gives every symbol a stable id, and ENG-04 resolves imports, calls, references and heritage clauses with the TypeScript compiler, as relationships at places in the source. ENG-05 merges them into the repository graph that everything after it reads: the SQLite snapshot (LOC-01), graph queries (LOC-02), the CLI and the runtime, change impact (IMP-01) and evidence-backed AI answers (ADR-0008). ADR-0004 requires that every relationship records its evidence and classification, that evidence-precedence rules live in `codeatlas-core`, and that unresolved references are never silently dropped or guessed. ADR-0015 made an unavailable analyzer a warning, "so ENG-05 can fall back to syntactic evidence". ADR-0014 left open whether results stream to a sink or come back as one report, until ENG-05 measured the graph.

## Problem

1. **Two analysers, one answer.** Tree-sitter sees every module specifier in the syntax; the compiler knows where each one leads under the project's configuration. When both speak about the same place, one must decide, and their agreement should be visible as evidence.
2. **What an edge is.** A call site, or the relationship "f calls g"? Ids must be stable across runs and edits elsewhere, unique, at most 512 characters (the contract's limit), and readable enough to debug.
3. **No compiler.** Node can be missing, or the analyzer can fail on one file. ADR-0004 promises a multi-language structural baseline, but also forbids guessing silently, and a wrong edge is worse than a missing one.
4. **Trust.** Storage, queries and AI rely on properties of the graph (ends exist, every edge has evidence, every symbol has one owner). They must hold for every graph, including one reloaded from storage, and an analyser defect must surface instead of corrupting the graph.
5. **Layers.** Adapters (storage, protocol) may depend only on `codeatlas-application` and `codeatlas-core` (ADR-0010), yet they persist and send the graph.

## Decision

1. **Evidence is a value with a kind and a producer** (`codeatlas-core::evidence`). `Evidence { kind, analyzer }`, where the kind is the contract's `semantic`, `syntactic` or `inferred`, and precedence is in that order. Each port names its analyser (`LanguageParser::analyzer`, `SemanticResolver::analyzer`: `tree-sitter`, `typescript`), so inner layers never hard-code adapter names. A relationship (`codeatlas-core::Relationship`) carries its evidence, strongest first.
2. **The parser records module sites.** Alongside symbols, `codeatlas-parser-treesitter` records every module a file names (`ModuleSite`: kind, range, specifier with escapes decoded, computed or not, type-only or not), by the same rules as the analyzer's walker: `import` and `export … from`, `import x = require(…)`, `require(…)` with one argument, `import(…)`, and `import(…)` in a type; nothing inside `declare module "x"`. A test runs both analysers on the same cases and requires the same sites.
3. **Precedence per file** (`codeatlas-core::combine`):
   1. When the semantic resolver analysed the file, its relationships decide. A parser site at the same place, with the same kind and type-only flag, adds syntactic evidence: two independent analysers agree.
   2. A parser site the resolver analysed but did not report (a local function named `require`) is not a relationship. It is counted as unconfirmed, not lost.
   3. Without semantic results for the file, the parser's sites become its imports and re-exports. A computed specifier is `dynamic` (syntactic evidence: the syntax proves it). Every other target is inferred (decision 4). Calls, references and heritage clauses are not guessed from names; the file's `CA2001` warning says they are missing.
4. **Language-neutral resolution** (`codeatlas-core::resolution`, the Blueprint's "dependency-resolver" rules in the domain). Without the configuration, only what does not need it is answered:
   - `node:` specifiers and package names are external;
   - a relative specifier is matched against the scanned files in TypeScript's order (`.js` standing for `.ts` first, then the extensions, then `index`);
   - a relative specifier that matches nothing is `not_found`, or `unsupported` when it names a kind of file that is never source (`.json`, `.css`, images, declaration files);
   - anything else (`@/x`, `~/x`, `#x`) needs the configuration: `not_found`.

   Every such answer is labelled `inferred`, and the wire evidence says the target was inferred without the project's configuration, so a reader can tell it from a resolved one (ADR-0008 decision 3).
5. **Graph model** (`codeatlas-graph`).
   - Nodes: every scanned file, every symbol, and every external module an edge leads to. A file node knows its language, hash and extent.
   - `contains` edges come from the symbols, from a symbol's owner (or its file at module scope), with one site per declaration and syntactic evidence.
   - **An edge is a relationship, not an occurrence.** All relationships of one kind between the same two ends (or to the same unresolved specifier, for the same reason) are one edge, and each occurrence is a `Site` with its location, type-only flag and evidence. "Who calls `f`" has one answer per caller, and every call is still cited.
   - **Ids.** Node ids are those of the contract examples (`file:`, `symbol:`, `external:`). An edge id is `edge:<kind>:<source>-><target>`, the target being a node id or `?<reason>:<specifier>`. `%` and `>` inside the two ends are written `%25` and `%3E`, so `->` separates them unambiguously and two edges never share an id. Every id longer than 512 characters keeps its start and ends in a 64-bit hash of the full id (`codeatlas-core::bounded_id`, shared with symbol ids). An edge id depends only on its kind and its ends, so it survives edits between them.
6. **Invariants are checked on every graph.** `codeatlas-graph::check` verifies:
   - unique node and edge ids;
   - the ends exist, and their kinds fit the edge's kind;
   - an unresolved edge names its specifier;
   - every edge has a site and every site has evidence;
   - every site is in the file of the edge's source;
   - every symbol has exactly one container;
   - every external module is used.

   `Graph::from_parts` runs the check, and it is the only way to make a graph, for the builder and for a storage adapter reloading a snapshot. The builder **drops and returns** a relationship that contradicts the graph (an end that is no node, a site outside its source's file, kinds that do not fit, no evidence, an empty specifier); the use case reports each as a `CA3001` warning. If the files and symbols themselves break an invariant, that is an engine defect: the analysis fails with `AnalyzeError::Inconsistent` rather than return a graph nobody should trust.
7. **Use cases.** `BuildGraph` walks the inventory once: it adds each file and its symbols, applies the precedence rules, and checks cancellation every 256 files with `Phase::Graph` progress per file. `AnalyzeRepository` runs scan, parse, resolve and graph on one `RunContext` and collects diagnostics in phase order. `CA0001` now reports source the scan could not use (too large, not UTF-8, a link, unreadable); folders the ignore policy excludes are a choice, not a problem.
8. **Layers.** `codeatlas-application` re-exports the graph types its use cases return, so adapters reach them without depending on `codeatlas-graph`, and the dependency matrix is unchanged. `codeatlas-protocol::mapping` turns the graph into contract nodes and edges: one wire `Evidence` per analyser per site, with a `detail` for type-only sites and inferred targets.
9. **One report, not a stream** (the question ADR-0014 deferred). The graph is built in memory and returned. The benchmark measures it (below); streaming to storage is reconsidered in LOC-01 if a larger benchmark needs it.

## Alternatives considered

- **One edge per occurrence.** Simpler to build, but queries would return a caller once per call, and ids would need positions, so every edit above a call would change them. Rejected.
- **Hash-only edge ids.** Opaque and short, but unreadable in logs and tests. Rejected: escaping keeps ids readable and still injective, and only ids over 512 characters are hashed.
- **Reading `tsconfig.json` in Rust for the fallback** (aliases, `extends`, references). It would duplicate the analyzer's project model in a second language and drift from it. Rejected: the fallback answers only what needs no configuration, labelled `inferred`.
- **No fallback**, only a `CA2001` warning. Without Node the graph would have no imports at all, and ADR-0004's structural baseline for languages without a semantic resolver would not exist. Rejected.
- **Guessing calls and references from names without the compiler.** Wrong edges (shadowing, overloads, re-exports), presented as structure. Rejected.
- **A new unresolved reason such as `unanalyzed`.** Truer for the fallback's misses, but a contract change across the three repositories. Rejected for now: the `inferred` label and the file's `CA2001` warning carry the same information.
- **Checking invariants in debug builds only.** The check is one pass over the graph (measured below), and a graph that breaks an invariant must never reach storage. Rejected.

## Consequences

- Positive:
  - every edge has provenance and a status, checked on every graph;
  - the two analysers corroborate every import and re-export of both fixtures;
  - without Node, the graph still has every file, symbol, `contains` edge and module site, and the fallback answers 52 of the fixtures' 63 module sites exactly like the compiler;
  - an analyser defect is a `CA3001` warning, not a corrupt graph;
  - edge ids are stable, readable and unique.
- Negative:
  - the fallback cannot see `paths` aliases or workspace packages (the other 11 module sites), and has no calls or references;
  - module-site rules are written three times (the analyzer, the parser and the conventions);
  - import and re-export sites carry two pieces of evidence;
  - the graph is held in memory.
- Mitigation:
  - the fallback's differences on the fixtures are listed in `tests/fixtures/tests/fallback.rs`, so any change shows up;
  - the site cross-check fails as soon as the parser and the analyzer disagree (it found a gap in the analyzer, below);
  - LOC-01 revisits streaming.

## Implementation and verification

- LOC-01 (12 December 2026, implementation): storage preserves conceptual snapshot
  records, including legacy fixture edge ids and evidence detail text. Save and
  reload construct a graph projection and call `Graph::from_parts`; invalid records
  fail explicitly instead of being discarded. The persisted records are not replaced
  by that projection. Streaming and mapping-cost measurements remain unmeasured:
  the owner has not authorized a benchmark. Independent verification is pending.

- 2026-11-28 (ENG-05):
  - `codeatlas-core`: `evidence` (`EvidenceKind`, `AnalyzerName`, `Evidence`, `combine`), `resolution` (`SourcePaths`, `infer_module_target`, `is_package_name`), `ModuleSite` and the file's end in `ParsedSource`, `RelationKind::Contains`, `bounded_id`, `Inventory::diagnostics`, and the codes `CA0001` and `CA3001`.
  - `codeatlas-graph`: `NodeId`, `EdgeId`, `Node`, `Edge`, `Site`, `GraphBuilder`, `Graph`, `check`.
  - `codeatlas-application`: `BuildGraph`, `AnalyzeRepository`, `Phase::Graph`, `SemanticReport::resolved`, the `analyzer` methods of both ports, and the re-exported graph types.
  - `codeatlas-parser-treesitter`: `modules.rs`. `codeatlas-protocol`: `mapping.rs`.
- Tests:
  - core: precedence (decide, corroborate only the same kind and flag, unconfirmed sites, the fallback, order independence) and the resolution rules;
  - graph: building a small repository, order independence, merged declarations, a member whose owner is missing, every drop reason with its `CA3001` text, a build that breaks an invariant, and each invariant found by the checker;
  - use case: semantic evidence corroborated, the fallback when the analyzer is unavailable or fails on one file, diagnostics in phase order, a missing root, cancellation in each phase, progress;
  - parser: four module cases (TypeScript forms, every type position, CommonJS, TSX) and 50,000 nested calls;
  - end to end: both FND-04 fixtures become exactly their golden graph (nodes, export flags, `contains`, every site in its golden text, evidence by the precedence rules, no diagnostics, the same graph on 1 and 4 threads), and every mapped node and edge is valid against the contract schema; the fallback on both fixtures, with its 11 differences listed; the parser and the analyzer agree on every module site of the parser's cases.
- The site cross-check found a gap in the ENG-04 analyzer: its walker stopped at the first type node, so an `import("x")` type nested inside another type (`Promise<import("x").T>`, `implements E<import("x").T>`) was not reported. The golden fixtures only had top-level ones. The analyzer now collects every import type in a pass of its own (`FileWalker.importTypes`).
- Tree-sitter's TypeScript grammar does not parse `import("x")` in the type arguments of a class's `extends` clause or of a generic call (`f<import("x").T>()`); such a file has a syntax problem (`CA1001`), and where the compiler ran, its answer decides.
- 29 planted defects each fail a test. The first sweep missed one, a relative specifier climbing above the root, because the test's case led nowhere either way; a case that would land on the root's `index.ts` was added.
  - Precedence: corroboration ignoring the type-only flag; unconfirmed sites lost; a computed specifier inferred instead of syntactic; inferred outranking semantic.
  - Resolution: `.js` not standing for `.ts`; no `index` files; climbing above the root; a missing JSON module `not_found`; `~` aliases taken for packages.
  - Graph: `>` not escaped in ids; evidence at one place not merged; a symbol without a container, or a site outside its source's file, passing the check; members contained by their file; external modules without nodes; a site outside its source's file kept.
  - Parser: the type after `as` not a type; `require` with any number of arguments; `declare module` walked; type-only flags lost; the root pruned, so a barrel loses its re-exports; subtrees with `import` pruned; `\x` escapes not decoded.
  - Use cases: semantic results ignored; `CA0001` missing; semantic results outside the inventory lost; cancellation during the graph build unnoticed.
  - The analyzer's nested type imports missed again (the ENG-04 gap), and the type-only detail lost in the contract mapping.
- Benchmark (ADR-0014), 1,000,330 generated lines in 2,995 files. The development machine ran about 2.5 times slower than when ENG-04 was measured (the unchanged ENG-04 code took 20 to 25 s for its semantic pass, against 7.88 s then), so each measure was taken alternately with the merged ENG-04 code, twice:
  - graph build 1.20 to 1.26 s for 104,825 nodes, 182,695 edges and 254,575 sites (the counts are asserted), and 0.65 to 0.82 s without semantic results. A first version took 1.6 to 1.8 s; hash lookups instead of binary searches over long ids, and building ids without formatting, brought it down;
  - parsing on 20 threads, now with module sites, 1.35 to 1.37 s against 1.27 to 1.31 s. A first walk that visited every node cost 25%; the walk now enters only subtrees whose text holds `import` or `require`;
  - the semantic pass with the analyzer's extra pass for import types: 21.2 s on average over six runs, against 21.4 s;
  - full analysis 25.2 to 26.5 s, within the 30 s budget even on the slowed machine. The analyzer's peak is 1.49 GB and the engine process's own peak working set 0.26 GB (measured outside the test on Windows; on Linux the benchmark reports it), so the in-memory graph needs no streaming yet (decision 9).

## Related records

- [ADR-0004](0004-hybrid-analysis-engine.md) (hybrid analysis), [ADR-0008](https://github.com/Khoiiminh/codeatlas-platform/blob/development/docs/adr/0008-evidence-first-ai.md) (evidence-first AI), [ADR-0010](0010-engine-clean-architecture-layering.md) (layers), [ADR-0014](0014-engine-run-model-and-quality-targets.md) (run model and budgets), [ADR-0015](0015-typescript-semantic-analysis.md) (TypeScript semantic analysis)
- Traceable Implementation Plan v1.2: ENG-05, LOC-01, LOC-02, IMP-01, AI-01
