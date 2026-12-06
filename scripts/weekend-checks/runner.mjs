// Checks one part of the list: makes one change at a time in a copy, and records which checks
// noticed it. Nothing here changes the repository.
//
// In the work folder, copy/, target/ and tmp/ are only needed during the run. Everything that shows
// how the results came about is in evidence/:
// - identity.json: what was checked, by which tool, and which part this is
// - changes.json: the whole list, and copy.json: the hash of every file in the copy
// - unchanged.json and rewritten.json: the checks of the unchanged data
// - results/: one file for each change, and logs/: everything that the programs wrote
// - events.jsonl, ended.json and, last of all, SHA256SUMS
//
// How a program is run, and what its end means, comes from the scoring tool.

import { appendFileSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { HarnessError, Refused } from "../verification/changes.mjs";
import {
    differences,
    freeSpace,
    hashFolder,
    hashOf,
    makeCopy,
    sha256,
    version,
    workFolderProblem,
    writeNew,
} from "../verification/files.mjs";
import { runProgram, stopStrays } from "../verification/programs.mjs";
import { toolHash as scoringToolHash } from "../verification/runner.mjs";
import { failedTests, judge } from "../verification/verdicts.mjs";
import { applyChange, listChanges, rewrite } from "./expected-results.mjs";

/** "not checked" means that the time was up before all checks had ended. */
export const RESULTS = ["caught", "survived", "timeout", "not checked"];

/** How long one program may run. It is a hang, not a catch, if it takes longer. */
const COMMAND_SECONDS = 120;

const json = (value) => `${JSON.stringify(value, null, 2)}\n`;
const rounded = (seconds) => Math.round(seconds * 10) / 10;

/** The time for the whole run is up. This is not an error. */
class TimeIsUp extends Error {}

/** The hash of this tool and of the scoring tool, whose code it uses, without their tests. */
export function toolHash() {
    const files = hashFolder(fileURLToPath(new URL(".", import.meta.url)));
    const own = Object.entries(files).filter(([name]) => name.endsWith(".mjs") && !name.endsWith(".test.mjs"));
    return hashOf([own, scoringToolHash()]);
}

/**
 * Messages of a failing test that come from the computer, not from the expected results. No
 * expected result can stop the analyzer, because the analyzer does not read them. The scoring tool
 * already knows the messages for a full disk and too little memory.
 */
const COMPUTER_PROBLEMS = [
    /\bthe analyzer (?:exited|stopped|sent|made no progress|did not|speaks)\b/i,
    /\bcould not start\b/i,
    /\bsemantic analysis (?:is not available|failed)\b/i,
    /\bAnalyzerFailed\b/,
    /\bInstall Node and run npm ci\b/,
    // Anything but a missing file (2) or folder (3), which a changed path can cause.
    /\(os error (?![23]\))\d+\)/,
];

/**
 * The verdict on one program, by the scoring tool's rules and these two:
 * - a failing test counts only if it has a name. Expected results cannot cause a stack overflow;
 * - a failing test does not count if its program had a problem with the computer.
 */
export function judgeStrictly(step, run) {
    const verdict = judge(step, run);
    if (verdict.passed) return verdict;
    if (verdict.result !== "caught") throw new HarnessError(`${step.name} failed: ${verdict.message}`);
    if (step.kind !== "tests") return verdict;
    const failures = failedTests(run.stdout);
    if (failures.length === 0) throw new HarnessError(`${step.name}: it crashed. ${verdict.message}`);
    for (const pattern of COMPUTER_PROBLEMS) {
        const found = pattern.exec(run.stdout) ?? pattern.exec(run.stderr);
        if (found) throw new HarnessError(`${step.name}: a problem with the computer: ${found[0]}\n${verdict.message}`);
    }
    return { ...verdict, failed: failures.map(({ test }) => test) };
}

/** The result of a change from the results of its checks. One check is enough to notice it. */
export function resultOf(checks) {
    const results = Object.values(checks).map(({ result }) => result);
    if (results.length === 0) throw new HarnessError("no check reads this file");
    if (results.includes("caught")) return "caught";
    return results.includes("timeout") ? "timeout" : "survived";
}

