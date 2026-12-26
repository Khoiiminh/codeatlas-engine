//! codeatlas-semantic-typescript: Adapter (driven): SemanticResolver backed by packages/typescript-analyzer.
//!
//! Allowed workspace dependencies are listed in crates/README.md (ADR-0010).
//!
//! [`TypeScriptResolver`] runs the analyzer once per call (ADR-0015): it starts the Node
//! program, writes the request to its stdin, and reads one JSON message per line from its
//! stdout (protocol in [`wire`]). The analyzer's stderr is kept for error messages only.
//!
//! - **Cancellation** (ADR-0014): the adapter polls the run's token while it waits for output
//!   and kills the process when the run is cancelled, so cancellation takes effect within a
//!   tenth of a second, even in the middle of a long compiler step.
//! - **Failures never stop a run.** An analyzer that cannot start, or speaks another protocol
//!   version, is `SemanticError::Unavailable`. One that crashes, reports a fatal error, sends
//!   an invalid message or makes no progress for [`AnalyzerSettings::stall_timeout`] is killed;
//!   the files it already reported keep their results and every other file is failed with
//!   the reason. A run-level failure remains even if all files were reported or none existed.
//!   Protocol input has finite line, queue, message and total-byte limits.

mod wire;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use codeatlas_application::{
    Phase, RunContext, SemanticError, SemanticFailure, SemanticFailureReason, SemanticOutput,
    SemanticResolver,
};
use codeatlas_core::{AnalyzerName, RepoPath, SourceFile};

pub use wire::PROTOCOL_VERSION;

/// The analyser name on the resolver's evidence (ENG-05).
pub const ANALYZER: &str = "typescript";

/// How long the analyzer may go without a message before it is considered stuck. Building a
/// program for a very large project is one long step without output, so this is generous.
pub const DEFAULT_STALL_TIMEOUT: Duration = Duration::from_secs(300);

/// How often the adapter checks for cancellation while it waits for the analyzer.
const POLL: Duration = Duration::from_millis(50);

/// The last part of the analyzer's stderr that error messages quote.
const STDERR_TAIL_BYTES: usize = 4096;
const RUN_FAILURE_BYTES: usize = 1024;
const FILE_FAILURE_BYTES: usize = 192;

const OUTPUT_QUEUE_LINES: usize = 8;
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 256 * 1024 * 1024;
const OUTPUT_LIMIT: &str = "protocol output limit exceeded";

#[derive(Clone, Copy)]
struct ProtocolLimits {
    line_bytes: usize,
    total_bytes: usize,
    messages: usize,
}
impl ProtocolLimits {
    fn for_files(files: usize) -> Self {
        Self {
            line_bytes: MAX_LINE_BYTES,
            total_bytes: MAX_OUTPUT_BYTES,
            messages: files
                .saturating_mul(32)
                .saturating_add(16_384)
                .min(1_000_000),
        }
    }
}

/// The program that runs the analyzer, for example `node <engine>/packages/typescript-analyzer/src/main.ts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalyzerCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

