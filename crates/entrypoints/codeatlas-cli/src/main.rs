//! Composition root: configuration, adapter wiring, signals and presentation only.
mod config;
mod output;

use codeatlas_application::publish::{AnalyzeAndSave, PublishError};
use codeatlas_application::storage::StorageError;
use codeatlas_application::{AnalyzeError, AnalyzeRepository, CancelFlag, RunContext};
use codeatlas_parser_treesitter::TreeSitterParser;
use codeatlas_scanner_fs::{FsSourceReader, FsSourceScanner, metadata::FsSnapshotMetadata};
use codeatlas_semantic_typescript::TypeScriptResolver;
use codeatlas_storage_sqlite::SqliteStore;
use std::sync::Arc;
use std::time::SystemTime;

// A panic hook runs before catch_unwind, including on parser workers.
// Install once at the binary boundary. Libraries must not change the host's hook.
fn install_private_panic_hook() {
    std::panic::set_hook(Box::new(|_| {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "Panic detail withheld for privacy.");
    }));
}

fn main() -> std::process::ExitCode {
    install_private_panic_hook();
    let code = match execute() {
        Ok(code) => code,
        Err((code, message)) => {
            output::message(message, true);
            code
        }
    };
    std::process::ExitCode::from(code)
}

fn execute() -> Result<u8, (u8, &'static str)> {
    let matches = match config::command().try_get_matches() {
        Ok(m) => m,
        Err(e)
            if matches!(
                e.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) =>
        {
            output::message(&e.to_string(), false);
            return Ok(0);
        }
        Err(_) => {
            return Err((
                2,
                "Invalid command arguments. Use codeatlas analyze --help.",
            ));
        }
    };
    let config = config::Config::load(&matches).map_err(|message| (2, message))?;
    let cancel = Arc::new(CancelFlag::new());
    let signal = Arc::clone(&cancel);
    ctrlc::set_handler(move || signal.cancel())
        .map_err(|_| (4, "Could not register cancellation handler."))?;
    let progress = output::ConsoleProgress::default();
    let run = RunContext::new(cancel.as_ref(), &progress).with_workers(config.workers);
    execute_config(config, &run)
}

fn execute_config(config: config::Config, run: &RunContext<'_>) -> Result<u8, (u8, &'static str)> {
    let started = SystemTime::now();
    if let Some(parent) = config.db.parent().filter(|p| !p.as_os_str().is_empty()) {
        run.check()
            .map_err(|_| (130, "Analysis cancelled; no snapshot published."))?;
        std::fs::create_dir_all(parent).map_err(|_| (3, "Could not create database directory."))?;
    }
    let store = SqliteStore::open_with_context(&config.db, run)
        .map_err(|e| failure(&PublishError::Storage(e)))?;
    let metadata = FsSnapshotMetadata {
        root: config.root.clone(),
        repository: config.repository,
        engine_version: env!("CARGO_PKG_VERSION").into(),
        contract_version: codeatlas_protocol::CONTRACT_VERSION.into(),
        analyzer_program: config.analyzer.program.clone(),
        analyzer_script: config
            .analyzer
            .args
            .first()
            .map(std::path::PathBuf::from)
            .unwrap_or_default(),
        started,
    };
    let resolver = TypeScriptResolver::new(config.analyzer);
    let use_case = AnalyzeAndSave {
        analyze: AnalyzeRepository::new(
            &FsSourceScanner,
            &FsSourceReader,
            &TreeSitterParser,
            &resolver,
        ),
        metadata: &metadata,
        store: &store,
    };
    let result = use_case
        .execute(&config.root, &config.options, run)
        .map_err(|e| failure(&e))?;
    output::present(&result, config.json);
    Ok(u8::from(result.degraded))
}

