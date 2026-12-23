# The weekend checks

An **expected result** is an answer that was worked out by hand, such as "line 12 calls this function". The tests compare the engine with these answers. But if a test forgets to compare one of them, that answer could be wrong, and nobody would notice. CodeAtlas could then give its users a wrong answer.

These checks look for that problem ([ADR-0017](../../docs/adr/0017-independent-verification-and-critical-review.md), decision 1.7). They change **every expected result, one at a time,** in a copy of the code. After each change, they record which checks noticed it. A change that no check notices is called a **survivor**: nothing compares that value.

> **These checks have never been run.** Only the tool's own tests have been run, and they use small made-up projects. Nobody has measured whether everything fits into the time limit. Nobody has reviewed this code independently. The same is true for the code of the scoring tool, which this tool uses (see "Limits").

## How to start them

**Only the owner may start them,** normally on a Saturday or Sunday ([ADR-0017](../../docs/adr/0017-independent-verification-and-critical-review.md), decision 1.8). Starting them on another day needs the owner's confirmation. AI assistants must never start them.

1. These files must be on `main`, because GitHub starts a workflow by hand only if its file is on the default branch.
2. On GitHub, open **Actions > Weekend checks > Run workflow**. Choose the branch to check. The report shows which commit was checked, so make sure that it is the one you meant.
3. **If the run is not finished after 1 hour, select Cancel workflow.** See "The time limit".
4. Open the finished run and read the report under **Summary**. If the job `count` is red, look at the report. **Red or green is never a verification outcome.** It only says whether there is something to look at.
5. **Within 90 days, download all the files at the bottom of that page.** GitHub deletes them after that. Keep them as evidence, and check them for private data before anything goes into a public repository. Anyone who can read this public repository can also download them.

If you use an Actions policy to allow some events, it must also allow `workflow_dispatch` for `weekend-checks.yml`. This is the event for starting a workflow by hand. No other setting is needed.

### What stops anyone else from starting them

- The workflow has only one trigger: `workflow_dispatch`, for starting it by hand. It has no schedule, and no other event starts it. A test checks this.
- GitHub lets everyone with write access press the button. So the first job fails unless the account that started the run, or started it again, is the owner's. All other jobs need that job.
- The `check` command refuses any run that was not started by hand.
- A workflow with the right `actions: write` could start this one, but the first job should stop it, because GitHub's own token does not belong to the owner's account. This has not been tested on GitHub. A personal token of the owner's would get past it. A test checks that no other workflow has that right.

**This does not prove that a person started the run.** GitHub can't tell whether a person or a program used the owner's account, so never give an assistant that account or its tokens. Someone with write access could also change this workflow on another branch and start it there. None of these checks can tell whether it is a weekend, or whether the owner confirmed the run. An environment with required reviewers would add one more click, but the same two problems would remain.

## Which values are expected results

| Files                                                                                        | What the values say                                                                                                                                                       |
| -------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Golden files:** `tests/fixtures/<name>/expected.json`                                      | Every file, symbol, relationship, unresolved reference and TypeScript error in a fixture, its ignored folders, and the packages it uses                                   |
| **Port scenarios:** `contracts/fixtures/ports/{snapshot-store,graph-reader}/*.json`          | Only the `expect` part of each step. It says what saving, reading or searching must give. Everything else is input. The owner decided on 1 December 2026 that these count |
| **Symbol cases:** `crates/adapters/codeatlas-parser-treesitter/tests/symbols/*.symbols.json` | The symbols that the parser must find in a small file                                                                                                                     |
| **Parser cases:** `crates/adapters/codeatlas-parser-treesitter/tests/cases/*.expected.json`  | The syntax errors that the parser must find in a small file                                                                                                               |

**These are not changed:**

- Five settings in a golden file: `$schema`, `fixture`, `revision`, `root` and `typescriptProjects`. They say how to use the file, not what an analysis must find.
- A scenario's input and starting data (`seeds/`), and the schemas.
- The contract examples (`contracts/fixtures/examples`). They are valid or invalid data, and don't contain expected answers.
- Expected values in Rust code, such as the list of known differences in `fallback.rs`. These are part of the tests themselves. Changing one would mean building the tests again each time.