impl AnalyzerCommand {
    /// `node <script>`. On Unix, bare names use absolute directories on the parent's
    /// `PATH`, excluding the analyzed repository. The CLI supplies a validated path.
    pub fn node(node: impl Into<PathBuf>, script: impl Into<PathBuf>) -> Self {
        AnalyzerCommand {
            program: node.into(),
            args: vec![script.into().into_os_string()],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalyzerSettings {
    pub stall_timeout: Duration,
    /// Stack of the analysis thread, in MiB; `None` keeps the analyzer's default (256 MiB).
    pub stack_size_mb: Option<u32>,
    /// Heap limit of the analysis thread, in MiB; `None` keeps Node's default.
    pub max_memory_mb: Option<u32>,
}

impl Default for AnalyzerSettings {
    fn default() -> Self {
        AnalyzerSettings {
            stall_timeout: DEFAULT_STALL_TIMEOUT,
            stack_size_mb: None,
            max_memory_mb: None,
        }
    }
}

/// [`SemanticResolver`] backed by the TypeScript compiler, out of process (ADR-0010 rule 6).
#[derive(Debug, Clone)]
pub struct TypeScriptResolver {
    command: AnalyzerCommand,
    settings: AnalyzerSettings,
}

impl TypeScriptResolver {
    pub fn new(command: AnalyzerCommand) -> Self {
        TypeScriptResolver {
            command,
            settings: AnalyzerSettings::default(),
        }
    }

    pub fn with_settings(self, settings: AnalyzerSettings) -> Self {
        TypeScriptResolver { settings, ..self }
    }
}

impl SemanticResolver for TypeScriptResolver {
    fn analyzer(&self) -> AnalyzerName {
        AnalyzerName::new(ANALYZER).expect("a valid analyser name")
    }

    fn resolve(
        &self,
        root: &Path,
        files: &[SourceFile],
        run: &RunContext<'_>,
    ) -> Result<SemanticOutput, SemanticError> {
        if run.is_cancelled() {
            return Err(SemanticError::Cancelled);
        }
        let root = std::path::absolute(root).map_err(|e| {
            SemanticError::Unavailable(format!("the root has no absolute path: {e}"))
        })?;
        let root_text = root.to_str().ok_or_else(|| {
            SemanticError::Unavailable("the root path is not valid Unicode".into())
        })?;
        let request = serde_json::to_vec(&wire::Request {
            protocol: PROTOCOL_VERSION,
            root: root_text,
            files: files
                .iter()
                .map(|f| wire::ScannedFile {
                    path: f.path.as_str(),
                    size_bytes: f.size_bytes,
                })
                .collect(),
            stack_size_mb: self.settings.stack_size_mb,
            max_memory_mb: self.settings.max_memory_mb,
        })
        .map_err(|e| {
            SemanticError::Unavailable(format!("the request could not be written: {e}"))
        })?;

        let mut child = self.spawn(&root).map_err(|e| {
            SemanticError::Unavailable(format!(
                "could not start {}: {e}",
                self.command.program.display()
            ))
        })?;
        let mut cleanup = ChildCleanup::new(&mut child);
        let session = Session::start(
            cleanup.child,
            request,
            ProtocolLimits::for_files(files.len()),
        )?;
        let outcome = self.read(&session, files, run);
        // Whatever happened, the process must not outlive the call.
        let status = cleanup.stop();
        let stderr = session.stderr();
        match outcome {
            Outcome::Cancelled => Err(SemanticError::Cancelled),
            Outcome::NoHello(why) => Err(SemanticError::Unavailable(match why {
                Some(why) => why,
                None => with_stderr(
                    format!(
                        "the analyzer exited before it started ({})",
                        status.map_or_else(|| "no exit status".into(), |s| s.to_string())
                    ),
                    &stderr,
                ),
            })),
            Outcome::Finished(output) => Ok(output),
            Outcome::Stopped(mut output, why) => {
                let reason = match why {
                    Stop::Fatal(message) => format!(
                        "the analyzer stopped: {}",
                        bounded_text(&message, RUN_FAILURE_BYTES / 2)
                    ),
                    Stop::Invalid(message) => {
                        format!(
                            "the analyzer sent an invalid message ({})",
                            bounded_text(&message, RUN_FAILURE_BYTES / 2)
                        )
                    }
                    Stop::Stalled => format!(
                        "the analyzer made no progress for {} and was stopped",
                        seconds(self.settings.stall_timeout)
                    ),
                    Stop::Exited => with_stderr(
                        format!(
                            "the analyzer exited before it finished ({})",
                            status.map_or_else(|| "no exit status".into(), |s| s.to_string())
                        ),
                        &stderr,
                    ),
                };
                let reason = bounded_text(&reason, RUN_FAILURE_BYTES);
                fail_unreported(&mut output, files, reason);
                output.failure = Some(reason.to_owned());
                Ok(output)
            }
        }
    }
}

enum Stop {
    Fatal(String),
    Invalid(String),
    Stalled,
    Exited,
}

enum Outcome {
    Finished(SemanticOutput),
    Stopped(SemanticOutput, Stop),
    /// The analyzer never said hello; `Some` when it said something else instead.
    NoHello(Option<String>),
    Cancelled,
}

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Line(String),
    End,
    Invalid(&'static str),
}

/// Own the obligation to terminate and reap a child, including partial pipe setup.
struct ChildCleanup<'a> {
    child: &'a mut Child,
    armed: bool,
}
impl<'a> ChildCleanup<'a> {
    fn new(child: &'a mut Child) -> Self {
        Self { child, armed: true }
    }
    fn stop(&mut self) -> Option<std::process::ExitStatus> {
        self.armed = false;
        let _ = self.child.kill();
        self.child.wait().ok()
    }
}
impl Drop for ChildCleanup<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.stop();
        }
    }
}