fn failure(error: &PublishError) -> (u8, &'static str) {
    match error {
        PublishError::Analyze(AnalyzeError::Cancelled)
        | PublishError::Storage(StorageError::Cancelled) => {
            (130, "Analysis cancelled; no snapshot published.")
        }
        PublishError::Analyze(AnalyzeError::Scan(
            codeatlas_application::ScanError::InvalidInventory(_),
        )) => (
            4,
            "Internal inventory inconsistency. No snapshot published.",
        ),
        PublishError::Analyze(AnalyzeError::Scan(_)) => {
            (2, "Repository could not be scanned. No snapshot published.")
        }
        PublishError::Analyze(AnalyzeError::Inconsistent(_)) | PublishError::Inconsistent(_) => {
            (4, "Internal graph inconsistency. No snapshot published.")
        }
        PublishError::Storage(_) => (
            3,
            "Snapshot storage or metadata operation failed. No snapshot published.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn panic_payload_is_private_before_unwinding() {
        // The hook is process-wide. Exercise it in a separate test process.
        const CHILD: &str = "CODEATLAS_TEST_PANIC_CHILD";
        if std::env::var_os(CHILD).is_some() {
            // Run the actual entry point. The test harness arguments are invalid
            // CLI options, so startup finishes without running an analysis.
            assert_eq!(super::main(), std::process::ExitCode::from(2));
            let result = std::panic::catch_unwind(|| panic!("SECRET-PARSER-PAYLOAD"));
            assert!(result.is_err());
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::panic_payload_is_private_before_unwinding",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("Panic detail withheld"));
        assert!(!stderr.contains("SECRET-PARSER-PAYLOAD"));
    }

    #[test]
    fn a1_s11_invalid_inventory_is_an_internal_failure() {
        let error = PublishError::Analyze(AnalyzeError::Scan(
            codeatlas_application::ScanError::InvalidInventory("synthetic invariant".into()),
        ));
        assert_eq!(failure(&error).0, 4);
    }
    #[test]
    fn error_exit_codes_do_not_expose_payloads() {
        assert_eq!(
            failure(&PublishError::Analyze(AnalyzeError::Cancelled)).0,
            130
        );
        assert_eq!(
            failure(&PublishError::Storage(StorageError::Cancelled)).0,
            130
        );
        assert_eq!(
            failure(&PublishError::Analyze(AnalyzeError::Inconsistent(vec![]))).0,
            4
        );
        let e = PublishError::Storage(StorageError::Unavailable("SECRET-host-path".into()));
        assert_eq!(failure(&e).0, 3);
        assert!(!failure(&e).1.contains("SECRET"));
        let e = PublishError::Inconsistent(StorageError::Invalid("SECRET-invariant".into()));
        assert_eq!(failure(&e).0, 4);
        assert!(!failure(&e).1.contains("SECRET"));
        assert_eq!(
            failure(&PublishError::Analyze(AnalyzeError::Scan(
                codeatlas_application::ScanError::RootNotFound("synthetic".into())
            )))
            .0,
            2
        );
    }

    #[test]
    fn cancellation_returns_130_kills_node_and_preserves_previous_snapshot() {
        use codeatlas_application::{NoProgress, storage::SnapshotStore};
        use std::time::{Duration, Instant};
        let temp = tempfile::Builder::new()
            .prefix("cli01-cancel-")
            .tempdir()
            .unwrap();
        let dir = temp.path();
        let root = dir.join("repo");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("a.ts"), "export const x = 1;\n").unwrap();
        let db = dir.join("store.sqlite");
        let missing = dir.join("missing-node");
        let load = |flags: Vec<std::ffi::OsString>| {
            let matches = config::command().try_get_matches_from(flags).unwrap();
            config::Config::load(&matches).unwrap()
        };
        let args = |flag: &str, value: &std::path::Path| {
            vec![
                "codeatlas".into(),
                "analyze".into(),
                root.as_os_str().to_owned(),
                "--db".into(),
                db.as_os_str().to_owned(),
                flag.into(),
                value.as_os_str().to_owned(),
            ]
        };
        assert_eq!(
            execute_config(load(args("--node", &missing)), &RunContext::detached()),
            Ok(1)
        );
        let beat = dir.join("beat");
        let script = dir.join("wait.mjs");
        let beat_literal = serde_json::to_string(&beat.to_str().unwrap()).unwrap();
        std::fs::write(
            &script,
            format!(
                r#"
import {{ appendFileSync }} from 'node:fs';
process.stdout.write(JSON.stringify({{type:'hello', protocol:2}}) + '\n');
const interval = setInterval(() => appendFileSync({beat_literal}, 'x'), 20);
setTimeout(() => {{ clearInterval(interval); process.exit(0); }}, 20000);
process.stdin.resume();
"#
            ),
        )
        .unwrap();
        // Escape-sensitive fake: ensure the file contains the JS escape, not a literal newline.
        assert!(
            std::fs::read_to_string(&script)
                .unwrap()
                .contains("+ '\\n'")
        );
        let config = load(args("--typescript-analyzer", &script));
        let cancel = CancelFlag::new();
        let run = RunContext::new(&cancel, &NoProgress);
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| execute_config(config, &run));
            let deadline = Instant::now() + Duration::from_secs(15);
            while std::fs::metadata(&beat).map_or(0, |m| m.len()) < 3 {
                if Instant::now() >= deadline {
                    cancel.cancel();
                    panic!("synthetic analyzer never started");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let start = Instant::now();
            cancel.cancel();
            assert_eq!(worker.join().unwrap().unwrap_err().0, 130);
            assert!(
                start.elapsed() < Duration::from_secs(1),
                "CLI cancellation exceeded one second"
            );
        });
        std::thread::sleep(Duration::from_millis(100));
        let before = std::fs::metadata(&beat).unwrap().len();
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(
            std::fs::metadata(&beat).unwrap().len(),
            before,
            "analyzer survived cancellation"
        );
        let store = SqliteStore::open(&db).unwrap();
        assert_eq!(
            store
                .list(None, None, &RunContext::detached())
                .unwrap()
                .len(),
            1,
            "no partial second snapshot"
        );
    }
}
