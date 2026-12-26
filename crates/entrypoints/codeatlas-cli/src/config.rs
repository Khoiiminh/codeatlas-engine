//! Argument/configuration loading and trusted program selection; never run a shell.
use clap::{Arg, ArgAction, ArgMatches, Command};
use codeatlas_application::AnalyzeOptions;
use codeatlas_core::RepoPath;
use codeatlas_semantic_typescript::AnalyzerCommand;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const MAX_WORKERS: usize = 256;

pub fn command() -> Command {
    let mut analyze = Command::new("analyze")
        .about("Analyze source and atomically save a local snapshot")
        .arg(
            Arg::new("path")
                .value_parser(clap::value_parser!(PathBuf))
                .default_value("."),
        )
        .arg(Arg::new("json").long("json").action(ArgAction::SetTrue))
        .arg(
            Arg::new("workers")
                .long("workers")
                .help("Parser workers (1..=256)")
                .value_parser(clap::value_parser!(std::num::NonZeroUsize)),
        );
    for name in ["db", "node", "typescript-analyzer"] {
        analyze = analyze.arg(
            Arg::new(name)
                .long(name)
                .value_parser(clap::value_parser!(PathBuf)),
        );
    }
    for name in ["ignore-dir", "ignore-path"] {
        analyze = analyze.arg(Arg::new(name).long(name).action(ArgAction::Append));
    }
    analyze = analyze.arg(Arg::new("repository").long("repository"));
    Command::new("codeatlas")
        .version(env!("CARGO_PKG_VERSION"))
        .subcommand_required(true)
        .subcommand(analyze)
}

pub struct Config {
    pub root: PathBuf,
    pub db: PathBuf,
    pub json: bool,
    pub workers: std::num::NonZeroUsize,
    pub options: AnalyzeOptions,
    pub repository: Option<String>,
    pub analyzer: AnalyzerCommand,
}

impl Config {
    pub fn load(matches: &ArgMatches) -> Result<Self, &'static str> {
        let m = matches
            .subcommand_matches("analyze")
            .ok_or("expected analyze subcommand")?;
        let lexical_root = m
            .get_one::<PathBuf>("path")
            .and_then(|p| std::path::absolute(p).ok())
            .ok_or("repository root cannot be resolved")?;
        let root = lexical_root
            .canonicalize()
            .ok()
            .filter(|p| p.is_dir())
            .ok_or("repository root is missing or is not a readable directory")?;
        let db = m
            .get_one::<PathBuf>("db")
            .cloned()
            .unwrap_or_else(|| root.join(".codeatlas/snapshots.sqlite"));
        let selector = db.as_os_str().to_string_lossy();
        if selector.trim().is_empty()
            || selector.eq_ignore_ascii_case(":memory:")
            || selector
                .get(..5)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
        {
            return Err("db requires a file path, not an empty, memory or SQLite URI selector");
        }
        // An absolute literal cannot be interpreted as a SQLite special selector.
        let db = std::path::absolute(db).map_err(|_| "database path cannot be resolved")?;
        if m.get_one::<PathBuf>("db").is_none() {
            for path in [root.join(".codeatlas"), db.clone()] {
                match std::fs::symlink_metadata(path) {
                    Ok(metadata) if linked(&metadata) => {
                        return Err(
                            "default database path must not contain repository-supplied links",
                        );
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return Err("default database path cannot be inspected safely"),
                }
            }
        }
        let mut options = AnalyzeOptions::default();
        if let Some(names) = m.get_many::<String>("ignore-dir") {
            for name in names {
                if name.is_empty()
                    || name.contains(['/', '\\'])
                    || matches!(name.as_str(), "." | "..")
                {
                    return Err("ignore-dir requires a single folder name");
                }
                options.scan.ignore_dir_names.push(name.clone());
            }
        }
        options.scan.ignore_dir_names.sort();
        options.scan.ignore_dir_names.dedup();
        if let Some(paths) = m.get_many::<String>("ignore-path") {
            for path in paths {
                options.scan.ignore_dir_paths.push(
                    RepoPath::new(path).map_err(
                        |_| "ignore-path must be repository-relative with forward slashes",
                    )?,
                );
            }
        }
        options.scan.ignore_dir_paths.sort();
        options.scan.ignore_dir_paths.dedup();
        let repository = m.get_one::<String>("repository").cloned();
        if repository
            .as_ref()
            .is_some_and(|s| s.is_empty() || s.len() > 512 || s.chars().any(char::is_control))
        {
            return Err("repository name must be 1..512 bytes without control characters");
        }
        let node = select(m.get_one::<PathBuf>("node"), "CODEATLAS_NODE");
        let script = select(
            m.get_one::<PathBuf>("typescript-analyzer"),
            "CODEATLAS_TYPESCRIPT_ANALYZER",
        );
        let node = match node {
            Some(path) => explicit_program(&path, &root, &lexical_root)?,
            None => find_node(&root, &lexical_root)?.unwrap_or_else(|| unavailable_path("node")),
        };
        let script = match script {
            Some(path) => explicit_program(&path, &root, &lexical_root)?,
            None => {
                find_analyzer(&root, &lexical_root)?.unwrap_or_else(|| unavailable_path("analyzer"))
            }
        };
        let workers = m
            .get_one::<std::num::NonZeroUsize>("workers")
            .copied()
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .unwrap_or(std::num::NonZeroUsize::MIN)
                    .min(std::num::NonZeroUsize::new(MAX_WORKERS).expect("nonzero constant"))
            });
        if workers.get() > MAX_WORKERS {
            return Err("workers must be in 1..=256");
        }
        Ok(Self {
            root,
            db,
            json: m.get_flag("json"),
            workers,
            options,
            repository,
            analyzer: AnalyzerCommand::node(node, script),
        })
    }
}

