// Starts the checks' programs, and stops them together with everything they started.
//
// Each program runs from a thread of its own (program-thread.mjs), which writes its output into
// files. A program that is left running and keeps the output open doesn't make the tool wait.

import { execFile, spawnSync } from "node:child_process";
import { closeSync, openSync } from "node:fs";
import { basename, join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { Worker } from "node:worker_threads";
import { HarnessError } from "./changes.mjs";

export const WINDOWS = process.platform === "win32";

/** A program that writes more than this is stopped. Its files never get bigger than this. */
const MAX_OUTPUT = 64 * 2 ** 20;

/** How long stopped programs may take to disappear. */
export const STOP_SECONDS = 15;

/**
 * Windows' own folder. Windows ignores the case of variable names, and so does `process.env`, but
 * not its copy in a worker thread, where the name can be SYSTEMROOT.
 */
const SYSTEM_ROOT = Object.entries(process.env).find(([name]) => name.toUpperCase() === "SYSTEMROOT")?.[1];

function windowsTool(name, args) {
    if (!SYSTEM_ROOT) throw new HarnessError(`${name} cannot be found, because SystemRoot is not set`);
    const result = spawnSync(join(SYSTEM_ROOT, "System32", name), args, {
        encoding: "utf8",
        maxBuffer: 2 ** 26,
        timeout: 60_000,
        windowsHide: true,
    });
    if (result.error) throw new HarnessError(`${name} did not run: ${result.error.message}`);
    return result;
}

/** Stops a program and everything it started. On Linux and macOS, `pid` must lead its group. */
export function killTree(pid) {
    if (WINDOWS) {
        // It also fails if the program has just ended, so the caller checks that it is gone.
        windowsTool("taskkill.exe", ["/PID", String(pid), "/T", "/F"]);
        return;
    }
    try {
        process.kill(-pid, "SIGKILL");
    } catch (error) {
        if (error.code !== "ESRCH") throw new HarnessError(`cannot stop process group ${pid}: ${error.message}`);
    }
}

/**
 * How a program ended, once its output is in. Output past the limit that arrived after a normal end
 * must not look like a normal end. But if the time was up, or the user interrupted, that stays the
 * reason, because it is the one that matters for the result.
 */
export function finalEnd(result, tooMuch) {
    return tooMuch && result.end === "exit" ? { end: "too much output" } : result;
}

/**
 * Runs one program until it ends, or stops it and everything it started.
 *
 * @param {{ program: string, args: string[], cwd: string, env: Record<string, string>,
 *     seconds: number, stdout: string, stderr: string, interrupt?: AbortSignal,
 *     maxOutput?: number }} options `stdout` and `stderr` are new files for its output
 * @returns {Promise<{ end: "exit", code: number | null, signal: string | null } |
 *     { end: "time is up" | "too much output" | "interrupted" }>}
 */
export async function runProgram(options) {
    const { program, args, cwd, env, seconds, interrupt, maxOutput = MAX_OUTPUT } = options;
    const output = [openSync(options.stdout, "wx"), openSync(options.stderr, "wx")];
    let onInterrupt;
    try {
        const thread = new Worker(new URL("./program-thread.mjs", import.meta.url), {
            workerData: { program, args, cwd, env, seconds, output, maxOutput },
        });
        const answer = new Promise((resolve, reject) => {
            thread.once("message", resolve);
            const failed = (error) => new HarnessError(`the thread that runs ${program} failed: ${error.message}`);
            thread.once("error", (error) => reject(failed(error)));
            thread.once("exit", () =>
                reject(new HarnessError(`the thread that runs ${program} ended without a result`)),
            );
        });
        onInterrupt = () => thread.postMessage("interrupt");
        if (interrupt?.aborted) onInterrupt();
        interrupt?.addEventListener("abort", onInterrupt);
        try {
            const { result, error } = await answer;
            if (error) throw new HarnessError(error);
            return result;
        } finally {
            // The thread answers only after its last write. It doesn't always end by itself, so it is
            // stopped, and only then are the files closed.
            await thread.terminate();
        }
    } finally {
        interrupt?.removeEventListener("abort", onInterrupt);
        output.forEach(closeSync);
    }
}

/**
 * Runs a program to its end, without blocking this thread. On a busy computer, the list of running
 * programs once took 60 s, and timers and interrupts of the tool had to wait for it.
 *
 * @returns {Promise<{ stdout: string, stderr: string }>}
 */
function runToEnd(program, args) {
    const options = { encoding: "utf8", maxBuffer: 2 ** 26, timeout: 60_000, windowsHide: true };
    return new Promise((resolve, reject) => {
        execFile(program, args, options, (error, stdout, stderr) => {
            if (!error) return resolve({ stdout, stderr });
            const how = error.killed ? "it was stopped after 60 s" : error.message;
            reject(new HarnessError(`cannot list the running programs: ${how}\n${stderr ?? ""}`.trim()));
        });
    });
}

/** Seconds from the time that `ps` gives as "[[days-]hours:]minutes:seconds". */
export function elapsedSeconds(text) {
    const [, days = "0", rest] = /^(?:(\d+)-)?([\d:]+)$/.exec(text.trim()) ?? [];
    if (rest === undefined) return undefined;
    const parts = rest.split(":").map(Number).reverse();
    const [seconds = 0, minutes = 0, hours = 0] = parts;
    return Number(days) * 86400 + hours * 3600 + minutes * 60 + seconds;
}

/**
 * @returns {Promise<{ pid: number, name: string, path: string, command: string, started: number }[]>}
 *     `started` is in milliseconds since 1970, or 0 if it isn't known
 */
async function listProcesses() {
    if (WINDOWS) {
        if (!SYSTEM_ROOT) throw new HarnessError("PowerShell cannot be found, because SystemRoot is not set");
        const started =
            "@{ Name = 'Started'; Expression = { if ($_.CreationDate) " +
            "{ ([DateTimeOffset]$_.CreationDate).ToUnixTimeMilliseconds() } else { 0 } } }";
        const script =
            "$ErrorActionPreference = 'Stop'; [Console]::OutputEncoding = [Text.Encoding]::UTF8; " +
            `Get-CimInstance Win32_Process | Select-Object ProcessId, Name, ExecutablePath, CommandLine, ${started} | ` +
            "ConvertTo-Json -Compress";
        const powershell = join(SYSTEM_ROOT, "System32", "WindowsPowerShell/v1.0/powershell.exe");
        const { stdout } = await runToEnd(powershell, ["-NoProfile", "-NonInteractive", "-Command", script]);
        return JSON.parse(stdout).map((found) => ({
            pid: found.ProcessId,
            name: (found.Name ?? "").replace(/\.exe$/i, ""),
            path: found.ExecutablePath ?? "",
            command: found.CommandLine ?? "",
            started: Number(found.Started) || 0,
        }));
    }
    const now = Date.now();
    const { stdout } = await runToEnd("ps", ["-A", "-ww", "-o", "pid=,etime=,command="]);
    return stdout.split("\n").flatMap((line) => {
        const [, pid, elapsed, command] = /^\s*(\d+)\s+(\S+)\s+(.*)$/.exec(line) ?? [];
        if (!pid) return [];
        const seconds = elapsedSeconds(elapsed);
        const started = seconds === undefined ? 0 : now - seconds * 1000;
        return [{ pid: Number(pid), name: basename(command.split(" ")[0]), path: command, command, started }];
    });
}

/**
 * The running programs that belong to the checks: programs that were built in one of `folders`,
 * and programs named in `names` whose command line mentions one of them. Anything else that
 * happens to use these folders, such as an editor, is left alone.
 *
 * @param {string[]} folders real paths that only this tool uses
 * @param {string[]} names without ".exe"
 */
export async function findStrays(folders, names) {
    const plain = (path) => (WINDOWS ? path.replaceAll("\\", "/").toLowerCase() : path);
    const inside = folders.map((folder) => `${plain(folder)}/`);
    return (await listProcesses()).filter(({ pid, name, path, command }) => {
        if (pid === process.pid) return false;
        const started = names.includes(name) && inside.some((folder) => plain(command).includes(folder));
        return started || inside.some((folder) => plain(path).startsWith(folder));
    });
}

/**
 * Stops the programs that a check left running, for example because the program that started them
 * crashed. They could slow the next check down, or keep its files open. Only programs that started
 * after `since` are stopped. One that is older, such as a person's own, can't come from this run,
 * because a run refuses to start while programs that use its folders are running.
 *
 * @param {number} [since] milliseconds since 1970. Without it, every stray is stopped, as the
 *     weekend checks need
 * @returns {Promise<string[]>} what was stopped
 */
export async function stopStrays(folders, names, since = 0) {
    const stopped = new Map();
    // A start time can be up to a second early: `ps` gives whole seconds.
    const ours = ({ started }) => started === 0 || started >= since - 2000;
    for (let tries = 0; ; tries++) {
        const strays = (await findStrays(folders, names)).filter(ours);
        if (strays.length === 0) return [...stopped.values()];
        const list = strays.map(({ pid, command, path }) => `${pid} ${command || path}`).join("\n  ");
        if (tries === 5) throw new HarnessError(`these programs could not be stopped:\n  ${list}`);
        for (const { pid, command, path } of strays) {
            stopped.set(pid, `${pid} ${command || path}`);
            if (WINDOWS) {
                killTree(pid);
            } else {
                try {
                    process.kill(pid, "SIGKILL");
                } catch (error) {
                    if (error.code !== "ESRCH") throw new HarnessError(`cannot stop ${pid}: ${error.message}`);
                }
            }
        }
        await sleep(200);
    }
}
