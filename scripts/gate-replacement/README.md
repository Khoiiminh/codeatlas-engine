# Gate replacement checker

This focused Node tool checks literal changes to `gate.mjs` against its unchanged
`gate.test.mjs`. It uses built-in Node modules and a structured test reporter.
It does not use or change the Rust/TypeScript scoring tool.

Implementation status: In Review. Unit tests are author development evidence.
No timed trial, historical 43-change run or independent review has run on this tool.
Using it for those activities requires separate owner approval of scope, roles,
hard limit and start. A weekday verification run also needs a confirmed exception.

## Ordinary unit tests

Use the Node version in `.node-version`. From the Engine repository in PowerShell:

```powershell
$taskTemp = 'D:\CodeAtlas\verification-work\gate-checker-unit-temp'
New-Item -ItemType Directory -Force -Path $taskTemp | Out-Null
$env:TEMP = $taskTemp
$env:TMP = $taskTemp
$env:TMPDIR = $taskTemp
node --test scripts/gate-replacement/checker.test.mjs
```

The tests create only synthetic gate changes. Their folders and evidence remain
on D: for inspection. They do not load the historical change list.

## Input for a separately approved run

After approval, create a JSON configuration outside the public repository:

```json
{
  "source": "D:/CodeAtlas/codeatlas-engine/.github/critical-review",
  "changesFile": "D:/CodeAtlas/verification-work/approved-gate-run/changes.json",
  "output": "D:/CodeAtlas/verification-work/approved-gate-run/attempt-1",
  "timeoutMs": 60000,
  "limitMs": 900000
}
```

These limits are examples, not measured or approved limits. The output parent
must already exist. The output folder itself must be new. All supplied paths
must be absolute D: paths. Source and output parents are checked after resolving
directory links. Set task-local `TEMP`, `TMP` and `TMPDIR` on D: as above before
starting the CLI (command-line interface):

```powershell
node scripts/gate-replacement/checker.mjs D:/CodeAtlas/verification-work/approved-gate-run/config.json
```

Changes are a nonempty JSON array of `{ "id", "find", "replace" }` objects.
IDs must be unique. `find` must be nonempty, and replacement must change it.
The checker applies a change only when the literal text occurs exactly once.
Zero or multiple matches produce `not-applied`, never `caught` or `invalid`.
There is no automatic adaptation of historical changes to newer code.

## What the records mean

- `caught`: the same complete test inventory as the passing baseline ran, and
  one or more named tests failed with Node's assertion error. Every other test
  passed. The report lists the full failing names; raw events preserve errors.
- `survived`: all baseline tests passed after the change. This is a test gap or
  an unresolved lead, not a judgment that the change is harmless.
- `not-applied`: the exact historical text did not match once. A separate decision
  is needed; this is not evidence that tests catch the historical change.
- `harness-error`: the tool cannot establish a valid test result. This includes
  start failure, syntax/import/runtime error, timeout, output limit, missing tests,
  skipped/cancelled tests, malformed events and restoration mismatch. It stops
  further changes. A named failure alone never overrides these problems.
- `not-run`: no attempt was made, including all remaining changes after a stop.

The checker copies only `gate.mjs`, `gate.test.mjs` and `rules.json`, records
their SHA-256 hashes (file fingerprints), and proves that the baseline passes.
Each change starts from those bytes. A `finally` block restores the original
gate even after a test error, then compares all three hashes. Test/rules
tampering stops the run. Source files are read only and checked again at the end.
The manifest records Node, tool, reporter and input hashes. Input, exact attempts,
standard output, standard error, process metadata and every result are retained.
Existing output folders are never reused, and the checker deletes no files.
The unchanged gate tests perform their own normal fixture cleanup under D:.

`process-observer.mjs` also records faults from the synchronous child-process
APIs used by the gate tests. A child that cannot start, receives a signal, or
reports a recognized loader/syntax error stops scoring even when a test wraps
that failure in a named assertion. Its hash and raw diagnostics are retained.

## Limits and review needs

- This is a process/work-folder boundary, not a security sandbox. Run only trusted,
  reviewed gate changes. A malicious change can forge test events, alter files,
  access the network or start other processes. No real GitHub credentials are
  passed in the child environment; the gate tests use synthetic credentials.
- The parser deliberately supports the pinned Node version and this flat gate
  suite. Nested suites, duplicate names or changed event formats stop the run.
  Process observation covers the synchronous APIs used by this suite; future
  asynchronous child APIs require additional observation before scoring them.
  Arbitrary exceptions in tests are conservative harness errors, even if a human
  could later identify a meaningful gate failure. A judge must decide disputes.
- Each process has a timeout and an 8 MiB combined output limit. Overall time
  includes in-tool setup. On timeout/output overflow, the tool requests tree
  termination (`taskkill /T /F` on Windows), allows up to three seconds for close,
  and marks unconfirmed cleanup as an error. Cleanup and writing evidence can
  extend beyond the execution budget; the approved outer run must reserve time
  for this and stop the tool early enough. There is no crash/power-loss recovery.
- Historical evidence stays private and unchanged. Never stage a whole evidence
  folder. `author-gate-unlisted.json` and other untracked history are not tool
  fixtures or public deliverables. A public report needs a separate privacy check.
- This tool supplies deterministic evidence, not an independent model review,
  a recount, a validity judgment, a policy outcome or permission to merge.

Proposed later sequence: approve a 15-minute synthetic timed trial with sealed
predictions, including the failure controls; then, if it meets its limit, approve
a separate 30-minute 43-change run on an exact candidate with input/source hashes
sealed first. Include an eligible fresh-model recount and transcript audit in the
run scope, or explicitly leave the run Inconclusive pending them. These are
proposals only; the checker has no measured historical throughput yet.
