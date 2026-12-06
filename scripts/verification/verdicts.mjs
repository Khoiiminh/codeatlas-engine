// What the end of a check means. A failure counts only if it names a failing test, a failing case
// or an error in the code. Anything else is a harness error, because it says nothing about the
// change that is being checked.

import { readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { HarnessError } from "./changes.mjs";

/** Windows' exit codes for a program that could not start, or that was stopped from outside. */
const WINDOWS_PROBLEMS = new Map([
    [0xc0000017, "there was not enough memory"],
    [0xc000009a, "Windows ran out of resources"],
    [0xc000012d, "there was not enough memory"],
    [0xc0000135, "a DLL was missing"],
    [0xc000013a, "a program was interrupted"],
    [0xc0000142, "Windows could not start a program"],
]);

/** The same problems, and others, as text. A test that fails because of one prints it. */
const PROBLEM_TEXTS = [
    ...[...WINDOWS_PROBLEMS].map(([code, meaning]) => {
        const forms = [`0x${code.toString(16)}`, String(code), String(code - 2 ** 32)];
        return [new RegExp(`(?<![\\w-])(?:${forms.join("|")})(?!\\w)`, "i"), meaning];
    }),
    [/\bENOSPC\b|no space left on device|not enough space on the disk|\(os error (?:28|112)\)/i, "the disk is full"],
    [/\bENOMEM\b|paging file is too small|\(os error 1455\)|memory allocation of \d+ bytes failed/i, "memory ran out"],
    // Another program, such as a virus scanner or an earlier test, had a file or a port.
    [/\(os error (?:5|32|33)\)|\bEBUSY\b|being used by another process/i, "a file was locked or access was denied"],
    [/\bEADDRINUSE\b|address already in use|\(os error (?:98|48|10048)\)/i, "a network port was in use"],
];

/** How much of a message is kept in a result. The logs have all of it. */
const MAX_MESSAGE = 4000;
const short = (text) => (text.length > MAX_MESSAGE ? `${text.slice(0, MAX_MESSAGE)}\n[shortened]` : text).trim();

/**
 * @typedef {{ name: string, kind: "build" | "lint" | "tests" | "types" | "script" }} Step
 * @typedef {{ code: number | null, signal: string | null, stdout: string, stderr: string }} Run
 * @typedef {{ programs: number, passed: number, ignored: number }} Tests
 * @typedef {{ folder: string, target: string, fresh: boolean, program?: string }} Built
 *     `folder` is the one with the package's Cargo.toml, and `program` a test program's path.
 * @typedef {{ passed: true, tests?: Tests, built?: Built[] } |
 *     { passed: false, result: "caught" | "invalid", test?: string, message: string }} Verdict
 */

function unexplained({ code, signal, stdout, stderr }, what) {
    const end = short(`${stdout.slice(-1500)}\n${stderr.slice(-1500)}`);
    return new HarnessError(`${what} (exit code ${code}, signal ${signal}). The end of its output:\n${end}`);
}

/** Cargo's messages with `--message-format=json`, one per line. */
function cargoMessages(stdout) {
    return stdout
        .split("\n")
        .filter((line) => line.startsWith("{"))
        .map((line) => JSON.parse(line));
}

/**
 * rustc's errors about the files of other crates, not about the code that it compiles. According to
 * `rustc --explain`: E0786 is an invalid metadata file, for example one that was cut off when a
 * program was stopped. E0514 is a crate from another version of rustc, E0461 one for another target
 * and E0462 a staticlib. E0460 and E0464 can come from old files in the build folder ("cargo clean
 * may help"), and E0523 is the old name of E0464. E0519 is two crates with the same metadata, and
 * E0463 a crate that can't be found, such as `std`. A change can cause E0463 only with
 * `extern crate`, but either way the build can't be trusted. E0152 is a lang item that is defined
 * twice. Code can define one only with `#![feature(lang_items)]`, which the stable toolchain refuses,
 * so here it means two copies of the standard library. E0602 is an unknown lint on the command
 * line, which the code can't name. A harness error never gives a wrong number. E0455, E0458 and
 * E0459 are about a `#[link]` attribute in the code, so they aren't here.
 */
const NOT_ABOUT_THE_CODE = new Set([
    ...["E0152", "E0460", "E0461", "E0462", "E0463", "E0464", "E0514", "E0519", "E0523", "E0602", "E0786"],
]);

/** An error code such as E0277. A lint, such as `clippy::identity_op` or `dead_code`, has its name. */
const isCompilerCode = (code) => /^E\d{4}$/.test(code);

/**
 * The errors in the code. Each one has an error code or a place in the code. An error with neither,
 * such as "linking with `link.exe` failed", is not about the code.
 */
function errorsInCode(messages) {
    return messages
        .filter(({ reason, message }) => reason === "compiler-message" && message.level === "error")
        .map(({ message }) => message)
        .filter((message) => message.code || message.spans.some((span) => span.is_primary));
}

/** @returns {Built[]} */
function builtParts(messages) {
    return messages
        .filter(({ reason }) => reason === "compiler-artifact")
        .map(({ manifest_path: manifest, target, profile, executable, fresh }) => ({
            folder: dirname(manifest),
            target: target.name,
            fresh,
            ...(profile.test && executable ? { program: executable } : {}),
        }));
}

/**
 * The failing tests and their messages, from the output of Rust's test programs. Each program
 * ends with a list of the tests that failed.
 */
export function failedTests(stdout) {
    const failures = [];
    for (const [, list] of stdout.matchAll(/^failures:\r?\n((?: {4}\S.*\r?\n)+)\r?\ntest result: FAILED\./gm)) {
        for (const line of list.trimEnd().split("\n")) {
            const test = line.trim();
            const start = stdout.indexOf(`---- ${test} stdout ----`);
            const rest = start === -1 ? "" : stdout.slice(stdout.indexOf("\n", start) + 1);
            const end = /^(?:---- .* stdout ----|failures:)\r?$/m.exec(rest)?.index ?? rest.length;
            failures.push({ test, message: short(rest.slice(0, end)) });
        }
    }
    return failures;
}

/** @returns {Verdict} */
function judgeTests(run) {
    const { code, stdout, stderr } = run;
    const failures = failedTests(stdout);
    if (code === 0) {
        const ok = [...stdout.matchAll(/^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored;/gm)];
        if (ok.length === 0 || failures.length > 0) throw unexplained(run, "it succeeded without running its tests");
        const sum = (column) => ok.reduce((total, found) => total + Number(found[column]), 0);
        return { passed: true, tests: { programs: ok.length, passed: sum(1), ignored: sum(2) } };
    }
    // After a failing test, test programs end with 101. Cargo says so if one ended in another way.
    if (code === 101 && failures.length > 0 && !stderr.includes("process didn't exit successfully")) {
        return { passed: false, result: "caught", ...failures[0] };
    }
    // Endless recursion ends the whole program. Only the code can cause it, and Rust names the
    // thread, which has the name of its test unless the code started it.
    const [message, thread] = /^.*thread '([^'\n]*)'.* has overflowed its stack.*$/m.exec(stderr) ?? [];
    if (thread !== undefined) return { passed: false, result: "caught", test: thread, message: short(message) };
    throw unexplained(run, "it failed without naming a failing test");
}

