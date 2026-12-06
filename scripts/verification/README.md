# The scoring tool

This tool checks whether the tests notice **planted mistakes**. It makes one change at a time in its own copy of the code, runs the checks, and records whether one of them failed. It is used for independent verification ([ADR-0017](../../docs/adr/0017-independent-verification-and-critical-review.md)).

It supports only this repository: `.rs` files in the `src` folder of a crate, and `.ts` files in `src` or `scripts` of `packages/typescript-analyzer`. **It refuses everything else**, and scores nothing in that case.

## How to use it

You need Git, the pinned Rust and Node versions, `npm ci --ignore-scripts` in `packages/typescript-analyzer`, and **10 GB of free space** on a drive other than C:. Run these from the repository, without other heavy work on the computer:

```sh
# 1. Copies the code, builds it, runs every check on it, and scores the control cases.
node scripts/verification/score.mjs prepare --work <work folder> --minutes 10

# 2. Scores the changes. After an interruption or a harness error, the same command resumes the run.
node scripts/verification/score.mjs run --work <work folder> --list <list.json> --minutes 14

# 3. Counts the results again, only from the list and the raw results.
node scripts/verification/score.mjs totals --work <work folder>
```

- `--minutes` is the hard limit for the whole command, from its start. `--change-minutes` is the limit for each change, 3 minutes unless you set it. A resumed run must use the same limits, and its time counts on from the earlier one.
- **A run is final once the time is up.** The changes that were left get `not run`, and a run with every result is never resumed. Only a run that was interrupted, or stopped by a harness error, can go on.
- `--skip <id>,<id>` gives the named changes `not run`, marked as skipped, without checking them. It is only for a change that gives the same harness error each time, so that the others can still be scored. Only a change without a result can be skipped. Say in the report why you skipped it.
- **Start `prepare` while the planter works.** It takes about 6 minutes, and the 14 minutes for scoring start only when it is done (see the trial below).
- Use a new work folder for each run. The work folder must be new or empty, and outside every Git repository. Changed code needs a new `prepare`.
- The list is a JSON array of objects with `id`, `file` (from the repository's root, with `/`), `find` and `replace`. Other fields are ignored, so a sealed list can be used as it is. Every problem in it is reported at once.
- Exit code 0: every change has a result. 1: the time was up before that. 2: refused. 3: harness error.

## What each result means

| Result     | Meaning                                                                                                                                                                                                 |
| ---------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `caught`   | A test or check failed. The result names it and keeps its message. **Read the message:** it must show that the check noticed this mistake.                                                              |
| `survived` | Every check passed, and the same number of tests ran as for the unchanged code.                                                                                                                         |
| `timeout`  | The change reached its own limit. The result names the step.                                                                                                                                            |
| `invalid`  | The text does not occur exactly once, the replacement is the same text, the file is missing, or the result does not compile or type-check. This includes code that only Clippy builds, such as a bench. |
| `not run`  | The time for the whole run was up before the change was checked, or while it was, or the change was skipped with `--skip`.                                                                              |

Changes in `onlyLint` were caught only by a lint of Clippy, which looks at how code is written, not at what it does. Look at them as you would at survivors: a test may be missing.

Changes in `notCompiled` survived, but no dep-info file that the compiler wrote during the check lists the changed `.rs` file. So the compiler never read it, for example because no module includes it, and the survivor says nothing about the tests. Code that the compiler reads, but leaves out because of a `cfg` that is off on this computer, is not noticed.

Changes in `skipped` were not checked. `totals` lists them apart from the changes that the time limit left out.

A **harness error** is never a score. It stops the run, and the change has no result. Harness errors are:

- a program that cannot start, or that something else stopped, including Windows' `0xC0000142`, even if a test failed because of it;
- a full disk or too little memory, a file that another program had locked or to which access was denied (Windows' `os error 5`, `32` and `33`, and `EBUSY`), or a network port that was in use, also as text in a failing test's message. `EACCES` and `EPERM` are not in the list, because a test of the semantic analyzer uses `EACCES` as a made-up reason;
- a failure that names neither a failing test or case, nor an error in the code, such as a linker error or a crash. A stack overflow does name the test, or the thread it happened in, so it counts as caught;
- a compiler error about the build files or the compiler rather than the code, such as a damaged metadata file (E0786), a crate from another version of rustc (E0514), a part of the language defined twice, which means two copies of the standard library (E0152), or an unknown lint named on the command line (E0602). The list is in `verdicts.mjs`. It includes a crate that cannot be found (E0463), although a change could cause that with `extern crate`;
- Cargo reusing a build of other code, a check that runs other tests than before, or any change left in the copy. A package that Cargo compiles while a change is in the copy counts as built from that change if the change can be in it: the package holds the changed file, or its compiler read the file since the change (also through `include!` or `#[path]`, from the build's dep-info files), or it uses such a package through path dependencies, directly or not (from `cargo metadata --no-deps`). A change in a file outside every package, such as the TypeScript analyzer, counts only for the packages whose compiler read it, and their users. If a dep-info file shows a crate outside the workspace's packages reading it, every package counts. Any other package that Cargo compiles then was compiled only because an earlier change was put back, so it counts as built from unchanged code. If Cargo later reuses a package for other code than it was built from, that is a harness error. Not seen: a file that a build script reads without rustc reading it, and a package that uses another one through `[patch]` or `[replace]` instead of a path;
- a program that cannot be stopped, or one that writes more than 64 MB to its output or its errors. Its output passes through a pipe, and a thread of its own writes at most 64 MB of each into the files, even while the tool is busy.

After you have fixed the cause, run the same command again. A harness error says nothing about earlier results, but a person decides whether they were affected. If the same change gives a harness error each time, a person can decide to skip it with `--skip`, and must report it as not checked.

## How it works

1. **`prepare`** copies every file Git lists (tracked and new, but not ignored) and the analyzer's `node_modules`. It never changes the repository or its Git state, and never follows a link out of it. If `ci.yml` (its commands, and its variables, conditions, `continue-on-error`, `shell` and `working-directory`), the npm scripts or the Node version differ from what the tool knows, it refuses. Then every check must pass on the unchanged copy, and each of the seven control cases must give its expected result for the expected reason. Otherwise nothing can be scored.
2. **`run`** makes one change at a time. It builds the same packages as CI and starts the changed part's own tests first. At the first failure, it stops. Only a change that passes them gets every other check: all Rust tests, the architecture test, the analyzer's type check and three scripts, and Clippy last.
3. After each change, it puts the file back, stops every program that the checks left running, and compares the whole copy with its hashes. Then it saves the result to the disk before the next change starts.
4. **Resuming** after an interruption or a harness error skips changes that already have a result, but only if the list, the code copy, the tool and the settings all have the same hashes. If they differ, if a saved result is damaged, or if another run is using the folder, it refuses before it writes anything. A result is never overwritten, and time that was used before an interruption still counts. If the tool was killed while a change was in the copy, the next run puts the file back. It refuses any other difference in the files of the copy, and it refuses while programs from an earlier run are still running. Every `run` checks these two only after it has started, so by then it has written to `events.jsonl` and `run-clock.jsonl`. A first run has also saved the list and the settings.
5. When every change has a result, it writes `totals.json` and `SHA256SUMS`. The run is then final. `totals` also reports files that have changed since.

**Own tests first changes only the order.** They are the same test programs, from the same build, that run again with all tests. Building only the changed crate (`cargo test -p`) would be quicker for some crates, but it can give dependencies other features than CI does. The analyzer's own tests are the five Rust test programs that run it: `semantic_rules`, `module_sites`, `semantics` and `graph` in `tests/fixtures`, and `analyzer` in `codeatlas-semantic-typescript`. A test checks that this list is complete. The `check:*` scripts do not run the analyzer's `src`, so they cannot notice a mistake there.

**Some of CI's commands are left out.** `cargo fmt` looks only at the layout of the changed text, so a survivor could look caught. The checks in the `contracts` job, and the review gate's tests and check, do not read the contents of any file that this tool can change. The benchmark only reports times and is not a required check. This tool's own tests test the tool, not the engine. The other commands only install programs, or publish or combine results. `engine.mjs` gives the reason for every CI command that is not run, and a test fails when `ci.yml` has a new one.

**The checks get only a short list of variables**, always with `CI=true`, so a test that cannot run Node fails instead of being skipped. Variables such as `CODEATLAS_BLESS` could change results and are not passed on. The build folder is in the work folder. **Each check has a temporary folder and a profile of its own**, in `tmp/<name of the check>`: `TEMP`, `TMP`, `HOME`, `USERPROFILE`, `APPDATA`, `LOCALAPPDATA` and the `XDG_*` folders. So a test can't write into the real profile, or leave something there for the next change. `CARGO_HOME` and `RUSTUP_HOME` still name the real folders, where the toolchain is. The build folder is shared, because building everything again for each change would take minutes. Reusing an old build is noticed (see harness errors).

### Speed

Changes are scored **one at a time**. Nobody has measured whether several at once would be faster, and the tests that check time limits could fail on a busy computer. Such a failure would look like a catch. Measure both before changing this.

## Limits

- **A test that fails at random counts as caught.** The unchanged code must pass once, but the tests are not repeated. Read every message.
- A mistake that makes a test program crash without naming a test, or use up the memory, stops the run. A person must decide what to do with it, because resuming reaches the same change again. They can skip it with `--skip`.
- The changed part's own tests run their programs directly, but `prepare` checks them only as part of all the tests. So the own tests are not checked on their own on the unchanged code. A change that they don't catch still gets all the tests.
- **A test that fails only when its program is started directly would look like a catch.** The tool starts a crate's own tests directly, but `prepare` runs all the tests on the unchanged code only through `cargo test`. No such test is known: a search found none that reads the variables Cargo sets while tests run. Own tests that were started directly passed for a change in the protocol crate (a control case) and for changes in the core, application and parser crates (the trial). This was not checked for the other crates, or for the analyzer's whole list of own tests.
- The checks must notice a mistake on this computer, but CI also runs the tests on two other systems. **So far, the tool itself has run only on Windows.** Its tests will run on Linux and macOS for the first time in CI.
- When it looks for programs that were left running, it finds those that were built in the work folder, and known build programs whose command line mentions it. After a check, it stops only those that started after the run did. A run refuses to start while any of them runs, so an older one is a person's own. It stops nothing else. A program whose start time can't be read counts as one of the run's. The command line of `cargo` does not mention it, so a leftover `cargo` is found only through the programs it starts. On Windows, when only the program that had started `cargo` was killed, `cargo` and its test program ended too. This was tested once, and not on Linux or macOS.
- The list of running programs comes from PowerShell on Windows, and from `ps` elsewhere. It runs after every check, and the clock runs meanwhile. On a busy computer, it once took 60 s. The tool waits for it without blocking, so its other work goes on. Ctrl+C is acted on only when the list is finished. A list that takes longer than 60 s is a harness error.
- After a program ends, its output is kept for up to 1 s more. A program that it started, and that writes later than that, loses the rest of its output, and nothing records this. Output that goes past 64 MB is `too much output`, also when it arrives after the end. If the output can't be written, for example on a full disk, the program is stopped, and that is a harness error.
- **The limit is hard, but cleaning up comes after it.** The clock counts from the start of the command, also while the computer sleeps: it takes the longer time of a steady clock and the computer's clock. A program is stopped when a limit is reached. Then the tool still puts the file back, looks for leftover programs and compares the copy with its hashes, because otherwise the next run could not trust the copy. That usually takes a few seconds, and longer if a program is slow to end. `totals.json` gives `usedSeconds` and `limitSeconds`, so the time over the limit can be seen. Copying the code is not cut off either. Counting the time while the computer sleeps was not tested.
- Anyone who can edit the work folder can change results before the run is final. `SHA256SUMS` shows changes only after that.
- A good score does not prove that the code is right.

## Disk space

The trial's work folder took **2.0 GB**: 1.97 GB for the build, 29 MB for the copy, 3 MB for logs and 1 MB for temporary files. `prepare` requires 10 GB of free space, and each change 2 GB. This makes a full disk less likely, but another program can still fill the drive during a check. The tool treats the messages it knows for a full disk as harness errors, never as results. This was tested only with made-up messages, not with a full disk. The tool never deletes a work folder. Before you delete one, copy its evidence: everything except `copy`, `target`, `tmp` and `original.bin`.

## The measured trial

**Date:** 29 November 2026, 16:42 to 16:54 (UTC+7). **It took 11 min 22 s of the 15 minutes allowed.**

**Code:** commit `b7f9f29` with 194 uncommitted files (ARC-03 and this tool). Copy hash `17636d14b84a…`, tool hash `cfa551774057…`. Later changes to this README do not change the tool hash.

**The tool has changed since this trial.** On 2 December 2026, after two independent reviews, it was fixed: compiler errors about the build files are harness errors, the 64 MB output limit is kept exactly, the list of running programs no longer blocks the tool, and a write error stops the program. **A new timed trial** on 2 December used the same 10 changes and predictions sealed first. It gave the same 10 results in 674 s of its 900: preparing took 353 s, a caught change 10.1 to 33.6 s and the survivor 139.5 s. Its tool hash was `e15191dea4c9…`. **On 3 December 2026, the minor findings of the reviews were fixed** (see "Limits"). Each check now has its own temporary folder and profile, and each survivor of a Rust change is checked for being compiled. Both can change the times a little. **The timed trial of 3 December needed three tries.** The first ran out of its 15 minutes during `prepare`, on a day when every step was 20 to 40 % slower. The second stopped on a false harness error: a package that Cargo compiled only because an earlier change was put back counted as built from the next change. That was fixed the same day, and after a short review, fixed again so that a package that reads another package's file with `include!` or `#[path]` also counts (see the rule about reused builds under "Harness errors"). **The third try** (tool hash `4454b96d…`) gave the same 10 results in 666 s of its 1,500: preparing took 337 s, a caught change 10.9 to 31.8 s and the survivor 149.9 s. The same version then scored 57 changes in 1,147 s, with 410 s for preparing: a caught change took 5.5 to 38.1 s and a survivor 55.1 to 139.0 s.

**Computer:** Windows 11, 20 threads, 16 GB of memory (3.9 GB free) and the work folder on an NTFS drive D:. Other programs used about one of the 20 threads. The versions were Rust 1.100.0 and Node 26.13.1.

**The 10 changes** came unchanged from earlier sealed lists. Their expected results on the current code were written down and hashed before the trial, because the tests have improved since those lists were scored. **All 10 matched**: the result, the step and, for each caught change, the failing test. So there were no differences to explain. All seven control cases gave their expected result for the expected reason. The checks ran 252 Rust tests, and no program was left running. This trial measured the tool and is **not** a verification of ARC-03, so its results do not count there.

| Change              | Earlier sealed result                                  | Result now | Found by  |    Time |
| ------------------- | ------------------------------------------------------ | ---------- | --------- | ------: |
| A03, core           | caught                                                 | caught     | own tests |  15.9 s |
| A05, core           | first score: survived; re-run: caught                  | caught     | own tests |  12.5 s |
| A07, core           | caught                                                 | caught     | own tests |  12.0 s |
| A08, core           | caught                                                 | caught     | all tests |  29.9 s |
| A18, application    | caught                                                 | caught     | all tests |  30.6 s |
| A24, parser         | caught                                                 | caught     | own tests |  16.3 s |
| A29, scanner        | caught                                                 | caught     | own tests |  11.3 s |
| A37, analyzer       | first score: survived; re-run: caught                  | caught     | own tests |  12.2 s |
| A40, analyzer       | first score: survived; re-run: caught                  | caught     | own tests |  30.3 s |
| `muts3-p05`, parser | survived, believed to have no effect (not yet decided) | survived   | nothing   | 136.9 s |

Preparation took **372 s (6 min 12 s)**, and scoring took 309 s.

| Step                           | First time (cold) |                                                 After one change (warm) |
| ------------------------------ | ----------------: | ----------------------------------------------------------------------: |
| Copying and hashing 849 files  |            23.0 s |                                                            not repeated |
| Build                          |            61.8 s | 4.5 to 9.4 s after a Rust change, 0.4 to 4.5 s after an analyzer change |
| Build the architecture test    |            11.0 s |                                                            0.2 to 0.3 s |
| Type check                     |             1.0 s |                                                            0.8 to 0.9 s |
| Own tests                      |        not needed |                                                           1.1 to 28.3 s |
| All Rust tests, run to the end |           126.1 s |                                                         74.7 and 98.5 s |
| Architecture test              |             3.4 s |                                                                   0.5 s |
| The three analyzer scripts     |             6.9 s |                                                                   6.9 s |
| Clippy                         |            14.3 s |                                                           2.1 and 2.8 s |
| **Every check**                |       **225.6 s** |                                    **102.0 and 136.9 s for a survivor** |

"Cold" means a new build folder. The packages from crates.io had been downloaded before, and other builds on the same day had used them and the same toolchain. An analyzer change does not rebuild any Rust code itself: A37's build took 4.5 s because A29, the scanner change before it, had just been put back. According to the logs, Cargo rebuilt the scanner, `codeatlas-cli` and the fixture tests. For A40, the next change, it rebuilt nothing (0.4 s). Why copying took 23 s, and why the first run of all the tests takes longer, is not known.

### Do 12 changes fit into 14 minutes?

**Yes, if `prepare` has already finished, and at most 4 of the 12 changes survive.** This uses the slowest times in the trial: 30.6 s for a caught change and 136.9 s for a survivor. With 4 survivors, they take 792 of the 840 seconds. A fifth one would take 899 s, so the last changes would be `not run`. One timeout takes up to 180 s, more than a survivor. In the first score of the earlier verification, 8 of 40 changes survived, which is 2 or 3 of 12. A list whose changes take longer than these can fit fewer.

**No, if `prepare` has to fit into the same 14 minutes.** It leaves 468 s, which is enough for 12 caught changes (367 s) but not for a survivor as well (474 s). Run it during the planter's 10 minutes. If that is not possible, use at most 11 changes and expect at most 1 survivor (443 s), or leave out the changes that matter least.

**The re-run has only 10 minutes, and changed code needs a new `prepare`.** About 228 s are left for scoring. That is enough for 7 changes that are now caught, or for 1 that still survives and 2 that are caught. If more are affected, start with the most serious ones, and report the rest as not checked again. Never extend the limit.

These are the results of one trial on one computer. Check them again after the first verification that uses the tool.

## Its own tests

`node --test scripts/verification/score.test.mjs` takes about 2 minutes on the computer above. It needs no network, and uses a small fake project and a real Cargo workspace without dependencies. It is part of the required CI jobs `rust` (Linux) and `portability` (Windows and macOS).

Each part was also broken on purpose, in throwaway copies, to see a test fail for the right reason. Before 3 December, all 58 breaks were noticed, in resuming, refused resumes, time limits, stopping the process tree, harness errors, preparation, the list, the evidence hashes and the engine's settings. Four of them needed work first. Two were not noticed, so their tests were improved. Two failed for another reason, so they were written again. These breaks ran on Windows only.
