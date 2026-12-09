// Observe the synchronous child-process APIs used by the unchanged gate suite.
// Diagnostic instrumentation, not protection against malicious code.
import childProcess from "node:child_process";
import { appendFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";

const destination = process.env.GATE_REPLACEMENT_OBSERVER;
if (!destination) throw new Error("Missing gate replacement process observer destination");
function observe(result, error) {
    const output = String(result?.stderr ?? error?.stderr ?? "");
    if (
        result?.error ||
        typeof error?.code === "string" ||
        result?.signal ||
        error?.signal ||
        /SyntaxError:|ERR_MODULE_NOT_FOUND|ERR_UNSUPPORTED_ESM_URL_SCHEME|ERR_UNKNOWN_FILE_EXTENSION/.test(output)
    ) {
        appendFileSync(
            destination,
            JSON.stringify({
                pid: process.pid,
                error: result?.error?.code ?? error?.code ?? null,
                signal: result?.signal ?? error?.signal ?? null,
                stderr: output.slice(0, 8192),
            }) + "\n",
        );
    }
}
const spawnSync = childProcess.spawnSync;
childProcess.spawnSync = function (...args) {
    const result = spawnSync.apply(this, args);
    observe(result);
    return result;
};
for (const name of ["execFileSync", "execSync"]) {
    const original = childProcess[name];
    childProcess[name] = function (...args) {
        try {
            return original.apply(this, args);
        } catch (error) {
            observe(null, error);
            throw error;
        }
    };
}
syncBuiltinESMExports();