/**
 * @param {Step} step
 * @param {Run} run
 * @returns {Verdict}
 */
export function judge(step, run) {
    const { code, signal, stdout, stderr } = run;
    if (WINDOWS_PROBLEMS.has(code)) throw unexplained(run, `${step.name}: ${WINDOWS_PROBLEMS.get(code)}`);
    for (const [pattern, meaning] of PROBLEM_TEXTS) {
        const found = pattern.exec(stderr) ?? pattern.exec(stdout);
        if (found) throw unexplained(run, `${step.name}: ${meaning} (its output contains ${JSON.stringify(found[0])})`);
    }
    if (step.kind === "tests") return judgeTests(run);

    if (code === null) throw unexplained(run, `${step.name}: something else stopped it`);
    if (step.kind === "build" || step.kind === "lint") {
        const messages = cargoMessages(stdout);
        if (code === 0 && messages.some(({ reason, success }) => reason === "build-finished" && success)) {
            return { passed: true, built: builtParts(messages) };
        }
        const errors = code === 0 ? [] : errorsInCode(messages);
        const outside = errors.find((error) => NOT_ABOUT_THE_CODE.has(error.code?.code));
        if (outside) {
            const what = `${outside.code.code} is about the build files or the compiler, not the code`;
            throw unexplained(run, `${step.name}: ${what}: ${outside.message}`);
        }
        // Clippy also builds targets that "cargo test" doesn't, such as benches. A change that one of
        // them can't compile doesn't compile, so it is invalid there too, and not a lint's catch.
        const lint = (error) => step.kind === "lint" && error.code && !isCompilerCode(error.code.code);
        const error = errors.find((found) => !lint(found)) ?? errors[0];
        if (!error) throw unexplained(run, `${step.name}: it failed without an error in the code`);
        const message = short(error.rendered ?? error.message);
        return lint(error)
            ? { passed: false, result: "caught", test: error.code.code, message }
            : { passed: false, result: "invalid", message: `it does not compile\n${message}` };
    }
    if (code === 0) return { passed: true };
    if (step.kind === "types") {
        const error = /^\S.*\(\d+,\d+\): error TS\d+: .*$/m.exec(stdout)?.[0];
        if (error) return { passed: false, result: "invalid", message: short(`it does not type-check\n${error}`) };
    }
    if (step.kind === "script" && code === 1) {
        const cases = `${stdout}\n${stderr}`.match(/^ *(?:✗|FAIL) +\S.*$/gm);
        if (cases) return { passed: false, result: "caught", test: step.name, message: short(cases.join("\n")) };
    }
    throw unexplained(run, `${step.name}: it failed without naming a failing case or an error in the code`);
}