fn linked(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn select(flag: Option<&PathBuf>, env: &str) -> Option<PathBuf> {
    flag.cloned()
        .or_else(|| std::env::var_os(env).map(PathBuf::from))
}

fn unavailable_path(name: &str) -> PathBuf {
    // An absolute nonexistent path outside target/cwd; never falls back to PATH execution.
    std::env::current_exe()
        .unwrap_or_else(|_| PathBuf::from("/"))
        .join(format!("unavailable-{name}"))
}

fn outside_target(path: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        fn normalized(path: &Path) -> String {
            let text = path.to_string_lossy().replace('/', "\\").to_lowercase();
            let text = text
                .strip_prefix("\\\\?\\unc\\")
                .map(|tail| format!("\\\\{tail}"))
                .unwrap_or_else(|| text.strip_prefix("\\\\?\\").unwrap_or(&text).to_owned());
            text.trim_end_matches('\\').to_owned()
        }
        let path = normalized(path);
        let root = normalized(root);
        path != root && !path.starts_with(&(root + "\\"))
    }
    #[cfg(not(windows))]
    {
        !path.starts_with(root)
    }
}

fn explicit_program(
    path: &Path,
    root: &Path,
    lexical_root: &Path,
) -> Result<PathBuf, &'static str> {
    explicit_program_with_search(path, root, lexical_root, |directory| {
        std::fs::symlink_metadata(directory.join("."))
    })
}

const DIRECTORY: &str = "program path is a directory";

fn ends_with_dir_marker(path: &Path) -> bool {
    // Native encoded bytes retain terminal syntax that components() normalizes away.
    // A backslash is a separator on Windows, but a legal filename byte on Unix.
    let bytes = path.as_os_str().as_encoded_bytes();
    let separator = |byte| std::path::is_separator(char::from(byte));
    bytes == b"."
        || bytes.last().is_some_and(|byte| separator(*byte))
        || (bytes.ends_with(b".") && bytes.len() >= 2 && separator(bytes[bytes.len() - 2]))
}

