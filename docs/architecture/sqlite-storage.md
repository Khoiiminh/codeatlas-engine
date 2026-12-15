# Local snapshot storage (LOC-01)

Design recorded before implementation. ADR-0006 and ADR-0010 govern this adapter.

## Physical schema and migrations

SQLite application id `1128354865` identifies a CodeAtlas store. `user_version`
is the physical schema version, independent of the contract and engine versions
saved with each snapshot. Version 1 uses one STRICT `snapshots` table:

- `id TEXT PRIMARY KEY`: immutable snapshot identity;
- `payload TEXT NOT NULL`: private, versioned JSON representation of the complete
  application snapshot, including optional metadata, nodes, edges, diagnostics
  and every evidence detail. This is not a canonical contract serialization;
- `digest TEXT NOT NULL`: SHA-256 of the payload, to detect accidental changes
  which remain syntactically valid JSON. It is not authentication against an
  attacker who can change both columns.

Metadata and queries are evaluated from validated snapshots. This first schema
favours correctness and a single stored representation over duplicated indexes.
Reads use a single SQLite read transaction, so concurrent saves/deletes cannot
mix revisions. Large stores may need indexed queries in a later measured change.
No query latency or large-store memory claim is made by LOC-01.

Opening an existing file checks its identity, version and integrity before writing.
The integrity scan uses `integrity_check`, including table-to-index consistency.
The reserved schema prefix is the literal `sqlite_`; a user table such as
`sqliteCache` makes an unversioned database nonempty and prevents initialization.
Unknown databases, unversioned nonempty databases and future versions are rejected;
they are never reset, repaired or downgraded automatically. An empty database is
initialized in one immediate transaction. The DDL, application id and user version
commit together. Failed migrations roll back. Future migrations must keep that
property and have old-version preservation tests before becoming supported.

## Atomic save and recovery

Use SQLite's rollback journal (`DELETE`) and `synchronous=FULL`, not a volatile
or disabled journal. Use bound parameters for all snapshot values. A save checks
status, metadata, statistics and graph invariants before beginning an immediate
transaction. Insert the entire payload and digest, check cancellation again, then
commit. Duplicate ids fail; no replacement or upsert is allowed. Delete is also
transactional. A failed analysis may be saved, but latest selects complete runs
only. Acknowledged commits are subject to the filesystem/device honouring SQLite's
sync requests; no software test proves power-loss durability of hardware.

On cancellation or SQL failure, return an explicit error and roll back. If a commit
has completed, return success rather than a later cancellation error. A process
killed before commit leaves a journal SQLite can recover on reopen. Tests retain
their synthetic databases on D: and exercise process interruption, SQLite's actual
page limit (`SQLITE_FULL`), corrupt bytes/payloads, migration failures and lock
contention. These do not fill the real disk or modify existing user databases.

## Ports and validation

Application-owned snapshot records preserve conceptual contract data without
importing generated wire types or serialization crates. Contract conversion stays
in test tooling. The SQLite adapter never depends on the protocol adapter.

Snapshot validation constructs a domain graph projection and calls
`Graph::from_parts` on save and reload. The original snapshot ids, optional fields
and evidence detail text remain unchanged in storage; legacy fixture edge ids do
not need to be replaced by the domain graph's derived ids. Invalid endpoints,
missing evidence and containers are errors, never filtered away. A failed snapshot
may contain an empty graph. Queries reject incomplete snapshots before traversing.
Statistics must match content for both complete and failed snapshots. External
module ids are derived from the full, nonempty stored specifier using the domain's
bounded-id rule. Symbol short names must match the reconstructed symbol, including
quoted names containing dots. All locations use the portable `RepoPath` rule,
which rejects Windows drive-qualified paths as well as slash-rooted paths.
This includes every supplied optional external-module location; absent locations
remain allowed. Whole-file ranges must start at line 0, character 0. When a symbol's
optional export flag is present, it must agree with the reconstructed domain
symbol; class members cannot claim to be module exports. An absent flag is retained.
Malformed SQLite text, failed column decoding and wrong column types are `Corrupt`;
lock contention, disk exhaustion and availability errors retain their own categories.

Timestamp ordering preserves arbitrary decimal fractions and gives a positive
leap second its own position between `:59` and the following minute. Offsets are
converted to UTC before checking that `:60` falls at a UTC month end. The parser
checks this RFC 3339 placement, without an external table of announced leap seconds.

GraphReader implements only the existing port fixture behaviour: case-insensitive
symbol lookup, breadth-first traversals, stable ordering and explicit truncation.
Symbol lookup folds both strings with the shared locale-independent full Unicode
rule in `codeatlas-core::text::case_fold`, including sigma and multi-letter
expansions; it does not normalize accents or apply language-specific casing.
The rule uses Rust's scalar lowercase mappings plus Unicode 15.1 full-fold overrides.
Search checks cancellation after sorting and truncating, before returning results.
Snapshot listing checks cancellation during final result collection and immediately
before returning, including empty or limited results. Latest scans all repository
snapshots in timestamp order, skipping newer failed snapshots without a list limit.
It checks cancellation during that scan and before returning either the newest
complete snapshot or `NotFound`.
The QueryGraph use case and domain traversal APIs remain LOC-02. Long operations
accept RunContext, check cancellation between records and use bounded lock waits.
`SqliteStore::open_with_context(path, run)` also accepts cancellation before opening
the file, during the integrity scan and between setup stages. The SQLite progress
handler checks every 1,000 virtual-machine instructions and interrupts the scan
when cancelled. A scoped responder thread reads the borrowed token through channels;
the handler is removed and the thread joined before continuing, including on SQL
failure. `open(path)` remains an uncancellable convenience entry point. Cancellation
during initialization can leave a fully committed empty schema; opening never
returns a partly initialized store. A completed save still acknowledges success
even if the token becomes cancelled after commit.
Ports are Send + Sync; SQLite access is serialized per adapter instance. Normal
unit/integration tests are development checks. Independent verification, its
preparation, red teams and benchmarks require separate owner approval.