/**
 * Notices when Cargo reuses something that it built from other code than the copy has now. A
 * mistake that was never compiled would survive every test.
 *
 * A package that is compiled while a change is in the copy counts as built from that change, even
 * if the change is in another package. So a package that depends on the changed one, or embeds a
 * changed file, is never reused for other code. A package that Cargo compiles again for another
 * reason counts so too. Its reuse later is then a harness error, which never gives a wrong number.
 */
export class BuildMemory {
    /** @type {Map<string, string>} */
    #builtFrom = new Map();

    /**
     * @param {string} step builds with other settings are kept apart
     * @param {Built[]} built
     * @param {{ current: string, changed: (folder: string) => boolean,
     *     reaches?: (folder: string) => boolean }} state `current` names the code in the copy now,
     *     "unchanged" or the change. `changed` says whether a package holds the changed file, and
     *     `reaches` whether the change can be in a package's build (see `reachedBy`). A package
     *     that Cargo built again only because an earlier change was put back is built from
     *     unchanged code. Without `reaches`, every package that was built again counts as built
     *     from the change, which is safe, but stops a run that later reuses such a build.
     */
    check(step, built, { current, changed, reaches = () => true }) {
        for (const folder of new Set(built.map((part) => part.folder))) {
            const key = `${step}\n${folder}`;
            const before = this.#builtFrom.get(key) ?? "unchanged";
            if (built.some((part) => part.folder === folder && !part.fresh)) {
                this.#builtFrom.set(key, reaches(folder) ? current : "unchanged");
            } else if (before !== current && (before !== "unchanged" || changed(folder))) {
                throw new HarnessError(
                    `${step}: Cargo reused ${folder} built from ${before}, but the code is ${current}`,
                );
            }
        }
    }
}

