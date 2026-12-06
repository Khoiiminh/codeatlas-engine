//! Runs the boundary check against the real workspace via `cargo metadata`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use cargo_metadata::{DependencyKind, MetadataCommand, PackageId};
use codeatlas_architecture_tests::{Crate, MATRIX, check, check_source};

/// Every Rust file below `dir`, tests and build scripts included.
fn rust_files(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("a readable folder") {
        let path = entry.expect("a readable entry").path();
        if path.is_dir() {
            rust_files(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn inner_layers_do_no_input_or_output() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for layer in ["domain", "application"] {
        rust_files(&root.join("crates").join(layer), &mut files);
    }
    // At least the files that define the layers, so an empty search cannot pass.
    for name in ["evidence.rs", "check.rs", "analyze.rs"] {
        let found = files
            .iter()
            .any(|f| f.file_name().is_some_and(|n| n == name));
        assert!(found, "{name} was not checked");
    }
    let violations: Vec<String> = files
        .iter()
        .flat_map(|file| {
            let source = fs::read_to_string(file).expect("readable source");
            let shown = file.strip_prefix(&root).unwrap_or(file);
            check_source(&shown.display().to_string(), &source)
        })
        .collect();
    assert!(
        violations.is_empty(),
        "domain and application code must reach the outside world through ports (ADR-0010):\n  {}",
        violations.join("\n  ")
    );
}

#[test]
fn crate_graph_matches_dependency_matrix() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let meta = MetadataCommand::new()
        .manifest_path(root.join("Cargo.toml"))
        .exec()
        .expect("cargo metadata failed");

    let resolve = meta
        .resolve
        .as_ref()
        .expect("cargo metadata returned no resolve graph");
    let nodes: BTreeMap<&PackageId, _> = resolve.nodes.iter().map(|n| (&n.id, n)).collect();
    let names: BTreeMap<&PackageId, &str> = meta
        .packages
        .iter()
        .map(|p| (&p.id, p.name.as_str()))
        .collect();
    let members: BTreeSet<&PackageId> = meta.workspace_members.iter().collect();
    let ws_root = meta.workspace_root.as_std_path();

    let crates: Vec<Crate> =
        meta.workspace_packages()
            .into_iter()
            .map(|pkg| {
                let rel_dir = pkg
                    .manifest_path
                    .parent()
                    .expect("manifest has a parent")
                    .as_std_path()
                    .strip_prefix(ws_root)
                    .expect("member is inside the workspace")
                    .to_string_lossy()
                    .replace('\\', "/");

                // Direct workspace dependencies of any kind.
                let workspace_deps = nodes[&pkg.id]
                    .deps
                    .iter()
                    .filter(|d| members.contains(&d.pkg))
                    .map(|d| names[&d.pkg].to_string())
                    .collect();

                // External crates reachable through normal/build edges.
                let mut seen = BTreeSet::new();
                let mut stack = vec![&pkg.id];
                while let Some(id) = stack.pop() {
                    for d in &nodes[id].deps {
                        let runtime_edge = d.dep_kinds.iter().any(|k| {
                            matches!(k.kind, DependencyKind::Normal | DependencyKind::Build)
                        });
                        if runtime_edge && seen.insert(&d.pkg) {
                            stack.push(&d.pkg);
                        }
                    }
                }
                let transitive_external = seen
                    .into_iter()
                    .filter(|id| !members.contains(id))
                    .map(|id| names[id].to_string())
                    .collect();

                Crate {
                    name: pkg.name.to_string(),
                    rel_dir,
                    workspace_deps,
                    transitive_external,
                }
            })
            .collect();

    let product_crates = crates
        .iter()
        .filter(|c| c.rel_dir.starts_with("crates/"))
        .count();
    assert_eq!(
        product_crates,
        MATRIX.len(),
        "every crate under crates/ must be a workspace member"
    );

    let violations = check(&crates);
    assert!(
        violations.is_empty(),
        "architecture boundary violations (see crates/README.md and ADR-0010):\n  {}",
        violations.join("\n  ")
    );
}
