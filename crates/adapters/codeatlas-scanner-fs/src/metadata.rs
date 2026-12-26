//! Local metadata adapter. Never executes Git or reads target Git configuration.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use codeatlas_application::publish::SnapshotMetadata;
use codeatlas_application::storage::{
    Repository, SnapshotInfo, Source, Stats, StorageError, check_cancel,
};
use codeatlas_application::{Analysis, AnalyzeOptions, RunContext};
use sha2::{Digest, Sha256};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Each field is unambiguous even when it contains delimiters or zero bytes.
fn field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_be_bytes());
    hash.update(bytes);
}

fn hex(hash: Sha256) -> String {
    codeatlas_core::ContentHash::from_bytes(hash.finalize().into()).to_hex()
}

fn native_path(path: &Path) -> Vec<u8> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect()
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
}

pub fn repository_name(canonical_root: &Path) -> String {
    let mut hash = Sha256::new();
    hash.update(b"codeatlas-root-v1");
    field(&mut hash, &native_path(canonical_root));
    format!("local-{}", hex(hash))
}

/// RFC3339 UTC with nanoseconds; Gregorian civil date conversion, valid 1970..9999.
pub fn timestamp(time: SystemTime) -> Result<String, StorageError> {
    let elapsed = time
        .duration_since(UNIX_EPOCH)
        .map_err(|_| StorageError::Invalid("clock precedes 1970".into()))?;
    timestamp_duration(elapsed)
}

fn timestamp_duration(elapsed: std::time::Duration) -> Result<String, StorageError> {
    let seconds = elapsed.as_secs();
    if seconds > 253_402_300_799 {
        return Err(StorageError::Invalid("clock exceeds year 9999".into()));
    }
    let z = (seconds / 86400) as i64 + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:09}Z",
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60,
        elapsed.subsec_nanos()
    ))
}

pub struct FsSnapshotMetadata {
    pub root: PathBuf,
    pub repository: Option<String>,
    pub engine_version: String,
    pub contract_version: String,
    pub analyzer_program: PathBuf,
    pub analyzer_script: PathBuf,
    pub started: SystemTime,
}

