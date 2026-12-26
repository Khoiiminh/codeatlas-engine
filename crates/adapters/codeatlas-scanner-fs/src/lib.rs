//! codeatlas-scanner-fs: Adapter (driven): filesystem SourceScanner (ENG-01) and
//! SourceReader (ENG-02).
//!
//! Walks a repository on the local disk and builds the source inventory. The rules (which
//! files are source, which folders to skip) come from `codeatlas-core`; this crate only does
//! the I/O: walking, `.gitignore` matching, reading and hashing.
//!
//! Allowed workspace dependencies are listed in crates/README.md (ADR-0010).

use std::fs;
use std::io::Read;
use std::path::{Component, Path};
use std::sync::{Arc, Mutex, PoisonError};

use codeatlas_application::{
    Phase, ReadError, RunContext, ScanError, ScanRequest, SourceReader, SourceScanner,
};
use codeatlas_core::{
    ContentHash, IgnorePolicy, Inventory, Language, RepoPath, SkipReason, SkippedEntry, SourceFile,
};
use ignore::WalkBuilder;
use sha2::{Digest, Sha256};

pub mod metadata;

/// [`SourceScanner`] for a working tree on the local file system.
#[derive(Debug, Default, Clone, Copy)]
pub struct FsSourceScanner;

impl SourceScanner for FsSourceScanner {
    fn scan(&self, request: &ScanRequest, run: &RunContext<'_>) -> Result<Inventory, ScanError> {
        let root = request.root.as_path();
        match fs::metadata(root) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(ScanError::RootNotDirectory(root.to_path_buf())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(ScanError::RootNotFound(root.to_path_buf()));
            }
            Err(e) => {
                return Err(ScanError::Io {
                    path: root.to_path_buf(),
                    message: e.to_string(),
                });
            }
        }

        // Folders the policy skips are recorded while the walker prunes them, so it never
        // descends into node_modules and the like.
        let pruned: Arc<Mutex<Vec<SkippedEntry>>> = Arc::default();
        let walker = {
            let pruned = Arc::clone(&pruned);
            let policy: IgnorePolicy = request.policy.clone();
            let root = root.to_path_buf();
            WalkBuilder::new(&root)
                // Only the repository's own .gitignore files: no parent folders, no global or
                // user excludes, no .ignore files, and hidden files are not special. The result
                // then depends only on what is inside the root.
                .standard_filters(false)
                .git_ignore(true)
                .require_git(false)
                .follow_links(false)
                .sort_by_file_name(|a, b| a.cmp(b))
                .filter_entry(move |entry| {
                    let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
                    if entry.depth() == 0 || !is_dir {
                        return true;
                    }
                    let path = repo_path(&root, entry.path()).unwrap_or_else(|lossy| lossy);
                    if policy.ignores_dir(&path) {
                        pruned
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(SkippedEntry {
                                path,
                                reason: SkipReason::IgnoredDirectory,
                            });
                        return false;
                    }
                    true
                })
                .build()
        };

        let mut files = Vec::new();
        let mut skipped = Vec::new();
        for result in walker {
            if run.is_cancelled() {
                return Err(ScanError::Cancelled);
            }
            let entry = match result {
                Ok(entry) => entry,
                Err(err) => {
                    skipped.push(unreadable(root, &err)?);
                    continue;
                }
            };
            if entry.depth() == 0 {
                continue;
            }
            let Some(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                continue;
            }
            let language = source_language(entry.path().file_name().unwrap_or_default());
            let path = match repo_path(root, entry.path()) {
                Ok(path) => path,
                Err(lossy) => {
                    if let Some(skip) = invalid_native_entry(
                        lossy,
                        entry.path().to_str().is_some(),
                        file_type.is_file(),
                        language,
                    ) {
                        skipped.push(skip);
                    }
                    continue;
                }
            };
            if file_type.is_symlink() {
                skipped.push(SkippedEntry {
                    path,
                    reason: SkipReason::Symlink,
                });
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let Some(language) = language else {
                continue;
            };
            match read_source(entry.path(), request.max_file_bytes) {
                Ok((size_bytes, content_hash)) => {
                    files.push(SourceFile {
                        path,
                        language,
                        size_bytes,
                        content_hash,
                    });
                    run.report(Phase::Scan, files.len(), None);
                }
                Err(reason) => skipped.push(SkippedEntry { path, reason }),
            }
        }

        skipped.extend(
            Arc::try_unwrap(pruned)
                .map(|m| m.into_inner().unwrap_or_else(PoisonError::into_inner))
                .unwrap_or_else(|shared| {
                    shared
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone()
                }),
        );
        Inventory::new(files, skipped).map_err(|e| ScanError::InvalidInventory(e.to_string()))
    }
}

