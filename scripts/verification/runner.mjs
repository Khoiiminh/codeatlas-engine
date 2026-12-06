// Prepares a work folder, scores the changes in it, and adds up the results.
//
// The work folder holds everything. `prepare` creates copy.json, unchanged.json, controls/ and, at
// the end, prepared.json. `run` adds changes.json, run.json, results/ and, at the end, totals.json
// and SHA256SUMS. The programs' output is in logs/, what happened and when is in events.jsonl, and
// the copy, the build and the temporary files are in copy/, target/ and tmp/.

import {
    appendFileSync,
    existsSync,
    mkdirSync,
    readdirSync,
    readFileSync,
    realpathSync,
    rmSync,
    writeFileSync,
} from "node:fs";
import { basename, join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { applyChange, HarnessError, readChanges, Refused } from "./changes.mjs";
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
} from "./files.mjs";
import { findStrays, runProgram, stopStrays } from "./programs.mjs";
import { BuildMemory, judge, reachedBy, readersOf, wasCompiled } from "./verdicts.mjs";

export const RESULTS = ["caught", "survived", "timeout", "invalid", "not run"];

/** How often a run notes how much time it has used. A run that ends without warning loses no more. */
const CLOCK_SECONDS = 5;

const json = (value) => `${JSON.stringify(value, null, 2)}\n`;
const rounded = (seconds) => Math.round(seconds * 10) / 10;

/** The hash of this tool, without its tests. */
export function toolHash() {
    const files = hashFolder(fileURLToPath(new URL(".", import.meta.url)));
    return hashOf(Object.entries(files).filter(([name]) => name.endsWith(".mjs") && !name.endsWith(".test.mjs")));
}

/** Now, by two clocks. One that doesn't jump may stop while the computer sleeps, and the other can jump. */
const now = () => ({ steady: performance.now(), wall: Date.now() });

/**
 * The time that a run may use, in seconds. It is kept in a file, so that stopping and resuming a
 * run does not give it more time. It counts from `started`, the start of the command, and takes
 * the longer of the times that the two clocks give.
 */
export class Clock {
    #file;
    #before = 0;
    #started;
    #timer;
    #error;

    constructor(file, limit, started) {
        this.#file = file;
        this.limit = limit;
        this.#started = started;
        if (existsSync(file)) {
            // Only complete lines count. The last one can be cut off.
            const lines = readFileSync(file, "utf8").split("\n").slice(0, -1);
            const last = lines.length > 0 ? JSON.parse(lines.at(-1)) : { used: 0, ended: true };
            this.#before = last.used + (last.ended ? 0 : CLOCK_SECONDS);
        }
        this.#note(false);
        this.#timer = setInterval(() => this.#note(false), CLOCK_SECONDS * 1000);
        this.#timer.unref();
    }

    #note(ended) {
        try {
            appendFileSync(this.#file, `${JSON.stringify({ used: rounded(this.used), ended })}\n`);
        } catch (error) {
            this.#error ??= error; // It may be thrown inside a timer, so `left` reports it.
        }
    }

    get used() {
        const { steady, wall } = now();
        return this.#before + Math.max(steady - this.#started.steady, wall - this.#started.wall) / 1000;
    }

