# Verification report, 29 November 2026 (ARC-03)

> **This is a draft, and the verification is not finished. It has no outcome yet.** Do not read any number here as final. Some checks have not run, two runs do not count, and **nobody has recounted the numbers independently**. Section 7 lists everything that is missing.

This is the first independent verification under [ADR-0017](../../adr/0017-independent-verification-and-critical-review.md). Other AI models tried to show that the tests and checks of CodeAtlas miss mistakes. The protocol was written before anyone started. The rules that ADR-0017 added later (levels of risk, outcomes and exceptions) did not exist then, and this report does not apply them to earlier work.

A **survivor** is a deliberate mistake that no check noticed. It shows a missing test, a bug, or a change without any effect. **The author never decides which one it is when that is disputed.**

## 1. Summary

**What it showed:**

- All 199 tests passed. Still, the checks caught only **32 of 40** mistakes planted by a model that saw no tests.
- A red team that saw the tests delivered **36** mistakes, and all 36 got past every check. One of them (C02, rated high) removed the warnings about files that could not be parsed properly. A user would not have known that results were missing.
- Together, these are **41 different gaps**. Every gap got a test.
- One of the red team's changes that had first been left out exposed **a real bug**. Names that exist, such as a property of a mapped type, were reported as `not_found`. It has been fixed.

**What it does not show:** that the code is correct, or that the fixes caught everything. The last changes to the code and tests have **no valid confirmation run**.

## 2. What was checked, and by whom

| Item | Details |
|---|---|
| First scores | The engine at commit `b7f9f29` (ENG-01 to ENG-05) |
| Later runs | Copies of uncommitted code with fixes. **Their exact versions were not recorded** (section 7) |
| Other scope | CI, branch rules and permissions of the three repositories, and the new review gate |
| Author | Claude Opus 5.5 wrote the code, its tests, the fixes and this report |
| Rules | [PROTOCOL.md](PROTOCOL.md) and its addenda 1 to 8. All were hashed. Addenda were written later, as each one says |
| System | One Windows computer. The tool versions were not saved with every run |

| Role | Model | What it did |
|---|---|---|
| A, blind author of mistakes | Fable 5.2 | Planted 40 mistakes without seeing a test |
| B, blind author of golden files | Sonnet 5.5 | Worked out the expected results of both fixtures from their source and the written rules |
| C, red team | Sonnet 5.5 | Looked for mistakes that the tests miss, and for weak checks. It saw the tests |
| D, CI and permissions | Fable 5.2 | Looked for ways to merge unchecked work or to gain rights |
| F, H and K, review gate | Fable 5.2, Sonnet 5.5, Fable 5.2 | Each attacked a newer version of the gate, without the earlier findings |
| H01, decision | Fable 5.2 | Settled one disagreement between H and the author |
| J, judge | Fable 5.2 | Was interrupted. **Its answers do not count** (section 6) |

**All these models come from one company and one model family, so they may share blind spots.** They are different models from the author, but that does not make them independent model families. On 29 November 2026, after these roles had started, the owner decided not to use Fable any more. Finished results from Fable stay, under its name. No judge or recounter will use it.

A Haiku agent also looked up GitHub's documentation for the author. It was not a verifier, and it gave no result that counts here.

## 3. First scores

Nothing was fixed before these were complete. They are sealed, and they stand.

