//! Cancellation-aware private-format serialization without cloning an entire snapshot.
use crate::codec;
use codeatlas_application::{RunContext, storage::*};
use sha2::{Digest, Sha256};
use std::io::{self, Write};

struct Payload<'a, 'r> {
    bytes: Vec<u8>,
    hash: Sha256,
    run: &'a RunContext<'r>,
}
impl Write for Payload<'_, '_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        for chunk in bytes.chunks(64 * 1024) {
            if self.run.is_cancelled() {
                return Err(io::Error::other("cancelled"));
            }
            self.bytes.extend_from_slice(chunk);
            self.hash.update(chunk);
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn encode(
    snapshot: &Snapshot,
    run: &RunContext<'_>,
) -> Result<(String, String), StorageError> {
    let payload = Payload {
        bytes: Vec::new(),
        hash: Sha256::new(),
        run,
    };
    let mut writer = io::BufWriter::with_capacity(64 * 1024, payload);
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        writer.write_all(b"{\"info\":")?;
        serde_json::to_writer(
            &mut writer,
            &codec::SnapshotInfo::from(snapshot.info.clone()),
        )?;
        writer.write_all(b",\"nodes\":[")?;
        for (index, node) in snapshot.nodes.iter().enumerate() {
            check_cancel(run)?;
            if index > 0 {
                writer.write_all(b",")?;
            }
            serde_json::to_writer(&mut writer, &codec::SnapshotNode::from(node.clone()))?;
        }
        writer.write_all(b"],\"edges\":[")?;
        for (index, edge) in snapshot.edges.iter().enumerate() {
            check_cancel(run)?;
            if index > 0 {
                writer.write_all(b",")?;
            }
            // Evidence can dominate a single edge. Clone it incrementally, checking each site.
            let mut evidence = Vec::new();
            for item in &edge.evidence {
                check_cancel(run)?;
                evidence.push(item.clone().into());
            }
            let value = codec::SnapshotEdge {
                id: edge.id.clone(),
                kind: edge.kind.clone(),
                source: edge.source.clone(),
                target: edge.target.clone(),
                resolution: edge.resolution.clone(),
                unresolved: edge.unresolved.clone().map(Into::into),
                evidence,
            };
            serde_json::to_writer(&mut writer, &value)?;
        }
        writer.write_all(b"],\"diagnostics\":[")?;
        for (index, d) in snapshot.diagnostics.iter().enumerate() {
            check_cancel(run)?;
            if index > 0 {
                writer.write_all(b",")?;
            }
            serde_json::to_writer(&mut writer, &codec::SnapshotDiagnostic::from(d.clone()))?;
        }
        writer.write_all(b"]}")?;
        Ok(())
    })();
    check_cancel(run)?;
    result.map_err(|_| StorageError::Invalid("snapshot serialization failed".into()))?;
    let writer = writer.into_inner().map_err(|_| {
        if run.is_cancelled() {
            StorageError::Cancelled
        } else {
            StorageError::Invalid("snapshot serialization failed".into())
        }
    })?;
    let payload = String::from_utf8(writer.bytes)
        .map_err(|_| StorageError::Invalid("snapshot encoding".into()))?;
    let digest = codeatlas_core::ContentHash::from_bytes(writer.hash.finalize().into()).to_hex();
    Ok((payload, digest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use codeatlas_application::{CancelFlag, NoProgress};
    #[test]
    fn writer_stops_before_accepting_more_payload() {
        let cancel = CancelFlag::new();
        let run = RunContext::new(&cancel, &NoProgress);
        let mut writer = Payload {
            bytes: vec![],
            hash: Sha256::new(),
            run: &run,
        };
        writer.write_all(b"first").unwrap();
        cancel.cancel();
        assert!(writer.write_all(b"secret").is_err());
        assert_eq!(writer.bytes, b"first");
    }

    #[test]
    fn cancellation_during_serialization_aborts_preparation() {
        use codeatlas_application::{CancellationToken, NoProgress};
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Token(AtomicUsize);
        impl CancellationToken for Token {
            fn is_cancelled(&self) -> bool {
                self.0.fetch_add(1, Ordering::Relaxed) >= 50
            }
        }
        let snapshot = Snapshot {
            info: SnapshotInfo {
                snapshot_id: "synthetic".into(),
                repository: Repository {
                    name: "synthetic".into(),
                    remote_url: None,
                },
                source: Source {
                    commit: None,
                    dirty: None,
                    content_fingerprint: "00".repeat(32),
                },
                contract_version: "0.1.0".into(),
                engine_version: "test".into(),
                config_fingerprint: "00".repeat(32),
                created_at: "2026-12-21T00:00:00Z".into(),
                completed_at: None,
                status: "complete".into(),
                stats: Stats {
                    files: 0,
                    nodes: 0,
                    edges: 0,
                    unresolved_edges: 0,
                    diagnostics: 1000,
                },
            },
            nodes: vec![],
            edges: vec![],
            diagnostics: (0..1000)
                .map(|_| SnapshotDiagnostic {
                    severity: "warning".into(),
                    code: "CA2002".into(),
                    message: "synthetic configuration warning".into(),
                    location: None,
                })
                .collect(),
        };
        let token = Token(AtomicUsize::new(0));
        let start = std::time::Instant::now();
        assert_eq!(
            encode(&snapshot, &RunContext::new(&token, &NoProgress)),
            Err(StorageError::Cancelled)
        );
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        assert!(
            token.0.load(Ordering::Relaxed) > 50,
            "cancellation was reached inside encoding"
        );
    }
}
