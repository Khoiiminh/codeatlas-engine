// What the scoring tool knows about this repository: the checks that CI runs, which of them to run
// first for each file, and the control cases. Another repository needs a file like this one.

import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { HarnessError } from "./changes.mjs";

const ANALYZER = "packages/typescript-analyzer";
const ARCHITECTURE = "codeatlas-architecture-tests";

// ---------------------------------------------------------------------------------------------
// The checks

const cargo = (name, kind, ...args) => ({ name, kind, program: "cargo", args });
/** npm would only start the same program, with one more process to stop. */
const node = (name, kind, ...args) => ({ name, kind, program: process.execPath, args, cwd: ANALYZER });

// CI tests the architecture on its own, so Cargo gives the other crates other package features
// than with `--workspace` alone. Both builds here use the same packages as CI.
const REST = ["test", "--workspace", "--exclude", ARCHITECTURE, "--locked"];
const ONLY_ARCHITECTURE = ["test", "-p", ARCHITECTURE, "--locked"];
const BUILD_ONLY = ["--no-run", "--message-format=json"];

const BUILD = cargo("build", "build", ...REST, ...BUILD_ONLY);
const BUILD_ARCHITECTURE = cargo("build the architecture test", "build", ...ONLY_ARCHITECTURE, ...BUILD_ONLY);
const ALL_TESTS = cargo("all tests", "tests", ...REST);
const ARCHITECTURE_TEST = cargo("architecture test", "tests", ...ONLY_ARCHITECTURE);
const TYPECHECK = node("typecheck", "types", "node_modules/typescript/bin/tsc", "--noEmit");
const CHECK_FIXTURES = node("check:fixtures", "script", "./scripts/check-fixtures.ts");
const CHECK_PARSER_CASES = node("check:parser-cases", "script", "./scripts/check-parser-cases.ts");
const CHECK_SYMBOL_CASES = node("check:symbol-cases", "script", "./scripts/check-symbol-cases.ts");
const SCRIPTS = [CHECK_FIXTURES, CHECK_PARSER_CASES, CHECK_SYMBOL_CASES];
const CLIPPY_OPTIONS = ["--workspace", "--all-targets", "--locked", "--message-format=json", "--", "-D", "warnings"];
const CLIPPY = cargo("clippy", "lint", "clippy", ...CLIPPY_OPTIONS);

/**
 * Every check that a change must pass to survive. Clippy is last, because it can only notice how
 * code is written: a change that only Clippy catches is counted apart.
 */
const STEPS = [...[BUILD, BUILD_ARCHITECTURE, TYPECHECK], ...[ALL_TESTS, ARCHITECTURE_TEST, ...SCRIPTS], CLIPPY];

/**
 * Runs some of the test programs that BUILD has just built. "all tests" runs the same programs
 * again, so this only changes the order.
 *
 * @param {{ folder: string, target?: string }[]} wanted
 */
const ownTests = (wanted) => ({ name: "own tests", kind: "tests", wanted });

/**
 * The tests that run the analyzer, quickest first. The check:* scripts use only the TypeScript
 * compiler and their own rules, so they cannot notice a mistake in `src`.
 */
export const ANALYZER_TESTS = [
    { folder: "tests/fixtures", target: "semantic_rules" },
    { folder: "tests/fixtures", target: "module_sites" },
    { folder: "tests/fixtures", target: "semantics" },
    { folder: "tests/fixtures", target: "graph" },
    { folder: "crates/adapters/codeatlas-semantic-typescript", target: "analyzer" },
];

/** The checks to run first after a change to `file`, or undefined if the tool does not support it. */
function firstSteps(file) {
    const crate = /^(crates\/[^/]+\/[^/]+|tests\/(?:architecture|fixtures))\/src\/.+\.rs$/.exec(file)?.[1];
    if (crate === "tests/architecture") return [BUILD_ARCHITECTURE, ARCHITECTURE_TEST];
    if (crate) return [BUILD, ownTests([{ folder: crate }])];
    if (/^packages\/typescript-analyzer\/src\/.+\.ts$/.test(file)) return [TYPECHECK, BUILD, ownTests(ANALYZER_TESTS)];
    if (/^packages\/typescript-analyzer\/scripts\/.+\.ts$/.test(file)) return [TYPECHECK, ...SCRIPTS];
    return undefined;
}