/// The pipes of one analyzer process.
struct Session {
    lines: mpsc::Receiver<Event>,
    stdout: Option<thread::JoinHandle<()>>,
    stdin: Option<thread::JoinHandle<()>>,
    stderr: thread::JoinHandle<Vec<u8>>,
}

impl Session {
    fn start(
        child: &mut Child,
        request: Vec<u8>,
        limits: ProtocolLimits,
    ) -> Result<Session, SemanticError> {
        Self::start_with_builders(child, request, limits, thread::Builder::new)
    }
    fn start_with_builders(
        child: &mut Child,
        request: Vec<u8>,
        limits: ProtocolLimits,
        mut builder: impl FnMut() -> thread::Builder,
    ) -> Result<Session, SemanticError> {
        let mut cleanup = ChildCleanup::new(child);
        let mut stdin = None;
        let mut stdout = None;
        let (sender, lines) = mpsc::sync_channel(OUTPUT_QUEUE_LINES);
        let setup = (|| {
            // Write the request on its own thread: the analyzer writes to stdout before it reads
            // stdin, and a large request must not wait for us to read.
            stdin = cleanup
                .child
                .stdin
                .take()
                .map(|mut stdin| {
                    builder().spawn(move || {
                        let _ = stdin.write_all(&request);
                    })
                })
                .transpose()
                .map_err(helper_unavailable)?;
            stdout = cleanup
                .child
                .stdout
                .take()
                .map(|stdout| {
                    builder().spawn(move || {
                        read_events(stdout, sender, limits);
                    })
                })
                .transpose()
                .map_err(helper_unavailable)?;
            let stderr = cleanup.child.stderr.take();
            let stderr = builder()
                .spawn(move || {
                    let mut tail = Vec::new();
                    if let Some(mut stderr) = stderr {
                        let mut chunk = [0u8; 4096];
                        while let Ok(n) = stderr.read(&mut chunk) {
                            if n == 0 {
                                break;
                            }
                            tail.extend_from_slice(&chunk[..n]);
                            if tail.len() > 2 * STDERR_TAIL_BYTES {
                                tail.drain(..tail.len() - STDERR_TAIL_BYTES);
                            }
                        }
                    }
                    tail
                })
                .map_err(helper_unavailable)?;
            Ok::<_, SemanticError>(stderr)
        })();
        let stderr = match setup {
            Ok(stderr) => stderr,
            Err(error) => {
                let _ = cleanup.stop();
                drop(lines);
                if let Some(stdin) = stdin {
                    let _ = stdin.join();
                }
                if let Some(stdout) = stdout {
                    let _ = stdout.join();
                }
                return Err(error);
            }
        };
        cleanup.armed = false;
        Ok(Session {
            lines,
            stdout,
            stdin,
            stderr,
        })
    }

    fn stderr(self) -> String {
        let Self {
            lines,
            stdout,
            stdin,
            stderr,
        } = self;
        // A bounded sender can be blocked on a full queue after cancellation.
        // Close its receiver before joining; the child has already been killed/reaped.
        drop(lines);
        if let Some(stdin) = stdin {
            let _ = stdin.join();
        }
        if let Some(stdout) = stdout {
            let _ = stdout.join();
        }
        let bytes = stderr.join().unwrap_or_default();
        let start = bytes.len().saturating_sub(STDERR_TAIL_BYTES);
        String::from_utf8_lossy(&bytes[start..]).trim().to_string()
    }
}

fn helper_unavailable(_: std::io::Error) -> SemanticError {
    SemanticError::Unavailable("could not start analyzer pipe helper".into())
}