fn explicit_program_with_search(
    path: &Path,
    root: &Path,
    lexical_root: &Path,
    search_directory: impl Fn(&Path) -> std::io::Result<std::fs::Metadata>,
) -> Result<PathBuf, &'static str> {
    use std::collections::VecDeque;
    use std::path::Component;
    const MAX_LINK_HOPS: usize = 40;
    const UNSAFE: &str = "program path cannot be inspected safely";
    const INSIDE: &str = "programs and analyzer scripts must be outside the analyzed repository";
    let path = inspectable_path(path)?;
    let mut requires_dir = ends_with_dir_marker(&path);
    // Preserve written parent components: absolute() on Windows would collapse them
    // before a prefix entering the repository could be inspected.
    let absolute = if path.is_absolute() {
        path
    } else {
        if path.has_root() || path.components().any(|c| matches!(c, Component::Prefix(_))) {
            return Err(UNSAFE);
        }
        std::env::current_dir().map_err(|_| UNSAFE)?.join(path)
    };
    // The walk can expand symlinks in the repository alias's parent before
    // reaching the alias itself. Keep that spelling guarded even after a
    // missing component stops filesystem lookups.
    let root_with_resolved_parent = lexical_root
        .parent()
        .zip(lexical_root.file_name())
        .map(|(parent, name)| parent.canonicalize().map(|parent| parent.join(name)))
        .transpose()
        .map_err(|_| UNSAFE)?;
    let outside = |path: &Path| {
        outside_target(path, root)
            && outside_target(path, lexical_root)
            && root_with_resolved_parent
                .as_ref()
                .is_none_or(|alias| outside_target(path, alias))
    };
    let searchable_directory = |directory: &Path| -> Result<bool, &'static str> {
        match std::fs::symlink_metadata(directory) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Ok(false),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(false);
            }
            Err(_) => return Err(UNSAFE),
        }
        // Inspecting the directory itself does not prove permission to search it.
        match search_directory(directory) {
            Ok(metadata) => Ok(metadata.is_dir()),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(false)
            }
            Err(_) => Err(UNSAFE),
        }
    };
    fn split(path: &Path) -> (PathBuf, VecDeque<OsString>) {
        let mut base = PathBuf::new();
        let mut parts = VecDeque::new();
        for component in path.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => base.push(component),
                Component::CurDir => {}
                Component::Normal(_) | Component::ParentDir => {
                    parts.push_back(component.as_os_str().to_owned())
                }
            }
        }
        (base, parts)
    }
    let (mut prefix, mut parts) = split(&absolute);
    if !outside(&prefix) {
        return Err(INSIDE);
    }
    let mut hops = 0;
    let mut traversable = true;
    while let Some(part) = parts.pop_front() {
        // Every next component (including ..) requires an existing, searchable
        // directory. Link prefixes have already been expanded.
        if traversable {
            traversable = searchable_directory(&prefix)?;
        }
        if part == ".." {
            if !prefix.pop() {
                return Err(UNSAFE);
            }
        } else {
            prefix.push(part);
        }
        if !outside(&prefix) {
            return Err(INSIDE);
        }
        // A broken traversal stays broken: inspect only its remaining lexical
        // prefixes, never follow links or revive it after a parent component.
        if !traversable {
            continue;
        }
        match std::fs::symlink_metadata(&prefix) {
            Ok(metadata) if linked(&metadata) => {
                hops += 1;
                if hops > MAX_LINK_HOPS {
                    return Err(UNSAFE);
                }
                // read_link reveals one hop. canonicalize would hide intermediate targets.
                let target = inspectable_path(&std::fs::read_link(&prefix).map_err(|_| UNSAFE)?)?;
                if parts.is_empty() {
                    requires_dir |= ends_with_dir_marker(&target);
                }
                let destination = if target.is_absolute() {
                    target
                } else {
                    if target.has_root()
                        || target
                            .components()
                            .any(|c| matches!(c, Component::Prefix(_)))
                    {
                        return Err(UNSAFE);
                    }
                    prefix.parent().ok_or(UNSAFE)?.join(target)
                };
                let (base, mut target_parts) = split(&destination);
                target_parts.append(&mut parts);
                prefix = base;
                parts = target_parts;
                if !outside(&prefix) {
                    return Err(INSIDE);
                }
            }
            Ok(_) => {
                // Retain canonical-prefix checks for Windows short names and other
                // filesystem aliases, even when this prefix is not itself a link.
                let canonical = prefix.canonicalize().map_err(|_| UNSAFE)?;
                if !outside(&canonical) {
                    return Err(INSIDE);
                }
            }
            // Preserve missing trusted-tool degradation. All existing ancestors and
            // every written missing suffix component are still inspected.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                traversable = false;
            }
            Err(_) => return Err(UNSAFE),
        }
    }
    if !traversable {
        return Ok(unavailable_path("program"));
    }
    if !outside(&prefix) {
        return Err(INSIDE);
    }
    if requires_dir {
        // Preserve containment precedence, then inspect terminal search access.
        // Neither an inaccessible path nor an actual directory is a runnable file.
        if searchable_directory(&prefix)? {
            return Err(DIRECTORY);
        }
        return Ok(unavailable_path("program"));
    }
    match prefix.canonicalize() {
        Ok(final_path) if outside(&final_path) => {
            #[cfg(unix)]
            match absolute.canonicalize() {
                Ok(written_path) if written_path == final_path => {}
                Ok(_) => return Err(UNSAFE),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    return Ok(unavailable_path("program"));
                }
                Err(_) => return Err(UNSAFE),
            }
            if std::fs::metadata(&final_path).map_err(|_| UNSAFE)?.is_dir() {
                return Err(DIRECTORY);
            }
            Ok(final_path)
        }
        Ok(_) => Err(INSIDE),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(unavailable_path("program"))
        }
        Err(_) => Err(UNSAFE),
    }
}