function unsupported(file) {
    if (firstSteps(file)) return undefined;
    return "only .rs files in the src folder of a crate, and .ts files in src or scripts of the analyzer, are supported";
}

// ---------------------------------------------------------------------------------------------
// CI

const SETUP = "setup";
const NOT_A_CHECK = "it publishes or combines results, and checks no code";
const OTHER_FILES = "it reads none of the files that this tool can change";
const RUST_SETUP = {
    "rustup show active-toolchain || rustup toolchain install": SETUP,
    "npm ci --ignore-scripts": SETUP,
};
const OWN_TESTS = {
    "node --test scripts/verification/score.test.mjs": "it tests this tool, not the engine",
};

/** Every command in ci.yml, by job: the check that runs it here, or why it is not needed. */
const CI_COMMANDS = {
    rust: {
        ...RUST_SETUP,
        "cargo fmt --all --check":
            "it checks only the layout of the changed text, which says nothing about the mistake",
        "cargo clippy --workspace --all-targets --locked -- -D warnings": CLIPPY,
        "cargo test --workspace --locked --exclude codeatlas-architecture-tests": ALL_TESTS,
        ...OWN_TESTS,
    },
    portability: {
        ...RUST_SETUP,
        "cargo test --workspace --locked --exclude codeatlas-architecture-tests": ALL_TESTS,
        ...OWN_TESTS,
    },
    benchmark: {
        ...RUST_SETUP,
        "cargo test --release --locked -p codeatlas-fixture-tests --test benchmark -- --ignored --nocapture":
            "it only reports times, and is not a required check",
    },
    architecture: {
        "rustup show active-toolchain || rustup toolchain install": SETUP,
        "cargo test -p codeatlas-architecture-tests --locked": ARCHITECTURE_TEST,
        "node --test .github/critical-review/gate.test.mjs\nnode .github/critical-review/gate.mjs check": OTHER_FILES,
    },
    contracts: {
        "npm ci --ignore-scripts": SETUP,
        "npm run check:generated": OTHER_FILES,
        "npm run format:check": OTHER_FILES,
        "npm run typecheck": OTHER_FILES,
        "npm run test:consumer": OTHER_FILES,
        [[
            'mkdir -p "$RUNNER_TEMP/contracts"',
            'npm pack --pack-destination "$RUNNER_TEMP/contracts"',
            'sha256sum "$RUNNER_TEMP"/contracts/*.tgz',
        ].join("\n")]: NOT_A_CHECK,
    },
    "typescript-analyzer": {
        "npm ci --ignore-scripts": SETUP,
        "npm run typecheck": TYPECHECK,
        "npm run check:fixtures": CHECK_FIXTURES,
        "npm run check:parser-cases": CHECK_PARSER_CASES,
        "npm run check:symbol-cases": CHECK_SYMBOL_CASES,
    },
    "ci-ok": {
        [[
            'echo "Results: $RESULTS"',
            '[ -n "$RESULTS" ] || exit 1',
            "for result in $RESULTS; do",
            '[ "$result" = "success" ] || exit 1',
            "done",
        ].join("\n")]: NOT_A_CHECK,
    },
};

/** What `npm run` starts for each of these in CI. The steps above start the same programs. */
const NPM_SCRIPTS = {
    typecheck: "tsc --noEmit",
    "check:fixtures": "node ./scripts/check-fixtures.ts",
    "check:parser-cases": "node ./scripts/check-parser-cases.ts",
    "check:symbol-cases": "node ./scripts/check-symbol-cases.ts",
};

/**
 * Every `run` command of a workflow, as "job: command". It reads the plain layout that gate.mjs
 * requires of our workflows.
 */