/// [`SourceReader`] for files inventoried by [`FsSourceScanner`] on the local file system.
///
/// It reads the file again and returns its text only if the size and SHA-256 still match the
/// inventory, so a parse result always describes the content that was scanned.
#[derive(Debug, Default, Clone, Copy)]
pub struct FsSourceReader;

impl SourceReader for FsSourceReader {
    fn read(&self, root: &Path, file: &SourceFile) -> Result<String, ReadError> {
        let mut full = root.to_path_buf();
        full.extend(file.path.as_str().split('/'));
        // Never follow a link that appeared after the scan: the scanner reported links instead.
        let meta = fs::symlink_metadata(&full).map_err(|e| ReadError::Io(e.to_string()))?;
        if !meta.is_file() || meta.len() != file.size_bytes {
            return Err(ReadError::ChangedSinceScan);
        }
        read_snapshot(
            fs::File::open(&full).map_err(|e| ReadError::Io(e.to_string()))?,
            file,
        )
    }
}

fn read_snapshot(reader: impl Read, file: &SourceFile) -> Result<String, ReadError> {
    let bytes = read_stream(reader, file.size_bytes).map_err(|e| ReadError::Io(e.to_string()))?;
    if bytes.len() as u64 != file.size_bytes {
        return Err(ReadError::ChangedSinceScan);
    }
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    if ContentHash::from_bytes(digest) != file.content_hash {
        return Err(ReadError::ChangedSinceScan);
    }
    String::from_utf8(bytes).map_err(|_| ReadError::NotUtf8)
}