/**
 * Which packages a change can be in: the package that holds the changed file, every package whose
 * compiler read the file since the change (also through `include!` or `#[path]`, from the dep-info
 * files), and every package that uses one of these through a path dependency, directly or through
 * others (any kind: normal, dev or build). A file or crate root inside several package folders
 * belongs to the nearest one. A crate root in no package of the list makes every package count,
 * because where its build goes isn't known. `readers` is asked at most once, when first needed.
 *
 * @param {{ manifest_path: string, dependencies: { path?: string }[] }[]} packages the packages
 *     of `cargo metadata --no-deps`, with whole paths
 * @param {string} file the whole path of the changed file
 * @param {() => string[]} readers the crate roots whose compiler read the file (`readersOf`)
 * @returns {(folder: string) => boolean} for a package's whole folder
 */
export function reachedBy(packages, file, readers) {
    const plain = (path) => {
        const whole = resolve(path);
        return process.platform === "win32" ? whole.replaceAll("\\", "/").toLowerCase() : whole;
    };
    const folderOf = (pkg) => plain(dirname(pkg.manifest_path));
    const folders = packages.map(folderOf);
    const nearest = (path) =>
        folders.filter((folder) => plain(path).startsWith(`${folder}/`)).sort((a, b) => b.length - a.length)[0];
    /** For each package folder, the folders of the packages that use it. */
    const users = new Map();
    for (const pkg of packages) {
        for (const { path } of pkg.dependencies) {
            if (path === undefined) continue;
            const used = plain(path);
            users.set(used, [...(users.get(used) ?? []), folderOf(pkg)]);
        }
    }
    let reached;
    const find = () => {
        const starts = [file, ...readers()].map(nearest);
        // The changed file may be in no package; a crate root must be in one.
        if (starts.slice(1).includes(undefined)) return { has: () => true };
        const found = new Set(starts.filter((folder) => folder !== undefined));
        // A Set visits what is added while it is being visited, so this follows every chain.
        for (const folder of found) for (const user of users.get(folder) ?? []) found.add(user);
        return found;
    };
    return (folder) => (reached ??= find()).has(plain(folder));
}

/**
 * Whether rustc read `file` after `since`. Each compiled package has dep-info files (".d") in the
 * build folder, which list the source files that rustc read. Rust 1.100 writes rustc's own ones
 * into `build/<package>/<hash>/out/`, with paths from the workspace's folder, and Cargo's beside
 * the programs, with whole paths. A file that no module includes, for example, is in none of them.
 *
 * @param {string} target the build folder
 * @param {string} copy the workspace's folder
 * @param {string} file the whole path of the changed file
 * @param {number} since milliseconds since 1970
 */
export function wasCompiled(target, copy, file, since) {
    return readersOf(target, copy, file, since).length > 0;
}

/**
 * The crates whose compiler read `file` after `since`, as the whole paths of their crate roots. In
 * each list of a dep-info file, rustc puts the crate root (such as `src/lib.rs`) first, and then
 * every other file it read, also through `include!`, `include_str!` or `#[path]`. See `wasCompiled`.
 *
 * @param {string} target the build folder
 * @param {string} copy the workspace's folder
 * @param {string} file the whole path of the changed file
 * @param {number} since milliseconds since 1970
 * @returns {string[]}
 */
export function readersOf(target, copy, file, since) {
    // Make's format: a space in a path is written as "\ ".
    const unescape = (path) => path.replaceAll("\\ ", " ");
    const plain = (path) => (process.platform === "win32" ? path.replaceAll("\\", "/").toLowerCase() : path);
    const wanted = plain(resolve(file));
    const roots = [];
    for (const name of readdirSync(target, { recursive: true })) {
        if (!name.endsWith(".d") || name.split(/[\\/]/)[0] === "incremental") continue;
        const path = join(target, name);
        // A second less, because some file systems keep times only to the second.
        if (statSync(path).mtimeMs < since - 1000) continue;
        for (const line of readFileSync(path, "utf8").split(/\r?\n/)) {
            const colon = line.indexOf(": ");
            if (colon === -1) continue;
            const listed = line
                .slice(colon + 2)
                .split(/(?<!\\) /)
                .map((entry) => entry.trim())
                .filter(Boolean)
                .map((entry) => resolve(copy, unescape(entry)));
            if (listed.some((entry) => plain(entry) === wanted)) roots.push(listed[0]);
        }
    }
    return roots;
}