| Check | Result | Evidence |
|---|---|---|
| Control cases (6), which test the scoring tool itself | All gave the expected result | [results/controls.json](results/controls.json) |
| A: 40 planted mistakes | **32 caught, 8 survived**, 0 timeouts, 0 invalid | [sealed/A-results.json](sealed/A-results.json) |
| B: golden files of both fixtures | Every file, external module, symbol, edge, unresolved reference and diagnostic matched. For two unresolved calls, `specifier` was different, because the rules did not say what it should be. The `text` field was usually different, but its exact words are not fixed by the rules | [results/golden-comparison.json](results/golden-comparison.json), [sealed/notes.md](sealed/notes.md) |
| C: 36 delivered mistakes | **All 36 survived:** 6 rated high, 17 medium and 13 low | [sealed/C-results.json](sealed/C-results.json), [sealed/C-survivors.json](sealed/C-survivors.json) |
| C: weak checks | 13 shown to be weak | [sealed/C-weak-verifiers.md](sealed/C-weak-verifiers.md) |
| Golden files: 574 single changes | **All caught:** 378 by both checkers, 192 only by the engine's tests and 4 only by the compiler check | [sealed/golden-results.json](sealed/golden-results.json) |
| D: CI and permissions | 15 findings: 2 high, 6 medium and 7 low | [sealed/D-findings.json](sealed/D-findings.json) |

**The 41 gaps:** only C found 33, only A found 5, and both found 3 (A05 and C17, A28 and C35, A40 and C21). The author compared the two sealed lists again on 1 December 2026. **This is not the independent recount.** The comparison is not completely fair either, because C tried 185 changes and delivered only survivors, and A planted 40.

## 4. Later runs

**A later score never replaces a first score.** Each run below has its own count. Apart from the gate runs, they all used the same scoring tool as the first scores, byte for byte.

| Run | Why | Result | Evidence |
|---|---|---|---|
| Re-run: A | After the fixes | 40 of 40 caught | [rerun/A](rerun/A/results.json) |
| Re-run: C | After the fixes | 34 caught, 1 timeout (C04), 1 invalid (C20) | [rerun/C](rerun/C/results.json) |
| Re-run: golden files | After the fixes | 574 caught: 570 by both checkers and 4 only by the compiler check | [rerun/golden](rerun/golden/results.json) |
| Re-run: controls | Tests the tool again | All gave the expected result | [rerun/controls](rerun/controls/results.json) |
| Extra run | C04's test hung instead of failing, and C20 no longer matched one place | Both caught. For C20, the author changed the text to find (`C20-placed`), so this is not C's exact change | [extra](extra/results.json) |
| The 50 changes C left out | C had called them repeats, or changes nobody can observe. Nobody had checked that | **17 caught, 33 survived.** Four of the 17 caught changes are `-placed`: the author had to adjust the text to find | [undelivered](undelivered/results.json) |

**What the 33 survivors showed**, in the author's view:

- **1 is the bug** described in section 1 (`muts8-u27`). C's change was right, and the original code was wrong.
- **26 are missing tests.** One of them (`muts3-p09`) led to two merged test lines that **could never fail**: an editing tool had changed their special characters, so they compared plain text with itself. All 26 now have tests, **but no valid run has confirmed them**.
- **6 are disputed.** The author thinks they cannot be observed, and a judge must decide: `muts3-p05`, `muts3-s13`, `muts2-t04`, `muts2-t13`, `muts2-t22` and `muts12-r05`. Until then, they are open, and never count as successful.

This is why a verifier must now deliver **every** change it tried, and why nobody may drop a survivor.

## 5. The review gate

The review gate stops a pull request until a person has confirmed a review of its critical changes. Three verifiers attacked three versions, one after the other:

| Version | Verifier | Findings | Changes to the gate that its tests missed |
|---|---|---|---|
| 1 | F | 15: 1 high, 4 medium and 10 low | 21 listed |
| 2 | H | 16: 6 medium and 10 low | 19 listed |
| 3 | K | 13: 1 high, 3 medium and 9 low | 15 listed |

**On the fourth version,** 39 of the 55 listed changes are caught. The other 16 change code that has been rewritten, so they could not be applied, and **they say nothing about the new code**. Of 18 changes by the author, 14 are caught and 4 are rewritten. These results were the same in both runs ([gate-v4/first](gate-v4/first), [gate-v4/rerun](gate-v4/rerun)), and every catch names the test that failed.