impl SnapshotMetadata for FsSnapshotMetadata {
    fn info(
        &self,
        analysis: &Analysis,
        options: &AnalyzeOptions,
        run: &RunContext<'_>,
    ) -> Result<SnapshotInfo, StorageError> {
        check_cancel(run)?;
        let now = SystemTime::now();
        // A backwards wall clock does not create a reversed timestamp interval.
        let completed = now.max(self.started);
        let repository = self
            .repository
            .clone()
            .unwrap_or_else(|| repository_name(&self.root));
        let mut source = Sha256::new();
        source.update(b"codeatlas-source-v1");
        for file in analysis.inventory.files() {
            check_cancel(run)?;
            field(&mut source, file.path.as_str().as_bytes());
            field(&mut source, file.content_hash.as_bytes());
        }
        let mut config = Sha256::new();
        config.update(b"codeatlas-config-v1");
        // Debug here is NOT a stable encoding: encode each supported setting explicitly.
        for value in [&self.engine_version, &self.contract_version] {
            field(&mut config, value.as_bytes());
        }
        field(&mut config, &native_path(&self.analyzer_program));
        field(&mut config, &native_path(&self.analyzer_script));
        for values in [
            &options.scan.ignore_dir_names,
            &options.scan.include_dir_names,
        ] {
            field(&mut config, &(values.len() as u64).to_be_bytes());
            for value in values {
                check_cancel(run)?;
                field(&mut config, value.as_bytes());
            }
        }
        field(
            &mut config,
            &(options.scan.ignore_dir_paths.len() as u64).to_be_bytes(),
        );
        for path in &options.scan.ignore_dir_paths {
            check_cancel(run)?;
            field(&mut config, path.as_str().as_bytes());
        }
        field(
            &mut config,
            &options
                .scan
                .max_file_bytes
                .unwrap_or(codeatlas_application::DEFAULT_MAX_FILE_BYTES)
                .to_be_bytes(),
        );
        field(
            &mut config,
            &(options.parse.max_problems as u64).to_be_bytes(),
        );
        field(
            &mut config,
            &(options.parse.max_symbols as u64).to_be_bytes(),
        );
        match options.parse.timeout {
            Some(timeout) => {
                field(&mut config, b"some");
                field(&mut config, &timeout.as_nanos().to_be_bytes());
            }
            None => field(&mut config, b"none"),
        }
        let mut id = Sha256::new();
        id.update(b"codeatlas-snapshot-v1");
        field(&mut id, repository.as_bytes());
        field(
            &mut id,
            &completed
                .duration_since(UNIX_EPOCH)
                .map_err(|_| StorageError::Invalid("clock".into()))?
                .as_nanos()
                .to_be_bytes(),
        );
        field(&mut id, &std::process::id().to_be_bytes());
        field(
            &mut id,
            &SEQUENCE.fetch_add(1, Ordering::Relaxed).to_be_bytes(),
        );
        Ok(SnapshotInfo {
            snapshot_id: hex(id),
            repository: Repository {
                name: repository,
                remote_url: None,
            },
            source: Source {
                commit: None,
                dirty: None,
                content_fingerprint: hex(source),
            },
            engine_version: self.engine_version.clone(),
            contract_version: self.contract_version.clone(),
            config_fingerprint: hex(config),
            created_at: timestamp(self.started)?,
            completed_at: Some(timestamp(completed)?),
            status: "complete".into(),
            stats: Stats {
                files: 0,
                nodes: 0,
                edges: 0,
                unresolved_edges: 0,
                diagnostics: 0,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn utc_calendar_boundaries_and_fractions() {
        for (seconds, expected) in [
            (0, "1970-01-01T00:00:00.000000123Z"),
            (86400, "1970-01-02T00:00:00.000000123Z"),
            (951782400, "2000-02-29T00:00:00.000000123Z"),
            (4107542400, "2100-03-01T00:00:00.000000123Z"),
            (253402300799, "9999-12-31T23:59:59.000000123Z"),
        ] {
            assert_eq!(
                timestamp_duration(Duration::new(seconds, 123)).unwrap(),
                expected
            );
        }
        assert!(timestamp(UNIX_EPOCH - Duration::from_secs(1)).is_err());
        assert!(timestamp(UNIX_EPOCH + Duration::from_secs(253402300800)).is_err());
        // Windows SystemTime stores 100ns units; use an exactly representable input
        // for the platform round trip, while testing all nine digits above.
        assert_eq!(
            timestamp(UNIX_EPOCH + Duration::new(0, 123_400_000)).unwrap(),
            "1970-01-01T00:00:00.123400000Z"
        );
    }

    #[test]
    fn identity_is_stable_opaque_and_length_delimited() {
        let first = repository_name(Path::new("synthetic-one"));
        assert_eq!(first, repository_name(Path::new("synthetic-one")));
        assert_eq!(first.len(), 70);
        assert!(!first.contains("synthetic"));
        assert_ne!(first, repository_name(Path::new("synthetic-two")));
        let mut a = Sha256::new();
        field(&mut a, b"ab");
        field(&mut a, b"c");
        let mut b = Sha256::new();
        field(&mut b, b"a");
        field(&mut b, b"bc");
        assert_ne!(hex(a), hex(b));
    }

    #[test]
    fn a1_p06_completion_uses_the_current_clock_and_clamps_backwards_time() {
        let analysis = Analysis {
            inventory: codeatlas_core::Inventory::new(vec![], vec![]).unwrap(),
            graph: codeatlas_application::Graph::from_parts(vec![], vec![]).unwrap(),
            diagnostics: vec![],
            evidence: Default::default(),
            semantic_peak_memory_bytes: None,
        };
        let mut metadata = FsSnapshotMetadata {
            root: "synthetic".into(),
            repository: None,
            engine_version: "test".into(),
            contract_version: "0.1.0".into(),
            analyzer_program: "synthetic-node".into(),
            analyzer_script: "synthetic-script".into(),
            started: SystemTime::now() - Duration::from_secs(60),
        };
        let info = metadata
            .info(
                &analysis,
                &AnalyzeOptions::default(),
                &RunContext::detached(),
            )
            .unwrap();
        assert!(
            info.completed_at.as_ref().unwrap() > &info.created_at,
            "completion must sample time after a past start"
        );
        metadata.started = SystemTime::now() + Duration::from_secs(60);
        let info = metadata
            .info(
                &analysis,
                &AnalyzeOptions::default(),
                &RunContext::detached(),
            )
            .unwrap();
        assert_eq!(
            info.completed_at.as_ref().unwrap(),
            &info.created_at,
            "backwards clock is clamped"
        );
    }
}
