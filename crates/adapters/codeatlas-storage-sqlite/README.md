# codeatlas-storage-sqlite

**Layer:** Adapter (driven)

Implements the application `SnapshotStore` and `GraphReader` ports with SQLite (LOC-01).
`ArtifactStore` remains future work.

**May depend on:** `codeatlas-application`, `codeatlas-core`, `rusqlite` (or equivalent).

**Must not depend on:** other adapter crates, including `codeatlas-protocol`; entrypoints.
Contract conversion for the shared fixtures lives in `tests/fixtures` only (ADR-0010).

**Contains:**
- Schema migrations
- Atomic snapshot publication
- Port behaviour tests driven by `contracts/fixtures`

`SqliteStore::open(path)` opens or initializes a database. `SqliteStore::in_memory()`
is available for tests. Import `SnapshotStore` and `GraphReader` from
`codeatlas_application::storage` to call the ports. Every operation receives a
`RunContext`; list/read errors are explicit, never empty successful results.

```rust,no_run
use codeatlas_application::{RunContext, storage::SnapshotStore};
use codeatlas_storage_sqlite::SqliteStore;
let store = SqliteStore::open("snapshots.sqlite")?;
let snapshots = store.list(None, Some(20), &RunContext::detached())?;
# Ok::<(), codeatlas_application::storage::StorageError>(())
```

Snapshots publish entirely or not at all. Saving an existing id never overwrites it.
Failed runs remain inspectable but cannot become the latest complete snapshot.
Reload validates the checksum, record data and domain graph invariants. Unknown
database versions and corruption return errors; this adapter never resets a file.

See the [physical schema and recovery design](../../../docs/architecture/sqlite-storage.md),
[ADR-0010](../../../docs/adr/0010-engine-clean-architecture-layering.md) and the
[dependency matrix](../../README.md).

Development checks: `cargo test -p codeatlas-storage-sqlite --locked` and
`cargo test -p codeatlas-fixture-tests --test sqlite_ports --locked`. Tests retain
synthetic databases under the configured temporary directory. The CLI does not yet
save snapshots; that integration belongs to CLI-01. QueryGraph belongs to LOC-02.