class Bench {
    #project;
    #work;
    #commandSeconds;
    #interrupt;
    /** @type {{ folder: string, target: string, program?: string }[]} */
    #built = [];
    /** The number of tests that each program ran on the unchanged data. */
    #tests = new Map();
    #deadline;

    /** @param {{ work: string, stopAt: Date, commandSeconds: number, interrupt?: AbortSignal }} options */
    constructor(project, { work, stopAt, commandSeconds, interrupt }) {
        this.#project = project;
        this.#work = work;
        this.#commandSeconds = commandSeconds;
        this.#interrupt = interrupt;
        // From now on, a change to the computer's clock makes no difference.
        this.#deadline = performance.now() + (stopAt.getTime() - Date.now());
        this.copy = join(work, "copy");
        this.target = join(work, "target");
        this.tmp = join(work, "tmp");
        this.evidence = join(work, "evidence");
        this.env = project.environment(this);
        this.hashes = {};
    }

    get secondsLeft() {
        return (this.#deadline - performance.now()) / 1000;
    }

    read = (file) => readFileSync(join(this.copy, file), "utf8");

    #testProgram({ name, folder, target }) {
        const found = this.#built.filter(
            (part) => part.program && part.target === target && relative(join(this.copy, folder), part.folder) === "",
        );
        if (found.length !== 1) throw new HarnessError(`${found.length} test programs were built for "${name}"`);
        return { program: found[0].program, args: [], cwd: folder };
    }

    /**
     * Runs one program, and judges it. Its output is kept in `logs`.
     *
     * @returns {Promise<{ name: string, seconds: number, result: "passed" | "caught" | "timeout" }>}
     */
    async #run(step, logs, seconds) {
        const { program, args, cwd } = step.folder ? this.#testProgram(step) : step;
        const left = this.secondsLeft;
        if (left <= 0) throw new TimeIsUp();
        mkdirSync(join(this.evidence, logs), { recursive: true });
        const file = `${logs}/${step.name.replace(/[^\w-]+/g, "-")}`;
        const [stdout, stderr] = [`${file}.out.txt`, `${file}.err.txt`].map((path) => join(this.evidence, path));
        const started = performance.now();
        const ended = await runProgram({
            ...{ program, args, cwd: join(this.copy, cwd ?? ""), env: this.env },
            ...{ seconds: Math.min(seconds, left), stdout, stderr, interrupt: this.#interrupt },
        });
        const record = { name: step.name, seconds: rounded((performance.now() - started) / 1000), logs: file };
        if (ended.end === "time is up") {
            if (left <= seconds) throw new TimeIsUp();
            return { ...record, result: "timeout", message: `it had not ended after ${seconds} s` };
        }
        if (ended.end !== "exit") throw new HarnessError(`"${step.name}" was stopped: ${ended.end}`);
        const output = { stdout: readFileSync(stdout, "utf8"), stderr: readFileSync(stderr, "utf8") };
        const { passed, built, ...verdict } = judgeStrictly(step, { ...ended, ...output });
        if (built) this.#built = built;
        if (verdict.tests) {
            const before = this.#tests.get(step.name) ?? verdict.tests;
            this.#tests.set(step.name, before);
            if (hashOf(verdict.tests) !== hashOf(before)) {
                const counts = `${JSON.stringify(verdict.tests)} instead of ${JSON.stringify(before)}`;
                throw new HarnessError(`"${step.name}" ran other tests than for the unchanged data: ${counts}`);
            }
        }
        return { ...record, result: "passed", exitCode: ended.code, ...verdict };
    }

    /** Builds the test programs. This can take as long as there is time left. */
    async build() {
        const record = await this.#run(this.#project.build, "logs/build", Infinity);
        this.verifyCopy();
        return record;
    }

    /**
     * Runs every check of one kind. Each check runs its programs until one of them fails.
     *
     * @returns {Promise<Record<string, { result: string, programs: object[] }>>}
     */
    async #checkKind(kind, logs) {
        const checks = {};
        for (const [name, steps] of Object.entries(this.#project.kinds.find(({ id }) => id === kind).checks)) {
            const check = { result: "survived", programs: [] };
            for (const step of steps) {
                const record = await this.#run(step, logs, this.#commandSeconds);
                check.programs.push(record);
                if (record.result !== "passed") {
                    check.result = record.result;
                    break;
                }
            }
            checks[name] = check;
        }
        return checks;
    }

    /** The whole copy must be what it was, whatever the checks did. */
    verifyCopy() {
        const changed = differences(this.hashes, hashFolder(this.copy));
        if (changed.length > 0) throw new HarnessError(`the copy has changed: ${changed.slice(0, 20).join(", ")}`);
    }

    /**
     * Writes some files in the copy and runs the checks of these kinds. Afterwards, whatever
     * happened, it puts the files back, stops every program that is left, and compares the whole
     * copy with its hashes.
     *
     * @param {Record<string, string>} contents
     */
    async #checkWith(contents, kinds, logs) {
        const free = freeSpace(this.#work);
        if (free < this.#project.spaceForOne) {
            throw new HarnessError(`the disk is almost full: ${(free / 2 ** 30).toFixed(1)} GB are free`);
        }
        const originals = Object.keys(contents).map((file) => [
            join(this.copy, file),
            readFileSync(join(this.copy, file)),
        ]);
        const found = {};
        let stopped = [];
        let problem;
        try {
            for (const [file, text] of Object.entries(contents)) writeFileSync(join(this.copy, file), text);
            for (const kind of kinds) found[kind] = await this.#checkKind(kind, `${logs}/${kind.replaceAll(" ", "-")}`);
        } catch (error) {
            problem = error;
        }
        try {
            for (const [path, original] of originals) writeFileSync(path, original);
            stopped = await stopStrays([this.copy, this.target, this.tmp], this.#project.programs);
            this.verifyCopy();
        } catch (error) {
            // If the time is up, only this is an error.
            if (problem && !(problem instanceof TimeIsUp)) error.message = `${problem.message}\nThen: ${error.message}`;
            throw error;
        }
        if (problem) throw problem;
        return { found, ...(stopped.length > 0 ? { stopped } : {}) };
    }

    /** Every check must pass on data that says the same as before. */
    async mustPass(contents, name) {
        const kinds = this.#project.kinds.map(({ id }) => id);
        const { found, stopped } = await this.#checkWith(contents, kinds, `logs/${name}`);
        writeNew(join(this.evidence, `${name}.json`), json({ files: Object.keys(contents), found, stopped }));
        for (const [kind, checks] of Object.entries(found)) {
            for (const [check, { result, programs }] of Object.entries(checks)) {
                if (result === "survived") continue;
                const { name: program, message } = programs.at(-1);
                throw new HarnessError(`the ${name} ${kind} did not pass the ${check} (${program}): ${message}`);
            }
        }
    }

    /** Makes one change, and records which checks notice it. */
    async checkChange(change) {
        const { id, kind, file, at, action } = change;
        const started = performance.now();
        try {
            const contents = { [file]: applyChange(this.read(file), change) };
            const { found, ...more } = await this.#checkWith(contents, [kind], `logs/${id}`);
            const seconds = rounded((performance.now() - started) / 1000);
            return { id, file, at, action, result: resultOf(found[kind]), checks: found[kind], seconds, ...more };
        } catch (error) {
            if (!(error instanceof TimeIsUp)) throw error;
            return notChecked(change, "the time was up while it was checked");
        }
    }
}

