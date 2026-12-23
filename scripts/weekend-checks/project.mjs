// Which checks read which expected results in this repository.
//
// The commands, the environment and the comparison with ci.yml come from the scoring tool, so both
// tools run the same checks as CI. engine.mjs refuses to run if they are no longer the same.

import { ENGINE } from "../verification/engine.mjs";
import { KINDS } from "./expected-results.mjs";

const GIGABYTE = 2 ** 30;

/** A check that the scoring tool runs too. */
function shared(name) {
    const step = ENGINE.steps.find((other) => other.name === name);
    if (!step) throw new Error(`engine.mjs has no check "${name}"`);
    return step;
}

/**
 * The Rust test program `target` of the package in `folder`. It is started directly, because
 * `cargo test` would first look for changed code, and would also run the tests in comments.
 */
export const tests = (folder, target) => ({
    name: `${folder.split("/").at(-1)} ${target}`,
    kind: "tests",
    folder,
    target,
});

const FIXTURES = "tests/fixtures";
const SCANNER = "crates/adapters/codeatlas-scanner-fs";
const PARSER = "crates/adapters/codeatlas-parser-treesitter";
const CLI = "crates/entrypoints/codeatlas-cli";

/** The names of the checks. A change can be noticed by any of them, and each has its own result. */
export const ENGINE_TESTS = "engine tests";
export const OTHER_TESTS = "other Rust tests";
export const COMPILER = "compiler check";

/**
 * Who reads each kind of file. All checks of a kind always run, so one of them cannot hide what
 * another one misses. Within one check, the quickest test program comes first, and the first
 * failure ends the check.
 *
 * - The engine tests compare expected results with what the engine finds.
 * - The other Rust tests do not run the engine. They compare the golden files with the source
 *   text, and the scenarios with a simple store that is part of the tests.
 * - The compiler check compares expected results with what the TypeScript compiler finds. It does
 *   not read the scenarios.
 */
export const READERS = {
    "golden files": {
        [ENGINE_TESTS]: [
            tests(SCANNER, "fixtures"),
            tests(FIXTURES, "symbols"),
            tests(FIXTURES, "fallback"),
            tests(FIXTURES, "semantics"),
            tests(FIXTURES, "graph"),
            tests(CLI, "analyze"),
        ],
        [OTHER_TESTS]: [tests(FIXTURES, "source_fixtures")],
        [COMPILER]: [shared("check:fixtures")],
    },
    "port scenarios": {
        [ENGINE_TESTS]: [tests(FIXTURES, "sqlite_ports"), tests(FIXTURES, "query_graph")],
        [OTHER_TESTS]: [tests(FIXTURES, "port_behaviour")],
    },
    "symbol cases": { [ENGINE_TESTS]: [tests(PARSER, "symbols")], [COMPILER]: [shared("check:symbol-cases")] },
    "parser cases": { [ENGINE_TESTS]: [tests(PARSER, "cases")], [COMPILER]: [shared("check:parser-cases")] },
};

export const PROJECT = {
    name: ENGINE.name,
    root: ENGINE.root,
    ignored: ENGINE.ignored,
    avoidDrive: ENGINE.avoidDrive,
    programs: ENGINE.programs,
    environment: ENGINE.environment,
    versions: ENGINE.versions,
    problems: ENGINE.problems,
    /** Bytes that must be free before the preparation, and before each change. */
    space: 5 * GIGABYTE,
    spaceForOne: GIGABYTE,
    /** It builds the same packages as CI, so the test programs are the ones that CI runs. */
    build: shared("build"),
    kinds: KINDS.map(({ id }) => ({ id, checks: READERS[id] })),
};
