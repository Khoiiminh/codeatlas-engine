# codeatlas-cli

**Layer:** Entrypoint (composition root)

The `codeatlas` binary. Parses CLI arguments and configuration, constructs the concrete adapters, injects them into use cases, and either runs a command (`analyze`, `symbols`, `callers`, ...) or starts `codeatlas-runtime` (`serve --stdio`).

`analyze` is implemented; query commands and `serve` remain later work items.

```sh
codeatlas analyze ./my-project
codeatlas analyze ./my-project --db ./snapshots.sqlite --json --workers 4
```

The default database is `.codeatlas/snapshots.sqlite` inside the target. An explicit
database creates no default directory. Progress and safe diagnostics go to stderr;
stdout contains the final result. JSON follows the existing `AnalysisResult`
contract and caps inline diagnostics at 1000; SQLite keeps all of them.

`--db` requires a file-backed path: empty/whitespace, `:memory:` and `file:...`
SQLite URI selectors are rejected. Operator paths become absolute filesystem
paths. Parser workers are limited to `1..=256`; OS worker creation failures fall
back to fewer workers and the calling thread. Windows excludes `.codeatlas`
case variants too; Unix name matching stays case-sensitive.

Exit 0 means saved, including ordinary source/project warnings; exit 1 means saved
with semantic degradation or dropped analyzer relationships. Exit 2 means bad
arguments/input, 3 storage/metadata operation failure, 4 internal inventory/graph/snapshot failure, and 130 cancellation
before publication. Complete describes publication, not perfect analysis coverage.
Output write failures cannot change a committed 0/1 exit code or undo the save.

Node and the analyzer must be installed outside the target. Use `--node` and
`--typescript-analyzer` or `CODEATLAS_NODE` and `CODEATLAS_TYPESCRIPT_ANALYZER`.
Installed sibling discovery and host PATH lookup exclude target-local programs.
Both lexical/canonical roots and intermediate link targets are checked. Only debug
development builds search the source checkout; release builds use installed layout
or explicit/environment paths. Analyzer protocol output is bounded; premature
termination stays visible as `CA2001` even after all files or an empty inventory.
No target scripts or dependency installation are run. Use `analyze --help` for
ignore options and a repository-name override.

Commit/dirty state is unknown in this version. The fingerprints cover scanned
source and requested settings, not every compiler input. Diagnostic free text is
replaced with safe explanations before persistence as well as output.

See the [command design](../../../docs/architecture/cli-analyze.md) for exact
metadata encodings, cancellation semantics and limitations.

**May depend on:** every crate in this workspace.

**Must not depend on:** nothing, but it must contain **no business rules**: only wiring, argument parsing and output formatting

**Contains:**
- Argument parsing
- Configuration loading
- Dependency wiring
- Human/JSON output formatting

See [ADR-0010](../../../docs/adr/0010-engine-clean-architecture-layering.md) and the [dependency matrix](../../README.md).