fn inspectable_path(path: &Path) -> Result<PathBuf, &'static str> {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let text = path
            .to_str()
            .ok_or("program path cannot be inspected safely")?;
        let slash = char::from(92);
        let verbatim = format!("{slash}{slash}?{slash}");
        let native = format!("{slash}??{slash}");
        if text.starts_with(&verbatim) || text.starts_with(&native) {
            // Stripping the namespace must not change dot/space or separator semantics.
            // Such targets cannot be safely reinterpreted as ordinary DOS/UNC paths.
            if text.contains('/')
                || text
                    .split(slash)
                    .any(|part| part.ends_with('.') || part.ends_with(' '))
            {
                return Err("program path cannot be inspected safely");
            }
        }
        let normalized = if let Some(tail) = text
            .strip_prefix(&verbatim)
            .or_else(|| text.strip_prefix(&native))
        {
            if tail
                .get(..4)
                .is_some_and(|p| p.eq_ignore_ascii_case(&format!("UNC{slash}")))
            {
                PathBuf::from(format!("{slash}{slash}{}", &tail[4..]))
            } else {
                PathBuf::from(tail)
            }
        } else {
            path.to_owned()
        };
        if let Some(Component::Prefix(prefix)) = normalized.components().next()
            && !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::UNC(_, _))
        {
            return Err("program path cannot be inspected safely");
        }
        // NT device / GLOBALROOT / volume paths lack an inspectable DOS/UNC anchor.
        if (text.starts_with(&verbatim) || text.starts_with(&native)) && !normalized.is_absolute() {
            return Err("program path cannot be inspected safely");
        }
        Ok(normalized)
    }
    #[cfg(not(windows))]
    {
        Ok(path.to_owned())
    }
}

