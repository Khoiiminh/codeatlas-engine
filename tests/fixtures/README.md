# Source fixtures

Deterministic source repositories that analysers are tested against (FND-04). Every folder here except `src`, `tests` and `target` is a fixture, and the checks below run on all of them automatically; adding a project needs no code change (see "Adding a fixture"). Schema examples and the snapshot-port behaviour scenarios live in [`contracts/fixtures`](../../contracts/fixtures/README.md).

| Path | What it is |
|---|---|
| `synchrostream/repo/` | A small synthetic repository shaped like SynchroStream: a NestJS-style backend (TypeScript), a Next.js-style web app (TSX, plus one `.jsx` and one `.js` file) and an SFU (JavaScript: ESM `.js`/`.mjs`, CommonJS `.cjs`, a JSON import). |
| `synchrostream/expected.json` | The golden answer: every file, symbol, relationship and unresolved reference a complete analysis must report, with 1-based line numbers. |
| `monorepo/` | A monorepo for the TypeScript project model (ENG-04): workspace packages whose configurations extend a shared base; the same specifier `@/lib/format` reaching a different file in each of two packages; a solution `tsconfig.json` whose references own the files (`packages/web`); a `jsconfig.json` CommonJS package; files that no configuration includes (the inferred project); an alias that only another project defines, so it is not found; and an `.mts` file. It grew from `monorepo-minimal` (FND-04). |
| `expected.schema.json` | JSON Schema for every `expected.json`. |
| `src/`, `tests/` | The `codeatlas-fixture-tests` crate (test tooling, not a product crate). |

The fixture is **synthetic**. It copies no code from the real SynchroStream repositories: it only mirrors their shape, so it stays small, stable and free of credentials. It is not runnable; never install dependencies in it.

## What keeps the golden file honest

| Check | Where | Catches |
|---|---|---|
| Every entry points at real source text; the file inventory is exact; the fixture set as a whole covers the FND-04 exit criteria; every fixture folder has `expected.json` | `cargo test -p codeatlas-fixture-tests` (`tests/source_fixtures.rs`, CI job `rust`) | Wrong line, missing or extra file, a covered case removed |
| The pinned TypeScript compiler agrees: inventory, exact diagnostics, import resolution, the declaration every call, reference and heritage edge reaches, the enclosing symbol, the exact symbol list with kinds, lines, parents and export flags (by the ENG-03 rules in `scripts/symbol-rules.ts`), and the complete lists of edges, external modules and unresolved references, with type-only flags and reasons (by `scripts/relationship-rules.ts`, which shares no code with the analyzer, ADR-0017) | `npm run check:fixtures` in `packages/typescript-analyzer` (CI job `typescript-analyzer`) | Wrong call target, wrong caller, missing or extra symbol or relationship, wrong symbol kind, parent, export flag, type-only flag or reason |
| The engine reproduces the golden lists: the scanner the inventory (ENG-01), the parser every file without syntax errors (ENG-02), the Tree-sitter extractor the symbol list exactly (ENG-03), and the TypeScript analyzer every edge and unresolved reference, with ids, positions inside `text`, specifiers and reasons (ENG-04) | `cargo test -p codeatlas-fixture-tests` (`tests/parse_sources.rs`, `tests/symbols.rs`, `tests/semantics.rs`; the last needs Node and `npm ci` in `packages/typescript-analyzer`) | An analyser that drifts from the golden file |
| The whole analysis (`AnalyzeRepository`) turns each fixture into exactly its golden graph: nodes with kinds and export flags, `contains` from the symbol parents, every other edge site by site, the evidence the precedence rules give each site, no diagnostics, the same graph on 1 and 4 threads, and contract nodes and edges that are valid and say what the golden file says (ENG-05, ADR-0017). Without the compiler, the fallback keeps every module site and differs from the compiler only where its test says | `tests/graph.rs`, `tests/fallback.rs` (Node needed for the first) | A graph that loses, adds or mislabels an edge; evidence by the wrong rule; a contract violation |
| The parser and the TypeScript analyzer report the same module sites on the parser's module cases (ENG-05) | `tests/module_sites.rs` (Node needed) | The two module-site rule sets drifting apart |