**If the tool finds something it does not know, it refuses to run.** That could be a new field, a new value in a short list such as the kinds of symbols, or a new file that looks like expected results. This way, nothing new is left out by accident. A test also goes through every value in the repository's own files, and fails if one is never changed.

### How a value is changed

To see how many changes there are, without running any checks, use:

```sh
node scripts/weekend-checks/weekend.mjs list
```

- **Every entry** in a list is removed once. If a list is empty, a made-up entry is added, because an empty list is also an expected result: it says that there is nothing.
- **Every value** in an entry is also changed. The new value is wrong, but looks like a real mistake: another listed file, the line above, or another kind. Some get a name that doesn't exist.
- **A missing field can mean something too.** Without `typeOnly`, for example, a relationship is not type-only. So `typeOnly` and `parent` are also added where they are missing, and removed where they exist.

**The new value must never break the compiler check.** If a line number is after the end of its file, for example, that check crashes before it can name a case. This tells us nothing, and it would stop the whole run. This was tested with the real script on a small made-up fixture. A missing line, a file that is not listed, and the wrong kind of relationship each crashed it. None of the 281 changes that the tool makes to that fixture did. **The real golden files have not been tried.** If a file is moved to another path and no other file has its line, the entry moves to that file's last line. Then two values change at once.

## Who checks what

| Files          | Engine tests                        | Other Rust tests                                              | Compiler check               |
| -------------- | ----------------------------------- | ------------------------------------------------------------- | ---------------------------- |
| Golden files   | Yes                                 | `source_fixtures`: does each entry point to real source text? | `npm run check:fixtures`     |
| Port scenarios | `sqlite_ports`: SQLite directly; `query_graph`: through QueryGraph, in memory, on disk and with reopened queries | `port_behaviour`: the test reference store | None |
| Symbol cases   | Yes                                 | None                                                          | `npm run check:symbol-cases` |
| Parser cases   | Yes                                 | None                                                          | `npm run check:parser-cases` |

- **Engine tests** compare expected results with the engine's behavior. For golden files, they are six Rust test programs: the scanner's `fixtures`, `symbols`, `fallback`, `semantics`, `graph`, and the CLI's `analyze` integration tests. They stop at the first one that fails, and the quickest comes first. For port scenarios, `sqlite_ports` checks the real SQLite adapter first, followed by `query_graph`, which checks the application use case over that adapter. Both are scheduled in the engine check; it stops at its first failure. `port_behaviour` remains in the separate other-Rust-tests check, so an engine failure cannot prevent the reference-store check from being tried.
- **All checks of a kind always run.** If one of them stopped the others, we would not know whether they compare the value too. For example, `source_fixtures` notices many changes without running the engine. That says nothing about whether the engine's answer is compared.
- **A survivor is a change that no check noticed.** Some checks don't compare every value. For example, the compiler check doesn't compare a file's `language`. So the report also says which checks noticed the changes.

The tool builds the same test programs as CI, and starts them directly. Each one reads the changed file when it starts, so nothing has to be built again. It takes its commands from the scoring tool, and **refuses to run if they are different from the ones in `ci.yml`, or if the Node version is different.**

## What each result means

| Result        | Meaning                                                                                                                                                                                                  |
| ------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `caught`      | At least one check failed and named the test or case. The result keeps its name and message, and `logs/` has everything it wrote. **Read some of the messages:** they should be about the changed value. |
| `survived`    | Every check passed. Look at each one. The author never decides that it doesn't matter.                                                                                                                   |
| `timeout`     | No check noticed the change, and one took longer than 120 seconds. This is not a catch.                                                                                                                  |
| `not checked` | The time was up, or the part stopped before it finished this change. **It never counts as passed.** Nothing from a half-finished check counts.                                                           |

The report shows the same results for each check. Because of this, a change can be `caught` even though one of its checks took too long.

**A harness error is a problem with the tool or the computer. It is never a result.** It stops its part, and GitHub then stops the other parts. Each stopped part also reports a harness error ("interrupted"), or that it did not end normally, so look for the part with the first cause. Every change without a result is `not checked`. Harness errors are:

