//! ENG-02: `FsSourceReader` returns exactly the content the scanner inventoried.

use std::fs;
use std::path::Path;

use codeatlas_application::{ReadError, RunContext, ScanOptions, ScanRepository, SourceReader};
use codeatlas_core::{Inventory, SourceFile};
use codeatlas_scanner_fs::{FsSourceReader, FsSourceScanner};
use tempfile::TempDir;

fn scanned(files: &[(&str, &str)]) -> (TempDir, Inventory) {
    let dir = tempfile::tempdir().unwrap();
    for (path, content) in files {
        let full = dir.path().join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }
    let inventory = ScanRepository::new(&FsSourceScanner)
        .execute(
            dir.path().to_path_buf(),
            &ScanOptions::default(),
            &RunContext::detached(),
        )
        .unwrap();
    (dir, inventory)
}

fn file<'a>(inventory: &'a Inventory, path: &str) -> &'a SourceFile {
    inventory
        .files()
        .iter()
        .find(|f| f.path.as_str() == path)
        .unwrap()
}

#[test]
fn reads_unchanged_files() {
    let (dir, inventory) = scanned(&[("src/a.ts", "export const a = 1;\n"), ("b.js", "é\r\n")]);
    assert_eq!(
        FsSourceReader.read(dir.path(), file(&inventory, "src/a.ts")),
        Ok("export const a = 1;\n".to_string())
    );
    assert_eq!(
        FsSourceReader.read(dir.path(), file(&inventory, "b.js")),
        Ok("é\r\n".to_string())
    );
}

#[test]
fn a_file_edited_after_the_scan_is_refused() {
    let (dir, inventory) = scanned(&[("same-size.ts", "const a = 1;\n"), ("grown.ts", "x\n")]);
    // Same length, different content: only the hash can tell.
    fs::write(dir.path().join("same-size.ts"), "const b = 2;\n").unwrap();
    fs::write(dir.path().join("grown.ts"), "x\ny\n").unwrap();
    for path in ["same-size.ts", "grown.ts"] {
        assert_eq!(
            FsSourceReader.read(dir.path(), file(&inventory, path)),
            Err(ReadError::ChangedSinceScan),
            "{path}"
        );
    }
}

#[test]
fn a_link_to_an_identical_file_is_refused() {
    let (dir, inventory) = scanned(&[("a.ts", "export const a = 1;\n")]);
    let elsewhere = tempfile::tempdir().unwrap();
    let copy = elsewhere.path().join("copy.ts");
    fs::rename(dir.path().join("a.ts"), &copy).unwrap();
    if !symlink(&copy, &dir.path().join("a.ts")) {
        // As in edge_cases.rs: CI can create symlinks on every system, so there this must run.
        assert!(
            std::env::var_os("CI").is_none(),
            "CI must be able to create symlinks"
        );
        eprintln!("symlinks not available here; skipping");
        return;
    }
    assert_eq!(
        FsSourceReader.read(dir.path(), file(&inventory, "a.ts")),
        Err(ReadError::ChangedSinceScan)
    );
}

/// The size of a link is not the size of its target: on Linux and macOS it is the length of
/// the target's path, on Windows it is 0. So a link can have exactly the size the scan found,
/// and only its kind shows that it is not the file. Without that check, a link to a device
/// such as `/dev/zero` would be read for ever.
#[test]
fn a_link_of_the_expected_size_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let link = dir.path().join("a.ts");
    if !symlink(Path::new("target.txt"), &link) {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI must be able to create symlinks"
        );
        eprintln!("symlinks not available here; skipping");
        return;
    }
    // The target gets exactly as many bytes as the link has, and the scan sees them as `a.ts`.
    let size = fs::symlink_metadata(&link).unwrap().len();
    let content = "/".repeat(size as usize);
    fs::write(dir.path().join("target.txt"), &content).unwrap();
    assert_eq!(fs::read_to_string(&link).unwrap(), content);
    let (_scanned, inventory) = scanned(&[("a.ts", &content)]);
    assert_eq!(file(&inventory, "a.ts").size_bytes, size);
    assert_eq!(
        FsSourceReader.read(dir.path(), file(&inventory, "a.ts")),
        Err(ReadError::ChangedSinceScan)
    );
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

#[cfg(windows)]
fn symlink(target: &Path, link: &Path) -> bool {
    std::os::windows::fs::symlink_file(target, link).is_ok()
}

#[test]
fn a_deleted_or_replaced_file_is_refused() {
    let (dir, inventory) = scanned(&[("gone.ts", "x\n"), ("now-a-dir.ts", "x\n")]);
    fs::remove_file(dir.path().join("gone.ts")).unwrap();
    fs::remove_file(dir.path().join("now-a-dir.ts")).unwrap();
    fs::create_dir(dir.path().join("now-a-dir.ts")).unwrap();
    assert!(matches!(
        FsSourceReader.read(dir.path(), file(&inventory, "gone.ts")),
        Err(ReadError::Io(_))
    ));
    assert_eq!(
        FsSourceReader.read(dir.path(), file(&inventory, "now-a-dir.ts")),
        Err(ReadError::ChangedSinceScan)
    );
}