**The 43 changes that were not listed.** F, H and K tried 293 changes, and 98 got past the tests. They had left out 43 of these. The [first run](gate-v4/first/author-gate-unlisted.txt) of the 43 is sealed: **10 caught, 20 survived and 13 rewritten.** The author then wrote tests aimed at 18 of the 20. The later run does **not** count (section 6), so **no valid run shows that those tests work.** The other two, `F-m2-M97` and `H-b2-wr-lists-first`, need a judge.

**H01:** H said that reviews are asked for again too often. The deciding agent agreed that neither of H's fixes should be made as proposed, but one of the author's two experiments did not prove its point. It also found a small gap in how binary files were covered ([sealed/H01-decision.md](sealed/H01-decision.md)). That gap has been closed.

**Nobody has attacked the fourth version independently, and it has never run on GitHub.**

## 6. Results that do not count

A result from a broken tool is neither a pass nor a fail. These are kept in [not-counted](not-counted), so that anyone can check why.

| What | Why it does not count |
|---|---|
| **The confirmation run** of the final code (57 changes) | Windows could not start some programs (`0xC0000142`), and the old tool recorded that as a result. It gave 51 `invalid` and 6 `caught`. Of the 51, 50 have this error in their log, and 1 (`muts8-u27`) was expected. **Three of the six `caught` results have the same error in their log.** The whole run is void, so **all 57 changes have to run again** |
| **The second run of the 43 gate changes** (29 caught, 1 survived and 13 rewritten) | From row 21 on, all 16 `caught` results name **no failing test**. Four of those changes did name one in the first run. The tool counts any failed program as a catch, so it cannot tell a real catch from a program that did not start. **The cause has not been tested.** The run is void. The difference was noticed on 1 December 2026, while this report was being written |
| **J's answers** | J was interrupted before its final report. Its answers were never sealed or audited. They are not published, so that the next judge cannot see them. Only the [six changes](not-counted/J/changes.json) and J's [instructions](instructions/J.md) are |

## 7. What is missing, and what is open

| # | Missing or open | What it means |
|---|---|---|
| 1 | **No valid confirmation run** of the final code and tests | The bug fix and the 26 newest tests are not confirmed. All 57 changes are unfinished |
| 2 | **No independent recount** | Every total here is the author's, recomputed from the raw results on 1 December 2026 |
| 3 | **Six changes of C** have no valid decision | They are open. They need a judge that is neither the author's nor the finder's model |
| 4 | **The 43 unlisted gate changes** have no valid second run. `F-m2-M97` and `H-b2-wr-lists-first` need a judge | The gate's newest tests are not confirmed. The new scoring tool cannot score the gate |
| 5 | **Reads outside two verifiers' folders.** Section 8 explains them | By the exact words of rule 5, the results of **A and C could be void**. The author may not decide this, so it is open |
| 6 | **The exact code of the later runs** was not recorded: no commit, and no hash of the whole copy. This includes the gate's tests in the first run of the fourth version | Nobody can prove exactly which code these runs checked. It cannot be fixed afterwards |
| 7 | **No list says what happened to each of the 59 findings** of D, F, H and K | Before this report can be finished, each one needs its result and whether it is still open. Some are serious by their ratings: D01, D02, F01 and K01 are rated high |
| 8 | **The fourth version of the gate** has not been attacked, and has not run on GitHub | Nobody has shown that it works there |
| 9 | One sealed file, C's log, is not public (section 9) | On 1 December 2026, the owner decided that it stays private. **So people outside the project cannot check that C tried 185 changes.** This gap stays in the report |
| 10 | The old scoring tools have known weak points, which section 6 shows | A catch without a failing test, or with a startup error, cannot be trusted. For this draft, the author searched the saved logs of every run in sections 3 and 4 that has logs. None showed a startup, disk or memory error, and every catch names a failed check. The golden-file runs have no saved logs, but every catch by the engine's tests names a failing test. The messages were not all read again, so **this does not prove that every catch is real**. The gate runs have no logs, only their result lines |