export function workflowCommands(workflow) {
    const lines = workflow.split(/\r?\n/);
    const found = [];
    let job;
    for (let at = lines.indexOf("jobs:") + 1; at < lines.length; at++) {
        job = /^ {2}([\w-]+):\s*$/.exec(lines[at])?.[1] ?? job;
        const [, before, command] = /^( +(?:- )?)run:\s*(.*)$/.exec(lines[at]) ?? [];
        // Under `defaults`, `run:` starts a list of settings. Anything else without text after it
        // stays in the result as an unknown command.
        const settings = command === "" && /^ +(?:shell|working-directory): /.test(lines[at + 1]);
        if (before === undefined || settings) continue;
        if (command !== "|") {
            found.push(`${job}: ${command}`);
            continue;
        }
        const block = [];
        while (/^\s*$/.test(lines[at + 1] ?? "x") || lines[at + 1]?.search(/\S/) > before.length) {
            block.push(lines[++at].trim());
        }
        found.push(`${job}: ${block.filter(Boolean).join("\n")}`);
    }
    return found;
}

/**
 * The settings in ci.yml that change how a command runs, or whether its failure counts: variables
 * (`env`), conditions (`if`), `continue-on-error`, `shell` and `working-directory`. Each is
 * "job: setting: value", and the variables are "job: env NAME: value". Settings before `jobs:` are
 * in "(every job)". Other settings, such as `with` of an action, the matrix or the time limit, don't
 * change what a command checks.
 */