fn read_events(stdout: impl Read, sender: mpsc::SyncSender<Event>, limits: ProtocolLimits) {
    let mut stdout = BufReader::new(stdout);
    let mut total = 0usize;
    for _ in 0..limits.messages {
        let mut bytes = Vec::new();
        let count = match (&mut stdout)
            .take(limits.line_bytes.saturating_add(1) as u64)
            .read_until(b'\n', &mut bytes)
        {
            Ok(0) => {
                let _ = sender.send(Event::End);
                return;
            }
            Ok(count) => count,
            Err(_) => {
                let _ = sender.send(Event::Invalid("analyzer output could not be read"));
                return;
            }
        };
        total = total.saturating_add(count);
        if count > limits.line_bytes || total > limits.total_bytes {
            let _ = sender.send(Event::Invalid(OUTPUT_LIMIT));
            return;
        }
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        let line = match String::from_utf8(bytes) {
            Ok(line) => line,
            Err(_) => {
                let _ = sender.send(Event::Invalid("analyzer output is not UTF-8"));
                return;
            }
        };
        if sender.send(Event::Line(line)).is_err() {
            return;
        }
    }
    let _ = sender.send(Event::Invalid(OUTPUT_LIMIT));
}

impl TypeScriptResolver {
    fn spawn(&self, lexical_root: &Path) -> std::io::Result<Child> {
        let program = &self.command.program;
        // On Unix env_clear also removes the search path used to locate a bare
        // executable. Resolve it here without giving that PATH to the analyzer.
        if cfg!(unix) && program.file_name() == Some(program.as_os_str()) {
            use std::io::ErrorKind;

            let root = lexical_root.canonicalize()?;
            let path = std::env::var_os("PATH").unwrap_or_default();
            let mut last_error = std::io::Error::from(ErrorKind::NotFound);
            for dir in std::env::split_paths(&path) {
                if !dir.is_absolute() || dir.starts_with(lexical_root) {
                    continue;
                }
                let Ok(dir) = dir.canonicalize() else {
                    continue;
                };
                if dir.starts_with(&root) {
                    continue;
                }
                let Ok(candidate) = dir.join(program).canonicalize() else {
                    continue;
                };
                if candidate.starts_with(&root) || !candidate.is_file() {
                    continue;
                }
                // Let the OS check effective execute access, including ACLs.
                match self.spawn_program(&candidate) {
                    Err(e) if e.kind() == ErrorKind::PermissionDenied => last_error = e,
                    other => return other,
                }
            }
            return Err(last_error);
        }
        self.spawn_program(program)
    }