    get left() {
        if (this.#error) throw new HarnessError(`the used time cannot be saved: ${this.#error.message}`);
        return this.limit - this.used;
    }

    stop() {
        clearInterval(this.#timer);
        this.#note(true);
    }
}

/** Only one run at a time may use a work folder. */
function lock(work) {
    const file = join(work, "lock");
    if (existsSync(file)) {
        const pid = Number(readFileSync(file, "utf8"));
        let runs = Number.isInteger(pid) && pid > 0 && pid !== process.pid;
        try {
            if (runs) process.kill(pid, 0); // Signal 0 only asks whether the process exists.
        } catch (error) {
            runs = error.code !== "ESRCH";
        }
        if (runs) {
            throw new Refused(
                `process ${pid} is using this work folder. If that is not this tool, delete the file "lock" in it`,
            );
        }
        rmSync(file);
    }
    writeNew(file, String(process.pid));
    return () => rmSync(file);
}

/** Runs `action`, and then always `cleanup`. If both fail, the first error is the one reported. */
async function withCleanup(action, cleanup) {
    let result;
    try {
        result = await action();
    } catch (error) {
        try {
            await cleanup();
        } catch (second) {
            error.message += `\nThe cleanup failed too: ${second.message}`;
        }
        throw error;
    }
    await cleanup();
    return result;
}

/**
 * What a step that was stopped when the time was up gives. The arguments are the seconds that were
 * left for the change and for the whole run when it started. If the run's time is up too, the
 * change was not checked to the end, so it is not run, whichever limit came first.
 *
 * @returns {"not run" | "timeout"}
 */
export function timeUpResult(ownLeft, runLeft) {
    return runLeft <= ownLeft || runLeft <= 0 ? "not run" : "timeout";
}

/**
 * Which packages a change can be in, for BuildMemory: see `reachedBy` and `readersOf`.
 *
 * @param {{ file: string, changedAt: number }} current the change in the copy, and when it was made
 */
export function reachesFor(packages, target, copy, current) {
    const path = join(copy, current.file);
    return reachedBy(packages, path, () => readersOf(target, copy, path, current.changedAt));
}

/** Runs checks on the copy. One change at a time: see "Speed" in README.md. */
class Bench {
    #project;
    #work;
    #clock;
    #changeSeconds;
    #interrupt;
    #memory = new BuildMemory();
    /** When this run started, in milliseconds since 1970. Older programs are not this run's. */
    #since = Date.now();
    /** The change that is in the copy now, and when it was made. */
    #current;
    #packageList;

    /**
     * @param {{ work: string, clock: Clock, changeSeconds: number, interrupt?: AbortSignal,
     *     hashes: Record<string, string>, tests: Record<string, unknown> }} options `work` is a
     *     real path, and `tests` says how many tests each step must run
     */
    constructor(project, { work, clock, changeSeconds, interrupt, hashes, tests }) {
        this.#project = project;
        this.#work = work;
        this.#clock = clock;
        this.#changeSeconds = changeSeconds;
        this.#interrupt = interrupt;
        this.hashes = hashes;
        this.tests = tests;
        this.copy = join(work, "copy");
        this.target = join(work, "target");
        this.tmp = join(work, "tmp");
    }

    get #folders() {
        return [this.copy, this.target, this.tmp];
    }

    /** Refuses to start beside programs that an earlier run left behind. It does not stop them. */
    async refuseStrays() {
        const strays = await findStrays(this.#folders, this.#project.programs);
        if (strays.length === 0) return;
        const list = strays.map(({ pid, command }) => `${pid} ${command}`).join("\n  ");
        throw new Refused(`programs that use this work folder are still running. End them first:\n  ${list}`);
    }

    /** The whole copy must be what it was, whatever the checks did. */
    verifyCopy() {
        const changed = differences(this.hashes, hashFolder(this.copy));
        if (changed.length > 0) throw new HarnessError(`the copy has changed: ${changed.slice(0, 20).join(", ")}`);
    }

    /**
     * The code in the copy now, which package holds the changed file, and which packages the change
     * can be in, for BuildMemory. A project without `packages` gets no `reaches`, so every package
     * that is built again counts as built from the change.
     */
    get #state() {
        const current = this.#current;
        const changed = (folder) => {
            const inCopy = relative(this.copy, folder).replaceAll("\\", "/");
            return current?.file.startsWith(`${inCopy}/`) ?? false;
        };
        const state = { current: current ? `change ${current.id}` : "unchanged", changed };
        if (!this.#project.packages) return state;
        if (!current) return { ...state, reaches: () => false };
        let reaches;
        const find = () => reachesFor(this.#packages, this.target, this.copy, current);
        return { ...state, reaches: (folder) => (reaches ??= find())(folder) };
    }

    /** The workspace's packages. Asked once, when a build first needs them. */
    get #packages() {
        this.#packageList ??= this.#project.packages(this.copy, this.#environment("packages"));
        return this.#packageList;
    }

    /**
     * The variables for one check. It gets a temporary folder and a profile of its own, so that it
     * can't see what an earlier check left there.
     */
    #environment(logs) {
        const tmp = join(this.tmp, basename(logs));
        const env = this.#project.environment({ target: this.target, tmp });
        for (const value of Object.values(env)) {
            if (value === tmp || value.startsWith(`${tmp}${sep}`)) mkdirSync(value, { recursive: true });
        }
        return env;
    }

    /** The programs that a step starts. "own tests" depends on what has just been built. */
    #commands(step, built) {
        if (!step.wanted) return [step];
        return step.wanted.flatMap(({ folder, target }) => {
            const cwd = join(this.copy, folder);
            const found = built.filter(
                (part) => part.program && relative(cwd, part.folder) === "" && (!target || part.target === target),
            );
            if (found.length === 0) throw new HarnessError(`no test program of ${folder} ${target ?? ""} was built`);
            return found.map((part) => ({ program: part.program, args: [], cwd: folder }));
        });
    }