Both checks fail on planted mistakes; they were tried when FND-04 was written (§5.1 of the Traceable Implementation Plan). For ADR-0017, every entry of the golden files was changed, one at a time, and another model worked out both golden files from the sources and the conventions alone. When a golden file changes, repeat that second check.

## Conventions in `expected.json`

These are the rules future analysers (ENG-01 to ENG-05) must follow to match the golden file. They are written here once; change them only together with the fixture, and increase `revision`.

**Ids.** `file:<path>`, `symbol:<path>#<qualifiedName>` and `external:<specifier>`, with `<path>` relative to the repository root and `/` separators. A member's qualified name is `Owner.member`.

**Lines.** 1-based, as an editor shows them. The canonical contract uses zero-based positions, so convert by subtracting 1. `text` is source text that appears on that line.

**Files.** Every `.ts`, `.mts`, `.cts`, `.tsx`, `.js`, `.mjs`, `.cjs` and `.jsx` file, except declaration files (`.d.ts`, `.d.mts`, `.d.cts`) and anything under `ignoredPaths` (in SynchroStream, `node_modules/` and the build output `backend/dist/`). An ignored folder must exist and contain source-like files, so scanners are really tested against it (ENG-01). Other files, such as `defaults.json`, are not source files. `.mts` and `.cts` count as `typescript`, `.mjs` and `.cjs` as `javascript`.

**Symbols** (exhaustive):
- module-scope declarations: functions, classes, interfaces, type aliases, enums, variables (`const`/`let`/`var`), and `export * as Name` namespaces;
- class members: methods, properties, accessors (as `property`) and constructor parameter properties (as `property`);
- interface members: method signatures (as `method`) and property signatures (as `property`).

Not symbols: constructors, enum members, locals, parameters, members of object literals and of anonymous type literals, and declarations inside `node_modules`. `exported` means exported from the module (ESM `export`, or CommonJS `module.exports`). Members are never module exports.

Constructs these fixtures do not contain (namespaces, overloads and other merged declarations, destructuring, anonymous default exports, `export =`) follow the rules in [`crates/adapters/codeatlas-parser-treesitter/tests/symbols/README.md`](../../crates/adapters/codeatlas-parser-treesitter/tests/symbols/README.md) (ENG-03).

**Edges** (exhaustive):
- `imports`: from the importing file to the module it names, including `import type` and type `import("…")` (marked `typeOnly`), `import("…")` with a literal specifier, and CommonJS `require("…")`. The target is the module actually named (a barrel `index.ts` stays the target), or `external:<specifier>` for packages and `node:` built-ins, installed or not; a specifier is a package when it is a valid package name (`react`, `@scope/name/sub`), so `@/x` and `~x` are aliases. A declaration file next to a scanned JavaScript file stands for that file. The implicit JSX runtime import is not recorded.
- `exports`: re-exports only (`export … from`), from the barrel to the re-exported file.
- `calls`: a call, `new`, tagged template or decorator whose callee resolves to a project symbol, from the innermost enclosing symbol (or the file for top-level statements), at the callee's name. `new X()` targets class `X`; `super(…)` targets the base class and `super.m()` the base method. Calls on built-ins, external packages, locals, parameters and object-literal members are not recorded. Calls through an interface target the interface method, not an implementation.
- `references`: a project symbol used as a value without being called (passed as an argument, listed in decorator metadata, read as `Enum.Member`), and JSX elements (`<Component />`, `<Ns.Component />`). The target is the final declaration, after following import aliases, barrels, namespace re-exports and CommonJS exports. A name read through a namespace (`Ui.Badge`, `ns.value`) counts as the final name, and `Enum.Member` as the enum. Not references: type annotations, member reads (`this.state`, `obj.prop`; only calls through them are recorded), and export lists (`export { a }`, `export default a`, `module.exports = { a }`, `exports.a = a`).
- `extends`, `implements`: between project symbols only (extending a built-in such as `Error` is not recorded). A computed base (`extends mixin(Base)`) is no heritage edge; the call and its arguments are recorded.
- Decorators belong to the declaration they decorate, so a reference inside `@Inject(TOKEN)` on a constructor parameter property comes from that property.

