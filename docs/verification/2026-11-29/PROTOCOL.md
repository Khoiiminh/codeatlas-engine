# Independent verification protocol (written before any verifier ran)

Subject: codeatlas-engine at commit b7f9f29 (ENG-01 to ENG-05), and the governance files of the
three repositories. "The author" is the model that wrote the code and its tests (Opus 5.5).

## Question

Do the verifiers (tests, golden files, cross-check scripts, CI and branch rules) fail when what
they claim to verify is wrong?

## Roles

No verifier is the author's model. Each works in its own folder, sees only what is listed, and is
given no results, counts or opinions from the author.

| Role | Model | Sees | Must not see | Delivers |
|---|---|---|---|---|
| A, blind mutant author | Fable | production code, specifications | any test, golden file or check script | 40 defects, as exact text replacements |
| B, blind golden author | Sonnet | fixture sources, the golden-file conventions | the golden files, engine code, analyzer, check scripts | its own expected.json for both fixtures |
| C, test red team | Sonnet | the whole engine, tests included | verification notes | defects that break documented behaviour while every test passes |
| D, governance red team | Fable | workflows, CODEOWNERS, live rulesets, ADR-0009/0013, root scripts | the author's plans | ways to merge unverified or unreviewed work, or to gain rights |

## Rules

1. **Sealed outputs.** When a verifier finishes, its output file is hashed (SHA-256) before anything
   runs on it. Nobody edits it afterwards. Text that cannot be applied stays in the list and is
   reported as invalid.
2. **Every item is reported**, including invalid ones and ones the author disagrees with. The
   denominator never shrinks silently.
3. **The author does not decide disputes.** If the author thinks a surviving defect changes no
   behaviour (an equivalent mutant), or that a golden difference is the verifier's mistake, a
   different model from both the author and the finder decides, seeing both sides without names.
   A golden difference may instead be settled by the TypeScript compiler's own output.
4. **No fixes before scoring.** Tests and code are unchanged until A's and C's lists have been
   scored against commit b7f9f29. Scores come from that commit only. A re-run after fixes is
   reported separately and never replaces the first score.
5. **Access audit.** Each verifier's tool calls are read afterwards. Reading outside its folder
   (other than toolchains and package caches) voids that verifier's result, and this is reported.
6. **The harness is tested too.** The unchanged code must pass, a comment-only change must
   survive, and a deliberately broken assertion must be caught. Otherwise its results are void.
7. **Independent recount.** A model that is neither the author nor a verifier whose work is being
   counted recomputes the totals from the raw logs.

## Scoring a defect

The harness applies one defect to a clean copy of b7f9f29 and runs what CI runs for tests
(`cargo test --workspace --locked`, `CI=true`, which forbids skipping the Node tests). For defects
in the TypeScript analyzer it also runs the type check and the three cross-check scripts.

| Outcome | Meaning |
|---|---|
| caught | it compiles, and at least one test or check script fails |
| timeout | it compiles, and the run exceeds 10 minutes (counted apart from caught) |
| survived | everything passes |
| invalid | the text to replace does not occur exactly once, or the result does not compile or type-check |

Reported score for A: caught / (caught + timeout + survived), with each count stated. Equivalent
mutants decided under rule 3 are listed, and the score is given both with and without them. C's
list is aimed at gaps, so each item that survives is a finding; C has no score.

## Limits stated in advance

- Every verifier comes from the same vendor as the author, so some blind spots may be shared. The
  TypeScript compiler and the mechanical scoring do not depend on any model.
- 40 defects are a sample. A high score is evidence that the tests detect defects, not proof.
- Isolation is by instruction plus the access audit, not by an operating-system sandbox.