    fn spawn_program(&self, program: &Path) -> std::io::Result<Child> {
        let mut command = Command::new(program);
        // No inherited Node preloads, module search paths or compiler injection.
        command.env_clear();
        for name in [
            "SystemRoot",
            "WINDIR",
            "TEMP",
            "TMP",
            "TMPDIR",
            "LANG",
            "LC_ALL",
        ] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command
            .args(&self.command.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            // No console window when a windowless host (the VS Code extension) runs the engine.
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command.spawn()
    }

    fn read(&self, session: &Session, files: &[SourceFile], run: &RunContext<'_>) -> Outcome {
        let total = files.len();
        let mut output = SemanticOutput::default();
        let mut hello = false;
        let mut done = 0;
        let mut last_message = Instant::now();
        let requested: BTreeSet<_> = files.iter().map(|f| &f.path).collect();
        let mut reported = BTreeSet::new();
        loop {
            if run.is_cancelled() {
                return Outcome::Cancelled;
            }
            // Check independently of recv_timeout: a continuous stream is not progress.
            if last_message.elapsed() >= self.settings.stall_timeout {
                return if hello {
                    Outcome::Stopped(output, Stop::Stalled)
                } else {
                    Outcome::NoHello(Some(format!(
                        "the analyzer did not start within {}",
                        seconds(self.settings.stall_timeout)
                    )))
                };
            }
            let event = match session.lines.recv_timeout(POLL) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => {
                    if run.is_cancelled() {
                        return Outcome::Cancelled;
                    }
                    if last_message.elapsed() >= self.settings.stall_timeout {
                        return if hello {
                            Outcome::Stopped(output, Stop::Stalled)
                        } else {
                            Outcome::NoHello(Some(format!(
                                "the analyzer did not start within {}",
                                seconds(self.settings.stall_timeout)
                            )))
                        };
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => Event::End,
            };
            if run.is_cancelled() {
                return Outcome::Cancelled;
            }
            let line = match event {
                Event::Line(line) => line,
                Event::End if hello => return Outcome::Stopped(output, Stop::Exited),
                Event::End => return Outcome::NoHello(None),
                Event::Invalid(message) if hello => {
                    return Outcome::Stopped(output, Stop::Invalid(message.into()));
                }
                Event::Invalid(message) => return Outcome::NoHello(Some(message.into())),
            };
            if line.trim().is_empty() {
                continue;
            }
            let message: wire::Message = match serde_json::from_str(&line) {
                Ok(message) => message,
                Err(e) if hello => return Outcome::Stopped(output, Stop::Invalid(e.to_string())),
                Err(e) => {
                    return Outcome::NoHello(Some(format!(
                        "the analyzer did not answer in protocol {PROTOCOL_VERSION} ({e})"
                    )));
                }
            };
            if !hello {
                match message {
                    wire::Message::Hello { protocol } if protocol == PROTOCOL_VERSION => {
                        hello = true;
                        last_message = Instant::now();
                        continue;
                    }
                    wire::Message::Hello { protocol } => {
                        return Outcome::NoHello(Some(format!(
                            "the analyzer speaks protocol {protocol}; this engine needs {PROTOCOL_VERSION}"
                        )));
                    }
                    _ => {
                        return Outcome::NoHello(Some(
                            "the analyzer did not say hello first".into(),
                        ));
                    }
                }
            }
            let converted = match message {
                wire::Message::Hello { .. } => Err("a second hello".to_string()),
                wire::Message::Project {} => Ok(false),
                wire::Message::Problem {
                    path,
                    range,
                    message,
                } => wire::problem(path, range, message).map(|p| {
                    output.problems.push(p);
                    false
                }),
                wire::Message::File {
                    path,
                    sha256,
                    modules,
                    references,
                } => wire::resolved_file(path, &sha256, modules, references).map(|f| {
                    if requested.contains(&f.path) && reported.insert(f.path.clone()) {
                        output.files.push(f);
                        true
                    } else {
                        false
                    }
                }),
                wire::Message::Failed {
                    path,
                    reason,
                    message,
                } => wire::failure(path, reason, message).map(|f| {
                    if requested.contains(&f.path) && reported.insert(f.path.clone()) {
                        output.failed.push(f);
                        true
                    } else {
                        false
                    }
                }),
                wire::Message::Done { peak_rss_bytes } => {
                    output.peak_memory_bytes = Some(peak_rss_bytes);
                    return Outcome::Finished(output);
                }
                wire::Message::Fatal { message } => {
                    return Outcome::Stopped(output, Stop::Fatal(message));
                }
            };
            match converted {
                Ok(true) => {
                    last_message = Instant::now();
                    done += 1;
                    run.report(Phase::Resolve, done.min(total), Some(total));
                }
                Ok(false) => {}
                Err(e) => return Outcome::Stopped(output, Stop::Invalid(e)),
            }
        }
    }
}

/// Every file the analyzer did not report on fails with `reason`.
fn fail_unreported(output: &mut SemanticOutput, files: &[SourceFile], reason: &str) {
    // Keep existing short explanations; an oversized run-level payload is never copied
    // per file. The bounded detail is retained only in SemanticOutput::failure.
    let reason = if reason.len() <= FILE_FAILURE_BYTES {
        reason
    } else {
        "the analyzer stopped before reporting this file; see the run-level failure"
    };
    let reported: std::collections::BTreeSet<&RepoPath> = output
        .files
        .iter()
        .map(|f| &f.path)
        .chain(output.failed.iter().map(|f| &f.path))
        .collect();
    let missing: Vec<SemanticFailure> = files
        .iter()
        .filter(|f| !reported.contains(&f.path))
        .map(|f| SemanticFailure {
            path: f.path.clone(),
            reason: SemanticFailureReason::AnalyzerFailed(reason.to_string()),
        })
        .collect();
    output.failed.extend(missing);
}

fn bounded_text(text: &str, limit: usize) -> &str {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `300 s`, or `0.5 s` for a duration that is not a whole number of seconds.
fn seconds(d: Duration) -> String {
    if d.subsec_millis() == 0 {
        format!("{} s", d.as_secs())
    } else {
        format!("{:.1} s", d.as_secs_f64())
    }
}

fn with_stderr(message: String, stderr: &str) -> String {
    if stderr.is_empty() {
        message
    } else {
        format!("{message}: {stderr}")
    }
}

#[cfg(test)]
mod bounded_output_tests {
    use super::*;

    #[test]
    fn n02_partial_pipe_setup_failure_is_unavailable_and_reaps_child() {
        struct Cleanup(Child);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        for fail_at in 0..3 {
            let mut child = Cleanup(
                Command::new("node")
                    .args([
                        "-e",
                        "setInterval(()=>{}, 1000); setTimeout(()=>process.exit(0), 15000)",
                    ])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap(),
            );
            let mut next = 0;
            let result = Session::start_with_builders(
                &mut child.0,
                vec![],
                ProtocolLimits::for_files(0),
                || {
                    let current = next;
                    next += 1;
                    if current == fail_at {
                        thread::Builder::new().stack_size(usize::MAX)
                    } else {
                        thread::Builder::new()
                    }
                },
            );
            assert!(
                matches!(result, Err(SemanticError::Unavailable(_))),
                "helper {fail_at} must fail without panic"
            );
            assert!(
                child.0.try_wait().unwrap().is_some(),
                "child must be terminated and waited before the error returns"
            );
        }
    }

    #[test]
    fn n03_large_stop_reason_is_not_copied_into_each_unreported_file() {
        let files: Vec<_> = (0..1000)
            .map(|i| SourceFile {
                path: RepoPath::new(format!("f{i}.ts")).unwrap(),
                language: codeatlas_core::Language::TypeScript,
                size_bytes: 0,
                content_hash: codeatlas_core::ContentHash::from_bytes([0; 32]),
            })
            .collect();
        let reason = "RAW_FATAL_PAYLOAD".repeat(4096);
        let mut output = SemanticOutput::default();
        fail_unreported(&mut output, &files, &reason);
        assert_eq!(output.failed.len(), 1000);
        for failure in output.failed {
            let SemanticFailureReason::AnalyzerFailed(message) = failure.reason else {
                panic!("wrong failure kind")
            };
            assert!(
                message.len() <= 192,
                "per-file reason must stay short, got {} bytes",
                message.len()
            );
            assert!(!message.contains("RAW_FATAL_PAYLOAD"));
        }
    }

    fn events(bytes: &[u8], limits: ProtocolLimits) -> Vec<Event> {
        thread::scope(|scope| {
            let (sender, receiver) = mpsc::sync_channel(1);
            scope.spawn(move || read_events(std::io::Cursor::new(bytes), sender, limits));
            receiver.iter().collect()
        })
    }

    #[test]
    fn a1_s08_line_byte_and_message_budgets_have_exact_boundaries() {
        let limits = ProtocolLimits {
            line_bytes: 3,
            total_bytes: 6,
            messages: 3,
        };
        assert_eq!(
            events(b"{}\n", limits),
            [Event::Line("{}".into()), Event::End]
        );
        assert_eq!(events(b"xxxx", limits), [Event::Invalid(OUTPUT_LIMIT)]);
        assert_eq!(
            events(
                b"{}\n{}\n",
                ProtocolLimits {
                    total_bytes: 5,
                    ..limits
                }
            ),
            [Event::Line("{}".into()), Event::Invalid(OUTPUT_LIMIT)]
        );
        assert_eq!(
            events(
                b"{}\n{}\n",
                ProtocolLimits {
                    messages: 1,
                    ..limits
                }
            ),
            [Event::Line("{}".into()), Event::Invalid(OUTPUT_LIMIT)]
        );
    }

    #[test]
    fn a1_s08_dropping_receiver_unblocks_a_full_queue() {
        let (sender, receiver) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            read_events(
                std::io::Cursor::new(b"{}\n{}\n{}\n"),
                sender,
                ProtocolLimits {
                    line_bytes: 3,
                    total_bytes: 30,
                    messages: 10,
                },
            )
        });
        assert_eq!(
            receiver.recv_timeout(Duration::from_secs(1)).unwrap(),
            Event::Line("{}".into())
        );
        drop(receiver);
        worker.join().unwrap();
    }
}