fn read_stream(reader: impl Read, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Size and SHA-256 of a source file, or the reason it cannot be used.
fn read_source(path: &Path, max_bytes: u64) -> Result<(u64, ContentHash), SkipReason> {
    let unreadable = |e: std::io::Error| SkipReason::Unreadable {
        message: e.to_string(),
    };
    let file = fs::File::open(path).map_err(unreadable)?;
    let size = file.metadata().map_err(unreadable)?.len();
    if size > max_bytes {
        return Err(SkipReason::TooLarge {
            size_bytes: size,
            limit_bytes: max_bytes,
        });
    }
    scan_stream(file, size, max_bytes)
}

fn scan_stream(
    reader: impl Read,
    size: u64,
    max_bytes: u64,
) -> Result<(u64, ContentHash), SkipReason> {
    if size > max_bytes {
        return Err(SkipReason::TooLarge {
            size_bytes: size,
            limit_bytes: max_bytes,
        });
    }
    let bytes = read_stream(reader, max_bytes).map_err(|e| SkipReason::Unreadable {
        message: e.to_string(),
    })?;
    if bytes.len() as u64 > max_bytes {
        return Err(SkipReason::TooLarge {
            size_bytes: size.max(bytes.len() as u64),
            limit_bytes: max_bytes,
        });
    }
    if std::str::from_utf8(&bytes).is_err() {
        return Err(SkipReason::NotUtf8);
    }
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    Ok((bytes.len() as u64, ContentHash::from_bytes(digest)))
}

fn source_language(name: &std::ffi::OsStr) -> Option<Language> {
    // Classification needs only the actual filename, not a representable RepoPath.
    // A synthetic parent and a harmless replacement preserve extension/declaration rules.
    RepoPath::new(format!(
        "source/{}",
        name.to_string_lossy().replace(char::from(92), "_")
    ))
    .ok()
    .and_then(|p| Language::detect(&p))
}

fn invalid_native_entry(
    path: RepoPath,
    unicode: bool,
    regular: bool,
    language: Option<Language>,
) -> Option<SkippedEntry> {
    if regular && language.is_none() {
        return None;
    }
    Some(SkippedEntry {
        path,
        reason: if unicode {
            SkipReason::UnrepresentablePath
        } else {
            SkipReason::NonUnicodePath
        },
    })
}

/// `path` relative to `root` as a [`RepoPath`]. An invalid native name gives `Err`
/// with a distinct opaque identifier, so the skip can be reported without its raw name.
fn repo_path(root: &Path, path: &Path) -> Result<RepoPath, RepoPath> {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let mut lossless = true;
    let segments: Vec<String> = relative
        .components()
        .filter_map(|c| match c {
            Component::Normal(name) => Some(match name.to_str() {
                Some(s) => s.to_string(),
                None => {
                    lossless = false;
                    name.to_string_lossy().into_owned()
                }
            }),
            _ => None,
        })
        .collect();
    repo_path_text(
        segments.join("/"),
        lossless,
        relative.as_os_str().as_encoded_bytes(),
    )
}

fn repo_path_text(text: String, lossless: bool, identity: &[u8]) -> Result<RepoPath, RepoPath> {
    if lossless && let Ok(path) = RepoPath::new(text) {
        return Ok(path);
    }
    let identity = ContentHash::from_bytes(Sha256::digest(identity).into()).to_hex();
    Err(RepoPath::new(format!("<unrepresentable-{identity}>")).expect("opaque identifier is valid"))
}

/// A walk error becomes a skipped entry when it names a path inside the root; otherwise the
/// scan cannot be trusted and fails.
fn unreadable(root: &Path, err: &ignore::Error) -> Result<SkippedEntry, ScanError> {
    fn path_of(err: &ignore::Error) -> Option<&Path> {
        match err {
            ignore::Error::WithPath { path, .. } => Some(path),
            ignore::Error::WithDepth { err, .. } | ignore::Error::WithLineNumber { err, .. } => {
                path_of(err)
            }
            ignore::Error::Partial(errs) => errs.iter().find_map(path_of),
            _ => None,
        }
    }
    match path_of(err).filter(|p| p.starts_with(root) && *p != root) {
        Some(path) => Ok(SkippedEntry {
            path: repo_path(root, path).unwrap_or_else(|lossy| lossy),
            reason: SkipReason::Unreadable {
                message: err.to_string(),
            },
        }),
        None => Err(ScanError::Io {
            path: root.to_path_buf(),
            message: err.to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    #[test]
    fn a1_s03_language_uses_the_actual_filename_even_when_repo_path_is_invalid() {
        let name = format!("PRIVATE{}one.ts", char::from(92));
        assert!(RepoPath::new(&name).is_err());
        assert_eq!(
            source_language(std::ffi::OsStr::new(&name)),
            Some(Language::TypeScript)
        );
    }

    #[test]
    fn n04_invalid_regular_names_only_skip_supported_source_files() {
        for unicode in [true, false] {
            for (extension, count) in [("png", 0), ("json", 0), ("txt", 0), ("ts", 1), ("js", 1)] {
                let name = format!("PRIVATE{}file.{extension}", char::from(92));
                let opaque = repo_path_text(name.clone(), unicode, name.as_bytes()).unwrap_err();
                let skipped = invalid_native_entry(
                    opaque,
                    unicode,
                    true,
                    source_language(std::ffi::OsStr::new(&name)),
                )
                .into_iter()
                .collect();
                let inventory = Inventory::new(vec![], skipped).unwrap();
                assert_eq!(
                    inventory.skipped().len(),
                    count,
                    "{extension}, unicode={unicode}"
                );
                assert_eq!(inventory.diagnostics().len(), count);
                assert!(
                    inventory
                        .diagnostics()
                        .iter()
                        .all(|d| d.code.as_str() == "CA0001")
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn n04_native_unrepresentable_non_source_is_ignored_but_source_is_skipped() {
        let temp = tempfile::tempdir().unwrap();
        for extension in ["png", "json", "txt", "ts"] {
            fs::write(
                temp.path()
                    .join(format!("PRIVATE{}file.{extension}", char::from(92))),
                "synthetic",
            )
            .unwrap();
        }
        let inventory = FsSourceScanner
            .scan(
                &ScanRequest {
                    root: temp.path().into(),
                    policy: IgnorePolicy::none(),
                    max_file_bytes: 1024,
                },
                &RunContext::detached(),
            )
            .unwrap();
        assert!(inventory.files().is_empty());
        assert_eq!(inventory.skipped().len(), 1);
        assert_eq!(inventory.diagnostics().len(), 1);
        assert_eq!(inventory.diagnostics()[0].code.as_str(), "CA0001");
    }

    #[test]
    fn a1_s03_invalid_names_have_distinct_opaque_skip_identifiers() {
        let a = format!("PRIVATE{}one.ts", char::from(92));
        let b = format!("PRIVATE{}two.ts", char::from(92));
        let first = repo_path_text(a.clone(), true, a.as_bytes()).unwrap_err();
        let second = repo_path_text(b.clone(), true, b.as_bytes()).unwrap_err();
        assert_ne!(first, second);
        assert!(!first.as_str().contains("PRIVATE"));
        let inventory = Inventory::new(
            vec![],
            vec![SkippedEntry {
                path: first,
                reason: SkipReason::UnrepresentablePath,
            }],
        )
        .unwrap();
        assert_eq!(inventory.diagnostics()[0].code.as_str(), "CA0001");
    }

    #[cfg(unix)]
    #[test]
    fn a1_s03_posix_backslash_source_is_an_explicit_skip() {
        let temp = tempfile::tempdir().unwrap();
        let filename = format!("PRIVATE{}source.ts", char::from(92));
        fs::write(temp.path().join(filename), "export {};").unwrap();
        let inventory = FsSourceScanner
            .scan(
                &ScanRequest {
                    root: temp.path().into(),
                    policy: IgnorePolicy::none(),
                    max_file_bytes: 1024,
                },
                &RunContext::detached(),
            )
            .unwrap();
        assert!(inventory.files().is_empty());
        assert_eq!(inventory.diagnostics().len(), 1);
        assert_eq!(inventory.diagnostics()[0].code.as_str(), "CA0001");
        assert!(!inventory.skipped()[0].path.as_str().contains("PRIVATE"));
    }

    #[test]
    fn a1_s07_scanner_bounds_growth_after_metadata() {
        let mut reader = std::io::Cursor::new(vec![b'x'; 1024]);
        let result = scan_stream(&mut reader, 4, 8);
        assert!(
            matches!(result, Err(SkipReason::TooLarge { limit_bytes: 8, .. })),
            "{result:?}"
        );
        assert_eq!(
            reader.position(),
            9,
            "never read beyond the limit plus one sentinel byte"
        );
    }

    #[test]
    fn a1_s07_source_reader_bounds_growth_after_metadata() {
        let mut reader = std::io::Cursor::new(vec![b'x'; 1024]);
        let file = SourceFile {
            path: RepoPath::new("a.ts").unwrap(),
            language: Language::TypeScript,
            size_bytes: 4,
            content_hash: ContentHash::from_bytes([0; 32]),
        };
        assert_eq!(
            read_snapshot(&mut reader, &file),
            Err(ReadError::ChangedSinceScan)
        );
        assert_eq!(
            reader.position(),
            5,
            "reader must stop before hashing excess bytes"
        );
    }

    #[test]
    fn a1_s04_codeatlas_case_variants_follow_platform_policy() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join(".CodeAtlas")).unwrap();
        fs::write(temp.path().join(".CodeAtlas/a.ts"), "export {};").unwrap();
        let inventory = FsSourceScanner
            .scan(
                &ScanRequest {
                    root: temp.path().into(),
                    policy: IgnorePolicy::none().ignore_name(".codeatlas"),
                    max_file_bytes: 1024,
                },
                &RunContext::detached(),
            )
            .unwrap();
        assert_eq!(inventory.files().len(), usize::from(!cfg!(windows)));
        if cfg!(windows) {
            assert!(inventory.diagnostics().is_empty());
        }
    }

    fn refused() -> ignore::Error {
        ignore::Error::Io(io::Error::other("refused"))
    }

    fn refused_at(path: &str) -> ignore::Error {
        ignore::Error::WithPath {
            path: path.into(),
            err: Box::new(refused()),
        }
    }

    #[test]
    fn only_a_walk_error_inside_the_root_becomes_a_skipped_entry() {
        let root = Path::new("repo");
        let skipped = unreadable(root, &refused_at("repo/locked")).unwrap();
        assert_eq!(skipped.path.as_str(), "locked");
        assert!(matches!(skipped.reason, SkipReason::Unreadable { .. }));
        // The root itself, two folders outside it, and an error that names no path.
        for error in [
            refused_at("repo"),
            refused_at("elsewhere/locked"),
            refused_at("repository/locked"),
            refused(),
        ] {
            assert!(
                matches!(unreadable(root, &error), Err(ScanError::Io { .. })),
                "{error}"
            );
        }
    }
}