- a program that can't start, a crash, a stack overflow, or any failure that doesn't name a test or case;
- a full disk or too little memory, also in the message of a failing test;
- a failing test whose message says that the analyzer couldn't start or stopped, or that shows another error from the operating system. An expected result can't cause these. Only a missing file or folder is allowed;
- a test program that runs a different number of tests than on the unchanged data;
- anything else that changes in the copy, or a program that can't be stopped, writes too much or is interrupted.

## How it works

1. **The job `start`** checks the account, and sets the time after which no new change may start.
2. **12 jobs (`change`)** run at the same time, each on its own computer. Each one is called a **part**. Neighbouring changes are in different parts, so if the time is up, every part still checks the start of the list. The golden files come first. Each part:
   1. copies the files, saves the hash of each one, and lists all the changes. It never changes the repository;
   2. builds the test programs. It doesn't use a build from an earlier run;
   3. **proves that the checks work.** Every check must pass on the unchanged data. Then every file with expected results is written again without changing its data, and every check must pass again. Otherwise, a check that only notices a different layout would look as if it caught every change. If anything fails here, nothing is checked;
   4. makes one change, runs its checks, and puts the file back. It stops every program that is still running, and compares the whole copy with its hashes. Then it saves the result to the disk before starting the next change;
   5. saves `SHA256SUMS`, with the hash of every other evidence file, and uploads everything.
3. **The job `count`** counts again from the list and the single results. It never uses an earlier total. It refuses changed files, results that don't match their checks, results from another part, and parts that checked other code or used other programs. If a part is missing or was stopped, all its remaining changes are `not checked`. The job then writes the report.

`identity.json` says exactly what was checked: the commit, the number of uncommitted files, the hash of the copy, the hash of the tool and the scoring tool, and the versions of the programs. It is the same in every part, except for the part's number. You can also count the results yourself. Give `--parts-in` a folder that contains one folder for each part, and use a new folder for `--out`:

```sh
node scripts/weekend-checks/weekend.mjs count --parts-in <folder> --out <new folder>
```

### The time limit

The limit for the **whole run** is 1 hour, including preparation. Work that runs at the same time counts once.

| What                                                                   | Limit      |
| ---------------------------------------------------------------------- | ---------- |
| The job `start`                                                        | 2 minutes  |
| No new change starts later than this after `start` sets the time       | 45 minutes |
| Each part. This leaves time to stop a change and to upload the results | 50 minutes |
| The job `count`                                                        | 5 minutes  |

The limits of the jobs add up to 57 minutes. **But GitHub has no limit for a whole run, and time spent waiting for a computer is not included.** A part that gets its computer after the 45 minutes stops at once. Even so, jobs that have to wait can make the run longer than an hour. If that happens, cancel the run.

**After you cancel a run,** GitHub still lets the parts save what they have and tries to run `count`, but it ends everything after 5 minutes. If the report is missing, download the files of the parts and count them yourself, as described above.

**Nobody knows yet whether all the changes fit.** With 12 parts, each one checks about 383 of the 4,590 changes. On the owner's computer, the compiler check of the golden files took about 4 seconds on unchanged data during the scoring tool's trial. Starting a change, the other checks and GitHub's slower computers add more. This is not a measurement of the weekend checks. The first run will show how many changes are left. To use another number of parts, change both the list and `PARTS` in the workflow. A test checks that they match. GitHub's free plan runs at most 20 jobs at once.

## Limits

