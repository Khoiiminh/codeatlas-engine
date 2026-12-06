// Runs one program for runProgram in programs.mjs, on a thread of its own.
//
// The program's output passes through pipes, and this thread writes it into the files. So no file
// can grow past the limit, and the limits are kept even while the tool's main thread is busy with
// long synchronous work, which would delay its timers.

import { spawn } from "node:child_process";
import { writeSync } from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";
import { parentPort, workerData } from "node:worker_threads";
import { finalEnd, killTree, STOP_SECONDS, WINDOWS } from "./programs.mjs";

/**
 * How long the rest of the output may take to arrive after the program has ended. Normally it is
 * already in the pipes, and arrives at once. Only a program that it started, and that still runs,
 * can keep the pipes open for longer. That one is stopped later, with the other leftover programs.
 */
const REST_OF_OUTPUT_MS = 1000;

const { program, args, cwd, env, seconds, output, maxOutput } = workerData;

function writeAll(file, bytes) {
    for (let done = 0; done < bytes.length;) done += writeSync(file, bytes, done);
}

let stop;
const stopped = new Promise((resolve) => (stop = resolve));
const timer = setTimeout(() => stop({ end: "time is up" }), Math.max(0, seconds * 1000));
parentPort.on("message", (message) => message === "interrupt" && stop({ end: "interrupted" }));

const child = spawn(program, args, {
    cwd,
    env,
    stdio: ["ignore", "pipe", "pipe"],
    detached: !WINDOWS, // It leads a process group of its own, which can be stopped as a whole.
    windowsHide: true,
});
const ended = new Promise((resolve, reject) => {
    child.once("error", (error) => reject(new Error(`${program} did not start: ${error.message}`)));
    child.once("exit", (code, signal) => resolve({ end: "exit", code, signal }));
});
const written = [0, 0];
/** Output went past the limit, also if it arrived after the program had ended. */
let tooMuch = false;
/** The first error in writing the output. Then nothing more is written, and the program is stopped. */
let writeError;
const closed = [child.stdout, child.stderr].map((stream, index) => {
    if (!stream) return undefined;
    stream.on("data", (chunk) => {
        if (writeError) return;
        // Only what fits under the limit is written. The rest is dropped, and the program stopped.
        const room = Math.max(0, maxOutput - written[index]);
        if (chunk.length > room) {
            tooMuch = true;
            stop({ end: "too much output" });
        }
        const part = chunk.subarray(0, room);
        try {
            writeAll(output[index], part);
            written[index] += part.length;
        } catch (error) {
            writeError = error;
            stop({ end: "the output could not be written" });
        }
    });
    return new Promise((resolve) => stream.once("close", resolve));
});

try {
    const result = await Promise.race([ended, stopped]);
    if (result.end !== "exit") {
        killTree(child.pid);
        const gone = await Promise.race([ended.then(() => true), sleep(STOP_SECONDS * 1000, false, { ref: false })]);
        if (!gone) throw new Error(`${program} (process ${child.pid}) could not be stopped`);
    }
    await Promise.race([Promise.all(closed), sleep(REST_OF_OUTPUT_MS, undefined, { ref: false })]);
    if (writeError) throw new Error(`the output of ${program} could not be written: ${writeError.message}`);
    parentPort.postMessage({ result: finalEnd(result, tooMuch) });
} catch (error) {
    parentPort.postMessage({ error: error.message });
} finally {
    clearTimeout(timer);
    child.stdout?.destroy();
    child.stderr?.destroy();
    child.unref();
    parentPort.removeAllListeners("message");
}
