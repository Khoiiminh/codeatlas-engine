# CLI analysis and publication (CLI-01)

The owner approved this design before implementation. ADR-0010, ADR-0014,
ADR-0015 and ADR-0016 remain unchanged.

`codeatlas analyze [PATH]` defaults to the current directory. Options are `--db
PATH`, `--json`, `--workers N` (`1..=256`), repeatable `--ignore-dir NAME` and
`--ignore-path RELATIVE_PATH`, `--node PATH`, `--typescript-analyzer PATH`, and
`--repository NAME`. Help and version exit successfully.

The default database is `<root>/.codeatlas/snapshots.sqlite`. An explicit database
never creates the default directory. Analysis always excludes `.codeatlas`
without editing the target's ignore files. Default database directory/file links
(including Windows reparse points) are rejected. Explicit database paths are
operator-selected and resolved to absolute literal filesystem paths. Empty or
whitespace-only database selectors, `:memory:` and SQLite `file:...` URI selectors
are invalid input (exit 2). File-backed SQLite opens omit URI mode and require a
durable rollback journal; the explicit `SqliteStore::in_memory()` API stays
separate. Windows also excludes ASCII case variants such as `.CodeAtlas`;
Unix ignore-name matching remains case-sensitive. Path inspection does not provide operating-system isolation
against another process replacing directories concurrently.

## Boundaries and publication

The CLI loads configuration, wires adapters, handles signals and formats output.
`AnalyzeAndSave` owns analysis, snapshot assembly, validation and publication through
`SnapshotStore`. Application code has no I/O or external dependencies. Metadata
comes through an application port implemented by the filesystem adapter. Public
JSON conversion stays in `codeatlas-protocol`; SQLite has no protocol dependency.

Only a complete, validated snapshot is submitted to the store. Complete means the
run finished, not that every source file or relationship was understood. All
diagnostics are stored; inline JSON diagnostics are capped at 1000 and explicitly
marked `diagnosticsTruncated`. Stdout contains only the final result; progress and
safe diagnostics use stderr. JSON uses the existing `AnalysisResult` contract.

Exit codes: 0 means saved, including normal source/project diagnostics and
unresolved references; 1 means saved with engine degradation (`CA2001` or `CA3001`);
2 means invalid arguments/input; 3 means storage failure; 4 means internal
inconsistency; 130 means cancelled before publication.

Invalid scanner inventories and invalid snapshots assembled by the engine are
internal inconsistencies (exit 4), detected before `store.save`. Genuine scan/input
failures remain exit 2; storage and metadata operation failures remain exit 3.
Result, error, help and version writes are fallible. A closed output stream never
changes the committed exit 0/1 or turns a saved snapshot into a reported rollback.
An available stream receives a safe indication where possible; no text fallback
is appended to successful JSON, which already includes its diagnostics. When both
streams are closed there can be no console indication, but the saved database and
exit code retain their meaning.

## Metadata and freshness

Repository identity defaults to `local-` followed by SHA-256 of the canonical root's
platform-native bytes, domain-separated with `codeatlas-root-v1` and an unsigned
64-bit big-endian byte length. Unix uses raw OS bytes; Windows uses UTF-16LE code
units. It is deterministic for the same canonical path and platform, not portable
across moves or operating systems. A hash conceals the literal path, but is not a
secret against someone guessing paths. `--repository` overrides the identity;
`remote_url` is absent. No Git command or target Git configuration is executed.
Commit and dirty state are unknown in this version and this limitation is reported.

SHA-256 input records use a domain string followed by length-prefixed fields
(unsigned 64-bit big-endian byte length, then bytes). The source domain is
`codeatlas-source-v1`; each inventory file, in path order, contributes its UTF-8
relative path and 32-byte content hash. The configuration domain is
`codeatlas-config-v1`; fields occur in this order:

1. Engine version and contract version, UTF-8.
2. Canonical selected Node and analyzer-script paths, using the native-byte rule
   above. This records selection, not executable-content attestation.
3. Extra ignored folder names, then included folder names: each list starts with
   its count (8 big-endian bytes inside a length-prefixed field), then UTF-8 names.
4. Extra ignored relative paths: count in the same format, then UTF-8 paths.
5. Effective maximum source bytes, maximum parser problems and maximum symbols:
   each integer is 8 big-endian bytes inside a length-prefixed field.
6. The UTF-8 field `some` followed by timeout nanoseconds (16 big-endian bytes),
   or the single field `none` for no timeout.

The CLI sorts/deduplicates extra ignore names/paths. The application always adds
the mandatory `.codeatlas` exclusion before metadata is computed. Worker count
and output/database locations are excluded.
These fingerprints describe the selected scanned bytes and requested settings.
They do not establish an atomic checkout or capture every compiler configuration,
dependency or external input. CLI-02 must report freshness as uncheckable when
those inputs cannot be checked; matching source hashes alone cannot prove freshness.