- **It uses the scoring tool's code** (`scripts/verification`) without changing it. It uses that code to copy and hash files, start and stop programs, decide what the end of a program means, and know CI's commands. **So one bug there could affect both tools,** and nobody has reviewed that code independently yet. This tool must not be trusted more than the scoring tool.
- A change to the scoring tool can also change this one. If `ci.yml` gets a new command, the scoring tool refuses to run until it knows that command, and this tool does too.
- **A test that fails at random looks like a catch.** Every check must pass twice on data that says the same, but that does not rule this out. Read the messages.
- The tool knows the messages for many problems with a computer, but not for all of them. An unknown problem that makes a test fail by name would look like a catch. Most of the known messages were tested only as made-up text, not with a really full disk or too little memory.
- **Each value is changed only once, in one way.** A check that notices this change could still miss a different one. A range like `3:13-3:20` counts as one value. The result shows that the value is compared, **not that it is right.**
- **The port-scenario readers include the test reference store and the SQLite adapter.** `project.mjs` registers LOC-01's `sqlite_ports` under engine tests and keeps `port_behaviour` under other Rust tests. They are separate checks, so a reference-store failure cannot stop the SQLite check from being tried. The SQLite reader runs every unchanged scenario against an in-memory database and a disk database, then reopens the disk database and checks that it can be listed. Registration does not prove that every changed expectation will be caught. LOC-01's accepted comparison-coverage deferrals remain open until their required milestone coverage. The safety test still fails if a Rust test that reads expected results is missing from the registry; discovery finds only tests that use one of the known names.
- In a scenario's search results, some changed values and every made-up entry break the schema. The schema test can then notice them even if the store's test does not. `failed` in the result lists all the tests that failed in that program.
- The weekend checks run only on Linux. CI also runs the same tests on Windows and macOS.
- Stopping a program and checking the copy can take a few seconds after the time is up. Copying the files is not cut off.
- Anyone who can change a part's files before `SHA256SUMS` is saved, or who changes them and their hashes, can change the results. GitHub also checks that an uploaded file is the same when it is downloaded.
- A clean result does not prove that the tests or the expected results are right. The tool never decides a verification outcome.

## Its own tests

```sh
node --test scripts/weekend-checks/weekend.test.mjs
```

They need Git, the pinned Rust and Node versions, and no network. **They never run the weekend checks.** They use small made-up projects, with Node scripts that can fail, hang, crash or leave programs behind, and one small real Rust project. The other tests only read the files in this repository. On 1 December 2026, all 49 passed on Windows with Node 26.13.1, in about 2.5 minutes. The 15 December PR #23 Linux run passed 48 tests and exposed the missing `sqlite_ports` registration. After registering it as a separate engine check, the local Windows suite passes 49/49; the corrected Linux PR rerun is still pending.

Important parts were also broken on purpose in throwaway copies, on Windows only. Of the 101 breaks, 94 were noticed as planned in the first run. The other 7 needed work:

- Two showed gaps in the tests, which now notice them.
- One broke code that was not needed. That code was simplified, and another break took this one's place.
- Four were mistakes in the breaks themselves. Two expected the wrong message, one changed nothing, and one stopped the whole test file from loading.

After that, all 7 were noticed. So were the 48 others that were repeated, but the remaining 46 were not repeated after the last changes to the tests. Those changes also fixed a mistake in the tests: one test kept the process busy for 21.6 seconds, so a limit of 20 seconds in another test was reached, although its program had ended long before. The tool itself runs one program at a time and does nothing else while it waits.

In CI, the workflow `weekend-checks-tests.yml` runs them on Linux. They are **not** in `ci.yml`. The scoring tool refuses to run if `ci.yml` has a command that it doesn't know. Adding that command would change its code, so its trial and review would be out of date. **So this check is not required: a pull request can be merged even when these tests fail.** To change this:

1. After the workflow has run once, the owner opens **Settings > Rules > Rulesets**, and adds `weekend-checks-tests` (source: GitHub Actions) to the required checks in `protect-development` and `protect-main`.
2. After that, add it to `checks` for both branches in `.github/critical-review/rules.json`, merge that change, and move `main` forward.

Until the owner decides, read the result of this check on each pull request that changes one of these tools, the expected results or their tests.

## The files

| File                   | What it does                                                                            |
| ---------------------- | --------------------------------------------------------------------------------------- |
| `expected-results.mjs` | Finds the expected results, lists the changes, and makes one change                     |
| `project.mjs`          | Says which checks read which files                                                      |
| `runner.mjs`           | Checks one part: the copy, the proof that the checks work, each change and its evidence |
| `totals.mjs`           | Counts the results again and writes the report                                          |
| `weekend.mjs`          | The commands `list`, `check` and `count`                                                |
| `weekend.test.mjs`     | The tool's own tests                                                                    |