export function workflowSettings(workflow) {
    const lines = workflow.split(/\r?\n/);
    const found = [];
    let job = "(every job)";
    let variables; // The indentation of the variables of an `env:` block, while one is read.
    for (const line of lines) {
        if (/^\s*(#.*)?$/.test(line)) continue;
        const indent = line.search(/\S/);
        if (variables !== undefined && indent < variables) variables = undefined;
        if (line === "jobs:") job = undefined;
        if (indent === 2 && job !== "(every job)") job = /^ {2}([\w-]+):\s*$/.exec(line)?.[1] ?? job;
        const [, name, value] = /^\s*(?:- )?([\w-]+):\s*(.*)$/.exec(line) ?? [];
        if (variables !== undefined && indent >= variables && name !== undefined) {
            found.push(`${job}: env ${name}: ${value}`);
        } else if (name === "env" && value === "") {
            variables = indent + 1;
        } else if (["if", "continue-on-error", "shell", "working-directory"].includes(name)) {
            found.push(`${job}: ${name}: ${value}`);
        }
    }
    return found;
}

/** Every setting of `workflowSettings` in ci.yml, and why it doesn't change what the checks find. */
const CI_SETTINGS = {
    "(every job): env CARGO_TERM_COLOR: always": "it only colours the output, and here the output has no colours",
    "rust: working-directory: packages/typescript-analyzer": "only npm ci runs there, as here",
    "portability: shell: bash": "the commands are the same in bash",
    "portability: env RUSTFLAGS: -D warnings":
        "a warning fails CI's build there. Here, Clippy (-D warnings) is a check, and a change that only " +
        "a warning notices is caught by Clippy, so it is counted in onlyLint",
    "portability: working-directory: packages/typescript-analyzer": "only npm ci runs there, as here",
    "benchmark: working-directory: packages/typescript-analyzer": "only npm ci runs there",
    "contracts: working-directory: packages/contracts": "the contracts job isn't run here",
    "contracts: if: github.event_name == 'push'": "it only uploads the contract package",
    "typescript-analyzer: working-directory: packages/typescript-analyzer": "the analyzer's checks run there, as here",
    "ci-ok: if: always()": "ci-ok only combines the results",
    "ci-ok: env RESULTS: ${{ join(needs.*.result, ' ') }}": "ci-ok only combines the results",
};

/** Why the checks above may not be the ones that CI runs on the code in `copy`. */
function problems(copy) {
    const read = (path) => readFileSync(join(copy, path), "utf8");
    const found = [];
    const inCi = new Set(workflowCommands(read(".github/workflows/ci.yml")));
    const known = new Set(
        Object.entries(CI_COMMANDS).flatMap(([job, commands]) =>
            Object.keys(commands).map((text) => `${job}: ${text}`),
        ),
    );
    for (const command of inCi) if (!known.has(command)) found.push(`ci.yml runs a new command: ${command}`);
    for (const command of known) if (!inCi.has(command)) found.push(`ci.yml no longer runs: ${command}`);
    const settings = new Set(workflowSettings(read(".github/workflows/ci.yml")));
    for (const setting of settings) if (!CI_SETTINGS[setting]) found.push(`ci.yml sets something new: ${setting}`);
    for (const setting of Object.keys(CI_SETTINGS)) {
        if (!settings.has(setting)) found.push(`ci.yml no longer sets: ${setting}`);
    }
    const { scripts } = JSON.parse(read(`${ANALYZER}/package.json`));
    for (const [name, command] of Object.entries(NPM_SCRIPTS)) {
        if (scripts[name] !== command) found.push(`npm run ${name} starts ${JSON.stringify(scripts[name])} now`);
    }
    const version = read(".node-version").trim();
    if (process.versions.node !== version) found.push(`CI uses Node ${version}, but this is ${process.versions.node}`);
    return found;
}

// ---------------------------------------------------------------------------------------------
// Control cases

const VERSION = "crates/adapters/codeatlas-protocol/src/version.rs";

/**
 * Changes with a known result. `expect` is compared with the whole result, so that a case cannot
 * pass for another reason. For example, it would be invalid if its text had changed since.
 * The last one is the slowest, because it must pass every check.
 */
const CONTROLS = [
    {
        id: "text-is-missing",
        file: VERSION,
        find: "this text does not occur in the file",
        replace: "anything",
        expect: { result: "invalid", message: "the text to replace occurs 0 times" },
    },
    {
        id: "text-occurs-twice",
        file: VERSION,
        find: "assert!(is_protocol_compatible(",
        replace: "assert!(!is_protocol_compatible(",
        expect: { result: "invalid", message: "the text to replace occurs 2 times" },
    },
    {
        id: "does-not-type-check",
        file: `${ANALYZER}/src/analysis/references.ts`,
        find: "// What one source file refers to (ADR-0015;",
        replace: 'const control: number = "text";\n// What one source file refers to (ADR-0015;',
        expect: { result: "invalid", message: "it does not type-check" },
    },
    {
        id: "does-not-compile",
        file: VERSION,
        find: 'pub const PROTOCOL_VERSION: &str = "0.1";',
        replace: 'pub const PROTOCOL_VERSION: u32 = "0.1";',
        expect: { result: "invalid", message: "it does not compile" },
    },
    {
        id: "broken-script-check",
        file: `${ANALYZER}/scripts/check-parser-cases.ts`,
        find: "const agree = compilerBroken === treeSitterBroken;",
        replace: "const agree = compilerBroken !== treeSitterBroken;",
        expect: { result: "caught", test: "check:parser-cases" },
    },
    {
        id: "broken-rust-check",
        file: VERSION,
        find: 'assert!(is_protocol_compatible("1.0", "1.4"));',
        replace: 'assert!(!is_protocol_compatible("1.0", "1.4"));',
        expect: { result: "caught", test: "version::tests::stable_major_ignores_minor" },
    },
    {
        id: "only-a-comment",
        file: VERSION,
        find: "/// Parses a `MAJOR.MINOR` protocol version.",
        replace: "/// Reads a `MAJOR.MINOR` protocol version.",
        expect: { result: "survived" },
    },
];

// ---------------------------------------------------------------------------------------------

/**
 * The variables the checks get, and no others. One like CODEATLAS_BLESS, which lets tests rewrite
 * their expected results, could turn a caught change into a survivor. The profile folders are in
 * `tmp`, so a test can't write into the real ones, or leave something there for the next check.
 * Cargo and rustup still use the real ones, where the toolchain is.
 */
function environment({ target, tmp }) {
    const kept =
        /^(PATH|PATHEXT|USER|USERNAME|LANG|SYSTEMROOT|SYSTEMDRIVE|WINDIR|COMSPEC|PROGRAMDATA|PROGRAMFILES.*|COMMONPROGRAMFILES.*|PROGRAMW6432|COMMONPROGRAMW6432|NUMBER_OF_PROCESSORS|PROCESSOR_ARCHITECTURE|OS|SDKROOT|DEVELOPER_DIR)$/i;
    const profile = join(tmp, "profile");
    return {
        ...Object.fromEntries(Object.entries(process.env).filter(([name]) => kept.test(name))),
        CARGO_HOME: process.env.CARGO_HOME ?? join(homedir(), ".cargo"),
        RUSTUP_HOME: process.env.RUSTUP_HOME ?? join(homedir(), ".rustup"),
        HOME: profile,
        USERPROFILE: profile,
        APPDATA: join(profile, "AppData", "Roaming"),
        LOCALAPPDATA: join(profile, "AppData", "Local"),
        XDG_CONFIG_HOME: join(profile, ".config"),
        XDG_CACHE_HOME: join(profile, ".cache"),
        CI: "true", // A test that needs Node fails if it cannot run, instead of being skipped.
        CARGO_NET_OFFLINE: "true",
        CARGO_TARGET_DIR: target,
        CARGO_TERM_COLOR: "never",
        CODEATLAS_NODE: process.execPath,
        TEMP: tmp,
        TMP: tmp,
        TMPDIR: tmp,
    };
}

/** The programs that decide the results, for example "rustc 1.100.0 (…)". */
function versions(copy, env) {
    const ask = (program, ...args) => {
        const { status, stdout, error } = spawnSync(program, args, {
            cwd: copy,
            env,
            encoding: "utf8",
            windowsHide: true,
        });
        if (status !== 0) throw new HarnessError(`${program} ${args.join(" ")} failed: ${error?.message ?? status}`);
        return stdout.trim();
    };
    return {
        platform: `${process.platform} ${process.arch}`,
        node: process.versions.node,
        cargo: ask("cargo", "--version"),
        rustc: ask("rustc", "--version", "--verbose"),
    };
}

/**
 * The workspace's packages, with their path dependencies, for `reachedBy` in verdicts.mjs.
 * `--no-deps` leaves out the packages from crates.io, which a change can't be in, and `--offline`
 * and `--locked` keep Cargo from downloading or changing anything.
 */
function packages(copy, env) {
    const args = ["metadata", "--format-version", "1", "--no-deps", "--offline", "--locked"];
    const { status, stdout, stderr, error } = spawnSync("cargo", args, {
        cwd: copy,
        env,
        encoding: "utf8",
        windowsHide: true,
        maxBuffer: 2 ** 26,
        timeout: 120_000,
    });
    if (status !== 0) {
        throw new HarnessError(`cargo ${args.join(" ")} failed: ${error?.message ?? `${status} ${stderr.trim()}`}`);
    }
    return JSON.parse(stdout).packages;
}

export const ENGINE = {
    name: "codeatlas-engine",
    root: fileURLToPath(new URL("../..", import.meta.url)),
    /** Folders that Git ignores, but the checks need. */
    ignored: [`${ANALYZER}/node_modules`],
    avoidDrive: "C:",
    /** Bytes that must be free before the preparation, and before each change. */
    space: 10 * 2 ** 30,
    spaceForOne: 2 * 2 ** 30,
    /** The programs that the checks start, besides the ones they build. */
    programs: ["cargo", "cargo-clippy", "clippy-driver", "rustc", "rustdoc", "link", "node"],
    steps: STEPS,
    controls: CONTROLS,
    firstSteps,
    unsupported,
    problems,
    environment,
    versions,
    packages,
};