Snapshot IDs use domain `codeatlas-snapshot-v1`, followed by length-prefixed fields:
UTF-8 repository identity, completed-time nanoseconds since Unix epoch (16
big-endian bytes), process ID (4 big-endian bytes) and process-local sequence
(8 big-endian bytes, starting at zero). IDs are opaque, not credentials; collisions
fail without overwriting. Timestamps use RFC 3339 UTC from SystemTime. The public
contract version and SQLite physical schema version remain separate.

## Privacy and trusted programs

Diagnostic codes, severities and validated repository-relative locations survive.
Diagnostic free text is replaced with code-specific, fixed explanations before
storage or output: raw stderr, source snippets and arbitrary host paths cannot
cross that boundary. This intentionally loses low-level error detail and says so.
Console locations are escaped; errors never echo user-supplied paths or raw payloads.

Node/analyzer precedence is explicit option, environment override, then trusted
installation discovery. The environment overrides are `CODEATLAS_NODE` and
`CODEATLAS_TYPESCRIPT_ANALYZER`; explicit flags take precedence over them.
Installed builds search the executable's sibling analyzer layout. Only debug
development builds may also search the build-time source checkout; release builds
do not search that checkout. Both the operator's absolute lexical root and its
canonical root are retained during program selection. Every explicit, environment
and discovered candidate is checked against both roots, including every existing
intermediate link target, its lexical spelling and final canonical target. A path
that enters the target through one link and escapes through another is rejected.
Selection walks components with `symlink_metadata` and resolves each `read_link`
hop separately, with a maximum of 40 hops. Loops, excessive indirection and
uninspectable or ambiguous Windows device paths are invalid input (exit 2).
Recognized DOS/UNC link namespaces are normalized before component inspection;
relative targets are resolved from their link's parent. Missing trusted tools
still degrade through `CA2001` after their existing ancestors are inspected. A `..` traversal requires an existing directory, including after resolving a link. Missing or non-directory components make the selected program unavailable; subsequent components receive lexical containment checks only, so a broken path cannot revive a real executable or follow further links. Lexical entry into the analyzed root and traversal above the filesystem root still reject with exit 2.
Terminal directory markers (`/` or `/.`, and native Windows backslash forms) are
retained through final link expansion. They cannot select a regular executable;
outside paths degrade through `CA2001`, while target-local paths still reject.
Every next component, including `..`, requires both directory metadata and an
actual search check through `directory/.`. Permission/access errors fail closed
with exit 2. On Unix, a successful selection must also agree with kernel lookup
of the original absolute path. These checks do not prevent concurrent replacement.
No shell, repository
scripts, package installation, plugins or executable target configuration is used.
Inherited Node injection variables are removed when launching the analyzer.

## Cancellation and limits

The default parser worker count is available host parallelism capped at 256.
Failure to create an OS worker thread reduces parallelism and leaves the calling
thread processing the shared queue; files are not lost and worker creation does
not panic. Source scanning and re-reading use an open stream capped at the allowed
size plus one sentinel byte. Growth beyond the scan limit is `TooLarge`; growth
beyond an inventoried size is `ChangedSinceScan`, before excess bytes are hashed
or parsed. Source filenames that cannot be represented by `RepoPath`, including
literal POSIX backslashes, produce explicit `CA0001` skips with distinct opaque
identifiers instead of raw names or silent omissions.
Unrepresentable regular non-source files are ignored, just like representable
non-source files. SQLite integrity-helper startup failure returns a storage
unavailability error; analyzer pipe-helper startup failure returns semantic
unavailability. Partial analyzer setup kills and waits for its child and joins
any helpers already started.

Analyzer stdout has an eight-line bounded queue, an 8 MiB line limit (including
its newline), a 256 MiB total-byte budget, and at most
`min(1_000_000, 16_384 + 32 * inventory_files)` messages. These are protocol input
limits, not a claim about the total compiler/decoded-graph heap size. Overflow
stops the analyzer and reports `CA2001`. The receive side is closed before reader
threads are joined, including cancellation with a full queue. The 50 ms wait poll
remains responsive; blank lines, project/problem traffic, duplicate file reports
and reports outside the inventory do not renew the stall timer. The accepted Hello
and first valid result/failure for each inventory file renew it. Premature exit,
Fatal, Invalid and Stalled outcomes retain a run-level `CA2001` even for an empty
inventory or after every file was reported; valid per-file results remain usable.
The retained run-level stop detail is capped at 1,024 UTF-8 bytes. Per-file stop
reasons are at most 192 bytes; oversized details become a fixed short reason,
and application diagnostics also avoid formatting oversized raw reasons per file.

Ctrl+C sets the shared token before database opening or analysis. Assembly and
storage preparation poll it; the semantic adapter kills and waits for the Node
child. Cancellation before commit rolls back; successful commit remains success
even if cancellation arrives afterwards. No in-progress snapshot is published.
The one-second target is tested for controlled workloads; filesystem I/O, OS
scheduling, whole-graph validation/sorting and an already-running durable SQLite
commit cannot have an absolute cross-machine wall-clock guarantee. The CLI test
sets the same token that the Ctrl+C handler sets; it does not inject a native
console signal. These limits must remain visible.

Tests and assistant-run smoke checks use synthetic repositories only. The real
private SynchroStream acceptance criterion remains a separate owner-run check.