**Accepted exceptions:** none. **Work status of ARC-03:** In Review. A work status is not an outcome.

## 8. Independence and access

Each verifier worked in its own folder. Its tool calls were read afterwards with [audit_access.py](tools/audit_access.py), and the results are in [audits](audits). **This is not a technical sandbox.** The tool marks calls that a person must read. A mark alone does not mean that a rule was broken.

| Verifier | What the author found when reading the calls |
|---|---|
| **A** | Eight reads of files outside its folder. The app had saved long output of **A's own commands** there, and A's earlier output names each file |
| **C** | It wrote temporary copies of its own files in `/tmp`, a folder outside its own, and read at least two of them back. Its other marked `..` paths stay inside its folder, or are text inside code |
| B, F, H and K | The marked paths stay inside their folders, or are text inside code |
| D | It used public documentation on the web, as its instructions allow |
| H01 | Its only tool call handed over its answer |

The author saw no sign that A or C learned something they should not have known. **But rule 5 of the protocol allows only toolchains and package caches outside the folder, and says that any other read makes the result void.** The author wrote the code being checked, so the author does not decide what this means. **Until someone independent does, it is open** (section 7, point 5). J is not in the table, because its answers do not count.

The instructions in [instructions](instructions) and the audits were made from the transcripts. Local folders and session ids are replaced by `<work>`, `<home>`, `<project>` and `<session>`. The transcripts themselves are not public.

## 9. Evidence

| Folder or file | Contents |
|---|---|
| [PROTOCOL.md](PROTOCOL.md) and its addenda | The rules. Addendum 7 describes what was planned for J and the confirmation run. **Section 6 says what really happened** |
| [sealed](sealed) | The verifiers' outputs, the first scores and the lists of hashes |
| [tools](tools) | The scripts that did the scoring, comparing and auditing |
| `author-*.json` | Lists that the author made. Each addendum explains its list |
| [results](results), [rerun](rerun), [extra](extra), [undelivered](undelivered) | The results of the runs |
| `gate-v1` to `gate-v3`, [gate-v4](gate-v4) | The three attacked versions of the gate, and the results on the fourth |
| [not-counted](not-counted) | Section 6. **None of these results may be counted** |
| `SHA256SUMS` | The hash of every file in this folder |

**All 191 hashes in the sealed lists match a saved file.** Of these, 56 match files in this folder. Another 134 are for logs, which are only in the private evidence. The last one is `C-log.md`, C's log. It contains a local user folder, and a sealed file is never edited. On 1 December 2026, the owner decided to keep it private. It stays unchanged in the private evidence, and its hash is in [sealed/C.sha256](sealed/C.sha256). The hash can show whether a copy of the log is the sealed one, but not what the log says. C's 185 tried changes are described in that log, so **people outside the project cannot check that number.**

The second run of the 43 gate changes, the gate files of the fourth version, and the confirmation run were never sealed. The confirmation run's list was sealed, but its results were not.

To check that the files here have not changed since `SHA256SUMS` was written, run this in this folder:

```sh
sha256sum -c SHA256SUMS
```

## 10. Time

The first verification took **466 minutes**. Scoring ran for 429 of them, and 279 of those were re-runs and extra rounds that the owner had not approved. There was no time limit then. These are historical figures, not independently established measurements. They are the reason for the limits in ADR-0017.

## 11. Limits

- **A good score is evidence, not proof.** 40 and 36 mistakes are only samples. The fact that all 574 changes to the golden files were caught says something about the golden files, not about all of the code.
- All the models may share blind spots. The compiler and the mechanical scoring do not depend on a model, but they only check what they were built to check.
- A test that fails at random can look like a catch.
- Isolation depends on instructions, separate folders and reading the calls afterwards.
- The author wrote this draft. No other model has reviewed it.