    #logFolder(name) {
        for (let attempt = 1; ; attempt++) {
            const folder = `logs/${name}${attempt > 1 ? `.${attempt}` : ""}`;
            if (existsSync(join(this.#work, folder))) continue;
            mkdirSync(join(this.#work, folder), { recursive: true });
            return folder;
        }
    }

    /** Runs one command of a step. Its output is kept in the folder `logs`. */
    async #start(step, { program, args, cwd }, logs, env, seconds) {
        if (seconds <= 0) return { end: "time is up" };
        const folder = join(this.#work, logs);
        const number = String(readdirSync(folder).length / 2 + 1).padStart(2, "0");
        const file = join(folder, `${number}-${step.name.replace(/[^\w-]+/g, "-")}`);
        const [stdout, stderr] = [`${file}.out.txt`, `${file}.err.txt`];
        const limits = { seconds, interrupt: this.#interrupt };
        const place = { cwd: join(this.copy, cwd ?? ""), env };
        const ended = await runProgram({ program, args, stdout, stderr, ...place, ...limits });
        return { ...ended, stdout: readFileSync(stdout, "utf8"), stderr: readFileSync(stderr, "utf8") };
    }

    /**
     * Runs the steps, each only once, until one fails.
     *
     * @returns {Promise<Record<string, any>>} the result, where it came from, and each step's time
     */
    async check(steps, name, seconds) {
        const started = performance.now();
        const record = { result: "survived", logs: this.#logFolder(name), steps: [] };
        const env = this.#environment(record.logs);
        const seen = new Set();
        let built = [];
        for (const step of steps) {
            if (seen.has(step.name)) continue;
            seen.add(step.name);
            const stepStarted = performance.now();
            const done = { name: step.name, seconds: 0 };
            record.steps.push(done);
            const stop = (result, details) => ({ ...record, result, step: step.name, ...details });
            for (const command of this.#commands(step, built)) {
                const ownLeft = seconds - (performance.now() - started) / 1000;
                const runLeft = this.#clock.left;
                const ended = await this.#start(step, command, record.logs, env, Math.min(ownLeft, runLeft));
                done.seconds = rounded((performance.now() - stepStarted) / 1000);
                if (ended.end === "time is up") {
                    return timeUpResult(ownLeft, runLeft) === "not run"
                        ? stop("not run", { message: "the time for the whole run was up while it was checked" })
                        : stop("timeout", { message: `"${step.name}" had not ended when the time was up` });
                }
                if (ended.end !== "exit") throw new HarnessError(`"${step.name}" was stopped: ${ended.end}`);

                const { passed, result, tests, built: parts, ...details } = judge(step, ended);
                if (!passed) {
                    const onlyLint = step.kind === "lint" && result === "caught";
                    return stop(result, { ...details, ...(onlyLint ? { onlyLint: true } : {}) });
                }
                if (parts) {
                    this.#memory.check(step.name, parts, this.#state);
                    if (step.kind === "build") built = [...built, ...parts];
                }
                if (tests && !step.wanted) {
                    done.tests = tests;
                    const expected = this.tests[step.name] ?? tests;
                    if (hashOf(tests) !== hashOf(expected)) {
                        const counts = `${JSON.stringify(tests)} instead of ${JSON.stringify(expected)}`;
                        throw new HarnessError(`"${step.name}" ran other tests than for the unchanged code: ${counts}`);
                    }
                }
            }
        }
        return record;
    }

    /**
     * Runs steps as `check` does. Afterwards, whatever happened, it calls `restore`, stops every
     * program that is left, and compares the whole copy with its hashes.
     */
    async checkAndClean(steps, name, seconds, restore = () => {}) {
        const started = performance.now();
        let stopped = [];
        const record = await withCleanup(
            () => this.check(steps, name, seconds),
            async () => {
                restore();
                stopped = await stopStrays(this.#folders, this.#project.programs, this.#since);
                this.verifyCopy();
            },
        );
        const taken = rounded((performance.now() - started) / 1000);
        return { ...record, seconds: taken, ...(stopped.length > 0 ? { stopped } : {}) };
    }

    /** Makes one change, checks it, and puts the file back. */
    async score({ id, file, ...change }, name) {
        const free = freeSpace(this.#work);
        if (free < this.#project.spaceForOne) {
            throw new HarnessError(`the disk is almost full: ${(free / 2 ** 30).toFixed(1)} GB are free`);
        }
        const invalid = (message) => ({ id, file, result: "invalid", message, steps: [], seconds: 0 });
        if (this.hashes[file] === undefined) return invalid("the copy has no such file");
        const path = join(this.copy, file);
        const original = readFileSync(path);
        if (sha256(original) !== this.hashes[file]) throw new HarnessError(`${file} in the copy is not the original`);
        const changed = applyChange(original, change);
        if (changed.invalid) return invalid(changed.invalid);

        // If the tool itself ends before it has put the file back, the next run does it.
        writeFileSync(join(this.#work, "original.bin"), original, { flush: true });
        const changedAt = Date.now();
        this.#current = { id, file, changedAt };
        writeFileSync(path, changed.content);
        const steps = [...this.#project.firstSteps(file), ...this.#project.steps];
        const record = await this.checkAndClean(steps, name, this.#changeSeconds, () => {
            writeFileSync(path, original);
            this.#current = undefined;
        });
        // A survivor that the compiler never read says nothing about the tests.
        const unread =
            record.result === "survived" &&
            file.endsWith(".rs") &&
            !wasCompiled(this.target, this.copy, path, changedAt);
        return { id, file, ...record, ...(unread ? { notCompiled: true } : {}) };
    }
}

/** Notes what happened and when. */
const eventLog = (work) => (event, details) =>
    appendFileSync(
        join(work, "events.jsonl"),
        `${JSON.stringify({ time: new Date().toISOString(), event, ...details })}\n`,
    );

/**
 * Runs `action` with an event log, a clock and a lock, and notes how it ended. The clock counts from
 * `started`, so the work before it counts too.
 */
async function session(work, clockFile, minutes, started, event, action) {
    const note = eventLog(work);
    const unlock = lock(work);
    let clock;
    try {
        clock = new Clock(join(work, clockFile), minutes * 60, started);
        note(`${event} started`, { pid: process.pid, minutes, usedSeconds: rounded(clock.used) });
        const result = await action(clock, note);
        note(`${event} ended`, { usedSeconds: rounded(clock.used) });
        return result;
    } catch (error) {
        note(`${event} stopped`, { usedSeconds: rounded(clock?.used ?? 0), error: error.message });
        throw error;
    } finally {
        clock?.stop();
        unlock();
    }
}

/**
 * Makes the copy, runs every check on it, and then scores the control cases. Nothing can be scored
 * in this folder unless all of them give their expected result.
 *
 * @param {{ work: string, minutes: number, changeMinutes: number, interrupt?: AbortSignal,
 *     print?: (line: string) => void }} options
 */
export async function prepare(project, { work, minutes, changeMinutes, interrupt, print = () => {} }) {
    const started = now();
    const problem = workFolderProblem(work, project.root, project);
    if (problem) throw new Refused(`the work folder ${work} cannot be used: ${problem}`);
    mkdirSync(work, { recursive: true });
    const folder = realpathSync.native(work);
    return session(folder, "prepare-clock.jsonl", minutes, started, "prepare", async (clock, note) => {
        for (const name of ["copy", "target", "tmp", "logs", "controls"]) mkdirSync(join(folder, name));
        const before = version(project.root);
        const hashes = makeCopy(project.root, project.ignored, join(folder, "copy"));
        writeNew(join(folder, "copy.json"), json(hashes));
        print(`copied ${Object.keys(hashes).length} files in ${clock.used.toFixed(1)} s`);

        const options = { work: folder, clock, changeSeconds: changeMinutes * 60, interrupt, hashes, tests: {} };
        const bench = new Bench(project, options);
        const wrong = project.problems(bench.copy);
        if (wrong.length > 0) throw new Refused(`these checks are not the ones that CI runs:\n  ${wrong.join("\n  ")}`);
        const versions = project.versions(bench.copy, project.environment(bench));

        print("running every check on the unchanged code");
        const unchanged = await bench.checkAndClean(project.steps, "unchanged", Infinity);
        writeNew(join(folder, "unchanged.json"), json(unchanged));
        for (const { name, seconds } of unchanged.steps) print(`  ${seconds.toFixed(1).padStart(6)} s  ${name}`);
        if (unchanged.result !== "survived") {
            const why = [unchanged.step, unchanged.test, unchanged.message].filter(Boolean).join(": ");
            throw new HarnessError(`the unchanged code did not pass every check, so nothing can be scored. ${why}`);
        }
        for (const step of unchanged.steps) if (step.tests) bench.tests[step.name] = step.tests;

        const controls = [];
        for (const [index, { expect, ...control }] of project.controls.entries()) {
            const name = `${String(index + 1).padStart(3, "0")}-${control.id}`;
            const record = await bench.score(control, `control-${name}`);
            writeNew(join(folder, "controls", `${name}.json`), json({ ...record, expect }));
            print(`control ${control.id}: ${record.result} in ${record.seconds} s`);
            const same = Object.entries(expect).every(([field, value]) =>
                field === "message" ? record.message?.split("\n")[0] === value : record[field] === value,
            );
            if (!same) {
                const got = JSON.stringify({ result: record.result, test: record.test, message: record.message });
                throw new HarnessError(
                    `the control case ${control.id} should have given ${JSON.stringify(expect)}, but it gave ${got}`,
                );
            }
            controls.push({ id: control.id, result: record.result, seconds: record.seconds });
        }

        const prepared = {
            project: project.name,
            ...before,
            copy: hashOf(hashes),
            tool: toolHash(),
            versions,
            tests: bench.tests,
            controls,
            seconds: rounded(clock.used),
        };
        writeNew(join(folder, "prepared.json"), json(prepared));
        note("prepared", { seconds: prepared.seconds });
        return prepared;
    });
}

function readJson(path, what) {
    try {
        return JSON.parse(readFileSync(path, "utf8"));
    } catch (error) {
        throw new Refused(`${what} cannot be read: ${error.message}`);
    }
}

const resultName = (index, id) => `${String(index + 1).padStart(3, "0")}-${id}.json`;

/** A recorded result. One that is damaged is neither counted nor replaced. */
function readResult(work, index, change) {
    const path = join(work, "results", resultName(index, change.id));
    if (!existsSync(path)) return undefined;
    const record = readJson(path, `the result ${path}`);
    if (record.id !== change.id || record.file !== change.file || !RESULTS.includes(record.result)) {
        throw new Refused(`${path} is not a result of ${change.id}`);
    }
    return record;
}

/** Puts back the file that an interrupted run had changed. Any other difference is refused. */
function repair(bench, work, next) {
    const changed = differences(bench.hashes, hashFolder(bench.copy));
    if (changed.length === 0) return undefined;
    const saved = join(work, "original.bin");
    if (changed.length === 1 && changed[0] === next?.file && existsSync(saved)) {
        const original = readFileSync(saved);
        if (sha256(original) === bench.hashes[next.file]) {
            writeFileSync(join(bench.copy, next.file), original);
            bench.verifyCopy();
            return next.file;
        }
    }
    throw new Refused(`the copy is not the one that was prepared. Different: ${changed.slice(0, 20).join(", ")}`);
}

/**
 * Scores the changes in the list. If the folder already holds results of exactly the same run, it
 * goes on with the first change that has none.
 *
 * `skip` names changes that will have no score. The owner uses it for a change that gives a harness
 * error each time, so that the others can still be scored. Such a change is `not run`.
 *
 * @param {{ work: string, list: string, minutes: number, changeMinutes: number, skip?: string[],
 *     interrupt?: AbortSignal, print?: (line: string) => void }} options `list` is a file
 */
export async function run(project, options) {
    const started = now();
    const { work, list, minutes, changeMinutes, skip = [], interrupt, print = () => {} } = options;
    if (!existsSync(join(work, "prepared.json")))
        throw new Refused(`${work} was not prepared, or that did not succeed`);
    const folder = realpathSync.native(work);
    const prepared = readJson(join(folder, "prepared.json"), "prepared.json");
    const hashes = readJson(join(folder, "copy.json"), "copy.json");
    const bytes = readFileSync(list);
    const changes = readChanges(bytes, project.unsupported);
    const names = { copy: join(folder, "copy"), target: join(folder, "target"), tmp: join(folder, "tmp") };
    const settings = {
        minutes,
        changeMinutes,
        versions: project.versions(names.copy, project.environment(names)),
    };
    const identity = { list: sha256(bytes), copy: hashOf(hashes), tool: toolHash(), settings: hashOf(settings) };

    // Every reason to refuse comes before the first write, so a refused run changes no evidence.
    if (existsSync(join(folder, "SHA256SUMS"))) throw new Refused("this run is complete, and its results are final");
    const savedList = join(folder, "changes.json");
    if (existsSync(savedList) && sha256(readFileSync(savedList)) !== identity.list) {
        throw new Refused("this folder belongs to another run. Different: list");
    }
    const record = join(folder, "run.json");
    if (existsSync(record)) {
        const before = readJson(record, "run.json").identity;
        const other = Object.keys(identity).filter((key) => identity[key] !== before?.[key]);
        if (other.length > 0) throw new Refused(`this folder belongs to another run. Different: ${other.join(", ")}`);
    }
    const other = [
        ...(prepared.copy === identity.copy ? [] : ["copy"]),
        ...(prepared.tool === identity.tool ? [] : ["tool"]),
        ...(hashOf(prepared.versions) === hashOf(settings.versions) ? [] : ["programs"]),
    ];
    if (other.length > 0) throw new Refused(`different from the preparation: ${other.join(", ")}. Use a new folder`);
    const recorded = changes.map((change, index) => readResult(folder, index, change));
    for (const id of skip) {
        const index = changes.findIndex((change) => change.id === id);
        if (index === -1) throw new Refused(`the list has no change ${id}`);
        if (recorded[index]) throw new Refused(`${id} already has a result, which is never replaced`);
    }

    const totals = await session(folder, "run-clock.jsonl", minutes, started, "run", async (clock, note) => {
        mkdirSync(join(folder, "results"), { recursive: true });
        if (!existsSync(savedList)) writeNew(savedList, bytes);
        if (!existsSync(record)) writeNew(record, json({ identity, settings, changes: changes.length }));

        const options = { work: folder, clock, changeSeconds: changeMinutes * 60, interrupt, hashes };
        const bench = new Bench(project, { ...options, tests: prepared.tests });
        await bench.refuseStrays();
        const repaired = repair(bench, folder, changes[recorded.indexOf(undefined)]);
        if (repaired) note("put back a file that an interrupted run had changed", { file: repaired });

        let timeIsUp = false;
        for (const [index, change] of changes.entries()) {
            const shown = `${String(index + 1).padStart(String(changes.length).length)}/${changes.length} ${change.id}`;
            if (recorded[index]) {
                print(`${shown}: ${recorded[index].result}, recorded before`);
                continue;
            }
            let result;
            if (skip.includes(change.id)) {
                const message = "skipped with --skip, so it was not checked";
                result = {
                    id: change.id,
                    file: change.file,
                    result: "not run",
                    skipped: true,
                    message,
                    steps: [],
                    seconds: 0,
                };
                note("skipped", { id: change.id });
            } else if (timeIsUp || clock.left <= 0) {
                const message = "the time for the whole run was up before it started";
                result = { id: change.id, file: change.file, result: "not run", message, steps: [], seconds: 0 };
            } else {
                result = await bench.score(change, resultName(index, change.id).replace(/\.json$/, ""));
            }
            timeIsUp ||= result.result === "not run" && !result.skipped;
            writeNew(join(folder, "results", resultName(index, change.id)), json(result));
            const where = result.step ? ` by "${result.step}"${result.test ? `: ${result.test}` : ""}` : "";
            print(`${shown}: ${result.result}${where}, ${result.seconds} s`);
        }
        const counted = { ...countResults(folder), usedSeconds: rounded(clock.used), limitSeconds: minutes * 60 };
        if (!existsSync(join(folder, "totals.json"))) writeNew(join(folder, "totals.json"), json(counted));
        return counted;
    });
    // Last of all, so that it covers the events and the clock too. After this, nothing is written.
    const evidence = Object.entries(hashEvidence(folder)).map(([path, hash]) => `${hash} *${path}\n`);
    writeNew(join(folder, "SHA256SUMS"), evidence.join(""));
    return totals;
}

/** The hashes of everything that shows how the results came about. The copy has its own. */
function hashEvidence(work) {
    const found = {};
    for (const entry of readdirSync(work, { withFileTypes: true })) {
        if (entry.isFile() && entry.name !== "original.bin" && entry.name !== "SHA256SUMS") {
            found[entry.name] = sha256(readFileSync(join(work, entry.name)));
        }
        if (entry.isDirectory() && ["controls", "logs", "results"].includes(entry.name)) {
            for (const [path, hash] of Object.entries(hashFolder(join(work, entry.name)))) {
                found[`${entry.name}/${path}`] = hash;
            }
        }
    }
    return found;
}

/** The files that are not the same as when the run was completed, or undefined before that. */
export function changedEvidence(work) {
    if (!existsSync(join(work, "SHA256SUMS"))) return undefined;
    const lines = readFileSync(join(work, "SHA256SUMS"), "utf8").trim().split("\n");
    return differences(
        Object.fromEntries(lines.map((line) => [line.slice(66), line.slice(0, 64)])),
        hashEvidence(work),
    );
}

/**
 * Counts the results again, only from the list and the files in results/, never from a saved total.
 *
 * @returns {{ changes: number, totals: Record<string, number>, onlyLint: string[], notCompiled: string[],
 *     skipped: string[], missing: string[], ids: Record<string, string[]>, seconds: number }}
 */
export function countResults(work) {
    const changes = readChanges(readFileSync(join(work, "changes.json")), () => undefined);
    const results = changes.map((change, index) => readResult(work, index, change));
    const expected = new Set(changes.map(({ id }, index) => resultName(index, id)));
    const extra = readdirSync(join(work, "results")).filter((name) => !expected.has(name));
    if (extra.length > 0) throw new Refused(`results/ has files that belong to no change: ${extra.join(", ")}`);
    const ids = Object.fromEntries(
        RESULTS.map((name) => [name, changes.filter((_, i) => results[i]?.result === name).map(({ id }) => id)]),
    );
    return {
        changes: changes.length,
        totals: Object.fromEntries(RESULTS.map((name) => [name, ids[name].length])),
        ids,
        onlyLint: changes.filter((_, i) => results[i]?.onlyLint).map(({ id }) => id),
        notCompiled: changes.filter((_, i) => results[i]?.notCompiled).map(({ id }) => id),
        skipped: changes.filter((_, i) => results[i]?.skipped).map(({ id }) => id),
        missing: changes.filter((_, i) => !results[i]).map(({ id }) => id),
        seconds: rounded(results.reduce((sum, result) => sum + (result?.seconds ?? 0), 0)),
    };
}