const notChecked = ({ id, file, at, action }, message) => ({ id, file, at, action, result: "not checked", message });

/** The number of the part that checks the change at `index`. Neighbours are in different parts. */
export const partOf = (index, parts) => (index % parts) + 1;

/**
 * Checks one part of the changes. Every part makes its own copy and proves that the checks work.
 *
 * @param {{ work: string, part: number, parts: number, stopAt: Date, commandSeconds?: number,
 *     interrupt?: AbortSignal, print?: (line: string) => void }} options
 * @returns {Promise<"complete" | "time is up">}
 */
export async function checkPart(project, options) {
    const { work, part, parts, stopAt, print = () => {} } = options;
    const unusable = workFolderProblem(work, project.root, project);
    if (unusable) throw new Refused(`the work folder ${work} cannot be used: ${unusable}`);
    mkdirSync(work, { recursive: true });
    const folder = realpathSync.native(work);
    const bench = new Bench(project, { commandSeconds: COMMAND_SECONDS, ...options, work: folder });
    for (const name of ["copy", "target", "tmp", "evidence", "evidence/results"]) mkdirSync(join(folder, name));
    const save = (name, value) => writeNew(join(bench.evidence, name), json(value));
    const note = (event, details) => {
        const line = JSON.stringify({ time: new Date().toISOString(), event, ...details });
        appendFileSync(join(bench.evidence, "events.jsonl"), `${line}\n`);
    };

    let ended;
    let problem;
    let doing = "copying the repository";
    const start = (what) => {
        doing = what;
        note(what);
        const left = Math.max(0, bench.secondsLeft / 60).toFixed(1);
        print(`${left} minutes left: ${what}`);
        if (bench.secondsLeft <= 0) throw new TimeIsUp();
    };
    try {
        start(doing);
        const source = version(project.root);
        bench.hashes = makeCopy(project.root, project.ignored, bench.copy);
        save("copy.json", bench.hashes);
        const wrong = project.problems(bench.copy);
        if (wrong.length > 0) throw new Refused(`these checks are not the ones that CI runs:\n  ${wrong.join("\n  ")}`);
        const changes = listChanges(Object.keys(bench.hashes), bench.read);
        const list = json(changes);
        writeNew(join(bench.evidence, "changes.json"), list);
        save("identity.json", {
            project: project.name,
            ...source,
            copy: hashOf(bench.hashes),
            tool: toolHash(),
            changes: sha256(list),
            versions: project.versions(bench.copy, bench.env),
            stopAt: stopAt.toISOString(),
            parts,
            part,
        });

        start("building the test programs");
        note("built", await bench.build());
        start("running every check on the unchanged data");
        await bench.mustPass({}, "unchanged");
        start("running every check on the same data, rewritten without a change");
        const files = [...new Set(changes.map(({ file }) => file))];
        await bench.mustPass(Object.fromEntries(files.map((file) => [file, rewrite(bench.read(file))])), "rewritten");

        const own = changes.filter((_, index) => partOf(index, parts) === part);
        start(`checking ${own.length} of ${changes.length} changes`);
        let unchecked = 0;
        for (const [index, change] of own.entries()) {
            doing = `checking the change ${change.id}`;
            const result =
                bench.secondsLeft > 0
                    ? await bench.checkChange(change)
                    : notChecked(change, "the time was up before it started");
            save(`results/${change.id}.json`, result);
            if (result.result === "not checked") unchecked++;
            if (result.result !== "caught" || (index + 1) % 25 === 0) {
                print(`${index + 1}/${own.length}: ${change.id} ${result.result}`);
            }
        }
        ended = { how: unchecked > 0 ? "time is up" : "complete" };
    } catch (error) {
        if (error instanceof TimeIsUp) {
            ended = { how: "time is up", doing };
        } else {
            // Anything unexpected counts as a harness error, so it can never look like a result.
            const expected = error instanceof Refused || error instanceof HarnessError;
            ended = { how: error instanceof Refused ? "refused" : "harness error", doing };
            ended.message = expected ? error.message : error.stack;
            problem = error;
        }
    }
    note("ended", ended);
    save("ended.json", ended);
    // Last of all, so that it covers everything else.
    const sums = Object.entries(hashFolder(bench.evidence)).map(([path, hash]) => `${hash} *${path}\n`);
    writeNew(join(bench.evidence, "SHA256SUMS"), sums.join(""));
    if (problem) throw problem;
    return ended.how;
}