fn find_node(root: &Path, lexical_root: &Path) -> Result<Option<PathBuf>, &'static str> {
    // PATH is supplied by the host, but relative/empty and target-local entries are untrusted.
    let Some(path) = std::env::var_os("PATH") else {
        return Ok(None);
    };
    find_node_in(root, lexical_root, &path, executable)
}

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use rustix::fs::{Access, AtFlags, CWD, accessat};
        accessat(CWD, path, Access::EXEC_OK, AtFlags::EACCESS).is_ok()
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn find_node_in(
    root: &Path,
    lexical_root: &Path,
    path: &std::ffi::OsStr,
    can_execute: impl Fn(&Path) -> bool,
) -> Result<Option<PathBuf>, &'static str> {
    let filename = if cfg!(windows) { "node.exe" } else { "node" };
    for dir in std::env::split_paths(path) {
        if !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(filename);
        let path = match explicit_program(&candidate, root, lexical_root) {
            Err(DIRECTORY) => continue,
            result => result?,
        };
        if path.is_file() && can_execute(&path) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn find_analyzer(root: &Path, lexical_root: &Path) -> Result<Option<PathBuf>, &'static str> {
    let exe = std::env::current_exe().map_err(|_| "program path cannot be inspected safely")?;
    // Installed layout first. The build-time source path supports development builds only.
    let candidates = analyzer_candidates(&exe);
    for candidate in candidates {
        let path = match explicit_program(&candidate, root, lexical_root) {
            Err(DIRECTORY) => continue,
            result => result?,
        };
        if path.is_file() {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn analyzer_candidates(exe: &Path) -> Vec<PathBuf> {
    let installed = exe
        .parent()
        .unwrap_or(Path::new("/"))
        .join("typescript-analyzer/src/main.ts");
    #[cfg(debug_assertions)]
    {
        vec![
            installed,
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../packages/typescript-analyzer/src/main.ts"),
        ]
    }
    #[cfg(not(debug_assertions))]
    {
        vec![installed]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f1_terminal_case(suffix: &str, through_link: bool) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let outside = temp.path().join("outside");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let canary = outside.join("canary.mjs");
        std::fs::write(&canary, "synthetic").unwrap();
        let mut spelling = canary.as_os_str().to_owned();
        spelling.push(suffix);
        let candidate = if through_link {
            let link = outside.join("terminal-link");
            let target = PathBuf::from(format!("canary.mjs{suffix}"));
            #[cfg(windows)]
            std::os::windows::fs::symlink_file(&target, &link).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert_eq!(std::fs::read_link(&link).unwrap(), target);
            link
        } else {
            PathBuf::from(spelling)
        };
        assert_eq!(
            explicit_program(&candidate, &root.canonicalize().unwrap(), &root).unwrap(),
            unavailable_path("program"),
            "terminal {suffix:?}, link={through_link}: a file cannot satisfy a directory marker"
        );
    }

    #[test]
    fn f1_terminal_slash_unit() {
        f1_terminal_case("/", false);
    }

    #[test]
    fn f1_terminal_dot_unit() {
        f1_terminal_case("/.", false);
    }

    #[test]
    fn f1_link_terminal_slash_unit() {
        f1_terminal_case("/", true);
    }

    #[test]
    fn f1_link_terminal_dot_unit() {
        f1_terminal_case("/.", true);
    }

    #[cfg(windows)]
    #[test]
    fn f1_windows_terminal_backslash_unit() {
        let slash = char::from(92);
        for suffix in [slash.to_string(), format!("{slash}.")] {
            f1_terminal_case(&suffix, false);
            f1_terminal_case(&suffix, true);
        }
    }

    #[test]
    fn node_search_skips_a_file_without_execute_access() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        for path in [&root, &first, &second] {
            std::fs::create_dir(path).unwrap();
        }
        let name = if cfg!(windows) { "node.exe" } else { "node" };
        for dir in [&first, &second] {
            std::fs::write(dir.join(name), b"synthetic").unwrap();
        }
        let good = second.join(name).canonicalize().unwrap();
        let search = std::env::join_paths([&first, &second]).unwrap();
        assert_eq!(
            find_node_in(&root, &root, &search, |p| p == good)
                .unwrap()
                .as_ref(),
            Some(&good)
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(first.join(name), std::fs::Permissions::from_mode(0o600))
                .unwrap();
            std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(
                find_node_in(&root, &root, &search, executable).unwrap(),
                Some(good)
            );
        }
    }

    #[test]
    fn f1_directory_and_containment_controls_unit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let outside = temp.path().join("outside");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let directory = outside.join("existing_dir");
        std::fs::create_dir(&directory).unwrap();
        let tool = directory.join("canary.mjs");
        std::fs::write(&tool, "synthetic").unwrap();
        std::fs::write(root.join("canary.mjs"), "synthetic").unwrap();
        let canonical = root.canonicalize().unwrap();
        for suffix in ["", "/", "/."] {
            let mut inside = root.join("canary.mjs").into_os_string();
            inside.push(suffix);
            assert_eq!(
                explicit_program(Path::new(&inside), &canonical, &root).unwrap_err(),
                "programs and analyzer scripts must be outside the analyzed repository"
            );
            let mut marked_directory = directory.as_os_str().to_owned();
            marked_directory.push(suffix);
            assert_eq!(
                explicit_program(Path::new(&marked_directory), &canonical, &root),
                Err("program path is a directory"),
                "an accessible directory is still not an executable file"
            );
        }
        assert_eq!(
            explicit_program(
                &outside.join("existing_dir/./canary.mjs"),
                &canonical,
                &root
            )
            .unwrap(),
            tool.canonicalize().unwrap()
        );
        assert_eq!(
            explicit_program(Path::new("."), &canonical, &root),
            Err("program path is a directory")
        );
    }

    fn f2_probe_case(kind: std::io::ErrorKind, terminal: bool) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let outside = temp.path().join("outside");
        let blocked = outside.join("no-search");
        for path in [&root, &outside, &blocked] {
            std::fs::create_dir(path).unwrap();
        }
        std::fs::write(outside.join("canary.mjs"), "synthetic").unwrap();
        // Compare resolved paths on both sides. The walk can expand a symlink
        // on Unix or retain a different spelling of the same directory on Windows.
        let inspected_blocked = blocked.canonicalize().unwrap();
        let injected = std::cell::Cell::new(false);
        let candidate = if terminal {
            blocked.join(".")
        } else {
            blocked.join("../canary.mjs")
        };
        let result = explicit_program_with_search(
            &candidate,
            &root.canonicalize().unwrap(),
            &root,
            |directory| {
                if directory
                    .canonicalize()
                    .is_ok_and(|resolved| resolved == inspected_blocked)
                {
                    injected.set(true);
                    Err(std::io::Error::from(kind))
                } else {
                    std::fs::symlink_metadata(directory.join("."))
                }
            },
        );
        assert!(
            injected.get(),
            "the search probe must visit the blocked directory"
        );
        if matches!(
            kind,
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        ) {
            assert_eq!(result.unwrap(), unavailable_path("program"));
        } else {
            assert_eq!(
                result,
                Err("program path cannot be inspected safely"),
                "search {kind:?}, terminal={terminal}: must fail closed before selecting a program"
            );
        }
    }

    #[test]
    fn f2_search_permission_before_parent_unit() {
        f2_probe_case(std::io::ErrorKind::PermissionDenied, false);
    }

    #[test]
    fn f2_search_other_error_before_parent_unit() {
        f2_probe_case(std::io::ErrorKind::Other, false);
    }

    #[test]
    fn f2_terminal_directory_search_permission_unit() {
        f2_probe_case(std::io::ErrorKind::PermissionDenied, true);
    }

    #[test]
    fn f2_search_missing_or_non_directory_unit() {
        f2_probe_case(std::io::ErrorKind::NotFound, false);
        f2_probe_case(std::io::ErrorKind::NotADirectory, false);
    }

    #[cfg(unix)]
    #[test]
    fn f2_unix_native_non_searchable_parent_unit() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let outside = temp.path().join("outside");
        let blocked = outside.join("no-search");
        for path in [&root, &outside, &blocked] {
            std::fs::create_dir(path).unwrap();
        }
        std::fs::write(outside.join("canary.mjs"), "synthetic").unwrap();
        let permissions = std::fs::metadata(&blocked).unwrap().permissions();
        std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o600)).unwrap();
        let kernel_probe = std::fs::symlink_metadata(blocked.join("."));
        let result = explicit_program(
            &blocked.join("../canary.mjs"),
            &root.canonicalize().unwrap(),
            &root,
        );
        // Restore before assertions as well as TempDir cleanup, including on a failing result.
        std::fs::set_permissions(&blocked, permissions).unwrap();
        assert_eq!(
            kernel_probe.unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied,
            "native permission regression requires an unprivileged Unix test account"
        );
        assert_eq!(result, Err("program path cannot be inspected safely"));
    }

    #[test]
    fn s01_lexical_guards_and_resolved_directory_parent_unit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let alias = temp.path().join("alias");
        let outside = temp.path().join("outside");
        for p in [&root, &alias, &outside] {
            std::fs::create_dir(p).unwrap();
        }
        let canonical = root.canonicalize().unwrap();
        assert_eq!(
            explicit_program(
                &outside.join("missing/../../alias/tool"),
                &canonical,
                &alias
            )
            .unwrap_err(),
            "programs and analyzer scripts must be outside the analyzed repository"
        );
        let above = temp.path().ancestors().last().unwrap().join("..");
        assert_eq!(
            explicit_program(&above, &canonical, &alias).unwrap_err(),
            "program path cannot be inspected safely"
        );
        let directory = outside.join("directory");
        std::fs::create_dir(&directory).unwrap();
        let link = outside.join("directory-link");
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&directory, &link).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&directory, &link).unwrap();
        let script = outside.join("script.mjs");
        std::fs::write(&script, "synthetic").unwrap();
        assert_eq!(
            explicit_program(&link.join("../script.mjs"), &canonical, &root).unwrap(),
            script.canonicalize().unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn aliased_parent_preserves_repository_alias_guard_after_missing_component() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();
        let physical = temp.path().join("physical");
        let parent_alias = temp.path().join("parent-alias");
        let root = physical.join("repo");
        let outside = physical.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        symlink(&physical, &parent_alias).unwrap();
        symlink("repo", physical.join("repo-alias")).unwrap();
        let tool = outside.join("tool");
        std::fs::write(&tool, "synthetic").unwrap();

        let repo_alias = parent_alias.join("repo-alias");
        let canonical = root.canonicalize().unwrap();
        assert_eq!(
            explicit_program(
                &parent_alias.join("outside/missing/../../repo-alias/tool"),
                &canonical,
                &repo_alias,
            ),
            Err("programs and analyzer scripts must be outside the analyzed repository"),
        );
        assert_eq!(
            explicit_program(&parent_alias.join("outside/tool"), &canonical, &repo_alias),
            Ok(tool.canonicalize().unwrap()),
        );
    }

    fn s01_case(kind: &str) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let outside = temp.path().join("outside");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::create_dir(outside.join("existing")).unwrap();
        std::fs::write(outside.join("regular"), "synthetic").unwrap();
        let script = outside.join("script.mjs");
        std::fs::write(&script, "synthetic").unwrap();
        let target = match kind {
            "missing" | "link_missing" => PathBuf::from("missing/../script.mjs"),
            "regular" | "link_regular" => PathBuf::from("regular/../script.mjs"),
            "child" => PathBuf::from("regular/child"),
            "inside" => PathBuf::from("missing/../../repo/script.mjs"),
            "valid" => PathBuf::from("existing/../script.mjs"),
            _ => unreachable!(),
        };
        let candidate = if kind.starts_with("link_") {
            let entry = outside.join("entry.mjs");
            #[cfg(windows)]
            std::os::windows::fs::symlink_file(&target, &entry).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &entry).unwrap();
            entry
        } else {
            outside.join(target)
        };
        let canonical = root.canonicalize().unwrap();
        let result = explicit_program(&candidate, &canonical, &root);
        if kind == "inside" {
            assert_eq!(
                result.unwrap_err(),
                "programs and analyzer scripts must be outside the analyzed repository"
            );
        } else if kind == "valid" {
            assert_eq!(result.unwrap(), script.canonicalize().unwrap());
        } else {
            let unavailable = result.expect("broken traversal is unavailable, not invalid input");
            assert!(
                !unavailable.is_file(),
                "{kind}: must never select collapsed script"
            );
        }
    }
    #[test]
    fn s01_missing_parent_unit() {
        s01_case("missing");
    }
    #[test]
    fn s01_regular_parent_unit() {
        s01_case("regular");
    }
    #[test]
    fn s01_link_missing_parent_unit() {
        s01_case("link_missing");
    }
    #[test]
    fn s01_link_regular_parent_unit() {
        s01_case("link_regular");
    }
    #[test]
    fn s01_regular_child_unit() {
        s01_case("child");
    }
    #[test]
    fn s01_broken_path_entering_repo_unit() {
        s01_case("inside");
    }
    #[test]
    fn s01_valid_parent_unit() {
        s01_case("valid");
    }

    #[test]
    fn n01_every_link_hop_is_inspected_and_loops_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let final_path = temp.path().join("outside.mjs");
        std::fs::write(&final_path, "synthetic").unwrap();
        let inside = root.join("hop.mjs");
        let entry = temp.path().join("entry.mjs");
        fn link(target: &Path, name: &Path) {
            #[cfg(windows)]
            std::os::windows::fs::symlink_file(target, name).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, name).unwrap();
        }
        link(&final_path, &inside);
        link(&inside, &entry);
        let canonical = root.canonicalize().unwrap();
        assert!(
            explicit_program(&entry, &canonical, &root).is_err(),
            "outside entry and final target must not hide the inside hop"
        );
        let a = temp.path().join("loop-a");
        let b = temp.path().join("loop-b");
        link(&b, &a);
        link(&a, &b);
        assert!(explicit_program(&a, &canonical, &root).is_err());
        let mut last = final_path;
        for i in 0..41 {
            let next = temp.path().join(format!("hop-{i}"));
            link(&last, &next);
            last = next;
        }
        assert!(explicit_program(&last, &canonical, &root).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn n01_windows_link_namespaces_require_an_unambiguous_anchor() {
        let slash = char::from(92);
        for prefix in [
            format!("{slash}{slash}?{slash}"),
            format!("{slash}??{slash}"),
        ] {
            assert_eq!(
                inspectable_path(Path::new(&format!("{prefix}D:{slash}safe{slash}tool"))).unwrap(),
                Path::new("D:/safe/tool")
            );
            assert_eq!(
                inspectable_path(Path::new(&format!(
                    "{prefix}UNC{slash}server{slash}share{slash}tool"
                )))
                .unwrap(),
                Path::new(&format!("{slash}{slash}server{slash}share{slash}tool"))
            );
            assert!(
                inspectable_path(Path::new(&format!(
                    "{prefix}GLOBALROOT{slash}Device{slash}tool"
                )))
                .is_err()
            );
        }
        assert!(
            inspectable_path(Path::new(&format!("{slash}{slash}.{slash}pipe{slash}tool"))).is_err()
        );
    }

    #[cfg(windows)]
    #[test]
    fn n01_windows_ambiguous_verbatim_components_are_rejected() {
        let slash = char::from(92);
        let prefix = format!("{slash}{slash}?{slash}D:{slash}");
        for tail in [
            format!("safe.{slash}tool"),
            format!("safe {slash}tool"),
            format!("safe{slash}..{slash}tool"),
            "safe/tool".into(),
        ] {
            assert!(
                inspectable_path(Path::new(&format!("{prefix}{tail}"))).is_err(),
                "ambiguous namespace component: {tail}"
            );
        }
    }

    fn load(root: &Path, extra: &[&str]) -> Result<Config, &'static str> {
        let mut args = vec![
            OsString::from("codeatlas"),
            OsString::from("analyze"),
            root.into(),
        ];
        args.extend(extra.iter().map(OsString::from));
        Config::load(&command().try_get_matches_from(args).unwrap())
    }

    #[test]
    fn a1_s01_database_selectors_are_file_backed_and_absolute() {
        let temp = tempfile::tempdir().unwrap();
        for selector in [
            ":memory:",
            "   ",
            "file:synthetic?mode=memory",
            "FILE:synthetic",
        ] {
            assert!(
                load(temp.path(), &["--db", selector]).is_err(),
                "{selector:?}"
            );
        }
        let value = load(temp.path(), &["--db", "synthetic-relative.sqlite"]).unwrap();
        assert!(
            value.db.is_absolute(),
            "operator database paths must become absolute literals"
        );
    }

    #[test]
    fn a1_s06_worker_count_is_bounded() {
        let temp = tempfile::tempdir().unwrap();
        for count in ["257", "999999999"] {
            let parsed = command().try_get_matches_from([
                OsString::from("codeatlas"),
                "analyze".into(),
                temp.path().into(),
                "--workers".into(),
                count.into(),
            ]);
            assert!(
                parsed.is_err() || Config::load(&parsed.unwrap()).is_err(),
                "{count}"
            );
        }
        assert_eq!(
            load(temp.path(), &["--workers", "256"])
                .unwrap()
                .workers
                .get(),
            256
        );
    }

    #[test]
    fn a1_s12_release_discovery_excludes_build_checkout() {
        let candidates = analyzer_candidates(Path::new("/synthetic/install/codeatlas"));
        assert_eq!(
            candidates[0],
            Path::new("/synthetic/install/typescript-analyzer/src/main.ts")
        );
        assert_eq!(candidates.len(), if cfg!(debug_assertions) { 2 } else { 1 });
    }

    #[test]
    fn a1_p04_explicit_program_flag_precedes_environment() {
        let flag = PathBuf::from("synthetic-flag");
        assert_eq!(select(Some(&flag), "PATH"), Some(flag));
    }

    #[test]
    fn a1_s10_outside_spelling_cannot_traverse_an_intermediate_target_link() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let outside = temp.path().join("outside");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        let entry = temp.path().join("outside-entry");
        let exit = root.join("exit");
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(&root, &entry).unwrap();
            std::os::windows::fs::symlink_dir(&outside, &exit).unwrap();
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&root, &entry).unwrap();
            std::os::unix::fs::symlink(&outside, &exit).unwrap();
        }
        std::fs::write(outside.join("program"), "synthetic").unwrap();
        let canonical = root.canonicalize().unwrap();
        assert!(explicit_program(&entry.join("exit/program"), &canonical, &root).is_err());
        assert!(explicit_program(&outside.join("program"), &canonical, &root).is_ok());
    }
}