**Unresolved** (exhaustive), with the contract's `UnresolvedReason`:
- `not_found`: a missing module (a relative path, a `paths` alias or another specifier that cannot be a package name; a `file:` specifier is never looked up, so it is always `not_found`), an undeclared global, a name that the imported file does not export, or a call through an import whose module is missing. Two kinds of name are not project symbols, so they are not reported: one imported from a package or a JSON module, and one that exists although nothing declares it, such as a property of a mapped type;
- `ambiguous`: a name exported by two `export *` sources (TypeScript reports TS2308 and silently picks one);
- `dynamic`: an import or `require` whose specifier is computed at run time; `specifier` is the expression text;
- `unsupported`: an import of a module that exists but is not scanned source (here, a JSON module; also CSS, a declaration file without a scanned source, or a file the inventory excludes).

**Details.** An independent reader had to guess these (ADR-0017), so they are written down here:
- The line of a decorated declaration is the line of its name, not of its decorator.
- `text` is any part of the line that contains the name or the specifier.
- `specifier` is the module specifier for imports and re-exports. For an unresolved call or reference, it is the name as it is written (`recordDrift`, `lib.start`), never the module it was imported from.
- Imports and re-exports always come from the file, also inside a function (`import()`, `require`). Everything else comes from the innermost enclosing symbol, so from `logger` in `const logger = createLogger()`.
- A call through a variable that holds a function (`route()`) is a call to that variable.
- A value in an object literal (`{ join: handleJoin }`) is a reference. A call through such a member is not recorded, except through a shorthand member (`{ join }`).
- An ambiguous name is reported where it is used, not where it is imported or re-exported. Both `export *` edges are kept.
- `import { type A }` is not `typeOnly`. Only `import type` and `export type` as a whole are, and a type `import("…")`.

**TypeScript diagnostics.** Exactly the diagnostics TypeScript 6.0.3 reports for the fixture's TypeScript projects (by default `<root>/tsconfig.json`; see `typescriptProjects` below); each corresponds to a deliberate unresolved reference.

## Adding a fixture

Add a fixture for each project shape the analysers must handle (a monorepo, a plain JavaScript service, a framework with unusual conventions). Small, focused fixtures are better than one large one: coverage is required of the set as a whole, not of each fixture.

1. Create `tests/fixtures/<name>/repo/` with the project's source. Write it yourself or reduce a public example; never copy private code or anything with credentials. Use LF line endings and 4-space indentation.
2. Make it type-check with TypeScript 6.0.3:
   - a single project: a `repo/tsconfig.json`;
   - several projects (a monorepo): list each `tsconfig.json` in `typescriptProjects`, relative to the fixture folder (see `monorepo`);
   - a plain JavaScript project with no tsconfig: put a checker-only `checker.tsconfig.json` next to `expected.json`, with `allowJs` and `"include": ["repo"]`, and list it in `typescriptProjects`. That keeps the analysed repository unchanged;
   - files that no configuration includes are in the analyzer's inferred project: list them in a `checker.tsconfig.json` with the analyzer's inferred options (`INFERRED_OPTIONS` in `packages/typescript-analyzer/src/analysis/projects.ts`), last in `typescriptProjects` (see `monorepo`). A `jsconfig.json` gets the defaults tsserver gives it in both checks.
3. Write `tests/fixtures/<name>/expected.json` following the conventions above, with `"fixture": "<name>"` and `"revision": 1`.
4. If the project keeps dependency or build folders (`node_modules/`, `dist/`), list them in `ignoredPaths` and add `!/tests/fixtures/<name>/repo/<folder>/` lines to the root `.gitignore`, so the stand-ins are committed.
5. Run both checks below. Both discover the new fixture automatically. The engine assigns each file to the nearest configuration that includes it, as an editor does (ADR-0015), so list `typescriptProjects` so that each file's first project is that one.

## Changing a fixture

1. Edit the source under `<name>/repo/`, keeping LF line endings (`.gitattributes` enforces them; Prettier ignores this folder because the line numbers are golden).
2. Update `<name>/expected.json` and increase `revision`.
3. Run `cargo test -p codeatlas-fixture-tests` and `npm run check:fixtures` in `packages/typescript-analyzer`. Both must pass.
4. If you changed SynchroStream lines that a seed snapshot in `contracts/fixtures/ports/seeds` was built from, update the seed too: seed positions and content hashes come from that fixture.
