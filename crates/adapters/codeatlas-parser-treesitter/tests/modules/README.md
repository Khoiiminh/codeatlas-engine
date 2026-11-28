# Module cases (ENG-05)

Each source file here is parsed by `TreeSitterParser`, and `tests/modules.rs` checks the modules it names (`ModuleSite`) against the list in that test: the specifier's text and place on its line, its decoded value, whether it is a re-export, type-only or computed. `codeatlas-fixture-tests` (`tests/module_sites.rs`) runs the TypeScript analyzer on a copy of the same files and requires the same sites, so the parser's rules and the analyzer's walker cannot drift apart.

## What a module site is

The sites the analyzer reports ([ADR-0015](../../../../../docs/adr/0015-typescript-semantic-analysis.md) decision 8, and [ADR-0016](../../../../../docs/adr/0016-unified-graph-and-evidence-precedence.md) decision 2):

| Syntax | Site |
|---|---|
| `import … from "x"`, `import "x"` | import; type-only for `import type` (not for `import type from "x"`, a default import named `type`, nor for `import { type A }`) |
| `import x = require("x")` | import; type-only for `import type x = require(…)` |
| `export … from "x"`, `export * from "x"` | re-export; type-only for `export type` |
| `require("x")` with exactly one argument | import, outside types; comments do not count as arguments |
| `import("x")`, `import("x", options)` | import; nothing inside its arguments is visited |
| `import("x")` in a type: `typeof import("x")`, `import("x").T`, type arguments, `implements`, `as`, `satisfies` | type-only import; only a string specifier |

A string or a template without `${…}` is a literal, with its escapes decoded (`\x2E`, `\u{2e}`, surrogate pairs, line continuations). Anything else is computed, and the specifier is the expression's text, with its parentheses. Nothing inside `declare module "x" { … }` is a site; a `namespace` is code, so imports inside it are.

## Conventions

- The extension selects the language, as in the scanner. Every case must parse without syntax problems.
- Files use LF line endings (`.gitattributes`), because the expected positions are columns on lines.

## Known grammar limits

`tree-sitter-typescript` 0.23 does not parse `import("x")` in the type arguments of a class's `extends` clause (`class A extends B<import("x").T> {}`) or of a generic call (`f<import("x").T>()`): such a file has a syntax problem (`CA1001`), and where the compiler ran, its answer decides (`codeatlas_core::combine`). These forms are not among the cases.

| Case | Checks |
|---|---|
| `forms.ts` | Every statement form, type-only flags, `import type` as a default import's name, escapes, templates, computed specifiers, calls inside a function, a namespace, and a skipped `declare module` |
| `types.ts` | `import(…)` in every type position (annotations, return types, `implements`, interface `extends` and members, angle-bracket assertions, `as`, `satisfies`, defaults of type parameters, `typeof`) and a value `import(…)` next to a type one |
| `commonjs.js` | `require` with one argument only, a comment in the arguments, a template, an escape, a computed and a parenthesized specifier, a nested `require` that is not visited, `import.meta` |
| `component.tsx` | Imports in a TSX component, a lazy `import(…)`, and a string in a JSX attribute that is not a site |
