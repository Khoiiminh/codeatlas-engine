# ADR-0017: Independent verification and critical review
- Status: Accepted
- Date: 2026-11-29
- Decision owners: Product architecture (engine, platform and VS Code maintainers)
- Repository scope: cross-repository
- Supersedes: none. It refines [ADR-0013](0013-branch-promotion-and-rule-ownership.md) decisions 3 and 4 (pull requests into `main`, code owners) and [ADR-0014](0014-engine-run-model-and-quality-targets.md) decision 7 (tests that need Node).
- Superseded by: none

**Current ARC-03 evidence (9 December 2026).** See [the reconciliation](#arc-03-reconciliation-on-9-december-2026) for the owner decisions and the publication status. Earlier dated scores below describe their original runs.

## Context

AI assistants write most of the code, and the same assistant also writes its tests, golden files and checks. One maintainer opens and merges every pull request. A change can be thousands of lines long, and nobody reads all of it.

Until now, two things stood in for an independent check:

1. **The author's own tests and planted defects.** For ENG-05, all 29 defects the author planted were caught. But the author plants the defects it can think of, and those are the ones its tests already cover.
2. **The reviewer.** Both branch rulesets require no approval. GitHub asks nobody to review the only code owner's own pull requests. A pull request runs its own copy of the CI workflow and of everything that workflow runs, so it can change the checks that judge it. GitHub counts a skipped job as passed.

## Problem

1. How do we find out what the tests, golden files and other checks miss, when the author of the code also wrote them?
2. How does a person review the parts of a large change that matter, and how do we make sure it happens?
3. How do we stop a pull request from weakening the checks that judge it, and notice when the branch rules, which are not files, become weaker?

## Decision

1. **Every code work item from LOC-01 on is verified independently.** Before it is Done, models or people other than the author actively challenge the implementation and its tests. The author never decides whether their own work is correct.
   - Verification is evidence, not proof of perfection. Confidence comes from several kinds of evidence: coverage of specifications and acceptance criteria, test effectiveness, mutation testing, independent review, regression testing and reproducible results. Unresolved cases and limitations are stated. No single check is enough.
   - A clean red team result means: "No defect was found within the scope, methods, evidence, and limitations of this Red Team run." It is never presented as proof that the code is correct or has no defects.
   - Uncertainty stays visible, and an inconclusive check is never reported as successful. Assistants report uncertainty and limitations, then wait for the owner's instruction. They do not decide to proceed on their own.
   1. **The checks match the possible harm.** Every level that applies is used:

      | What changed | Required verification |
      |---|---|
      | Behaviour | A blind author of defects uses the changed code, surrounding code and specifications, without seeing the tests |
      | Something risky | Behavioural verification and a specialist review of the relevant risky areas |
      | Something most serious | All lower-level checks that apply, and a red team that can inspect both the implementation and its tests |
      | Golden files or other expected results | An independent author works out the changed entries from the source material and written rules alone, without seeing the implementation tests |
      | CI, branch protection or the review gate | A red team that sees only the relevant configuration |

      - **Risky** includes any area classified by `rules.json`, except `architecture`, `existing-tests` and `verification-evidence`. It also includes any file that `rules.json` does not classify, and any check that enforces architecture boundaries.
      - **Most serious** means that a defect could lose or damage saved data, present a guess or unsupported conclusion as a fact, hide a limitation or uncertainty, expose private source code, or allow unauthorized access, including by code from an analysed repository. A change anywhere can be most serious if its consequences justify it. These areas always are:

        | Possible consequence | Areas |
        |---|---|
        | Loss or damage of saved data | `stored-data` in the engine and platform |
        | Unsupported conclusions presented as facts | Evidence, resolution, semantic facts, graph, change impact, contract mapping, platform `ai-providers` and grounding rules |
        | Hidden limitations | Unresolved references, query limits and freshness checks. Diagnostics follow the rule below |
        | Exposure of private code or unauthorized access | Engine: `untrusted-input`, `local-access`. Platform: `identity-and-access`, `stored-data`, `untrusted-work`, `ai-providers`, `infrastructure`. VS Code: `outside-access`, `webview` |

      - **Diagnostics:** `diagnostic.rs` is risky by default. Formatting-only changes stay risky unless their actual impact justifies a different level. Any change to how diagnostics are created, classified, kept, passed on or shown is assessed for the most serious level. It is most serious if it could suppress, misrepresent or hide information about incomplete, ambiguous, unsupported, failed, truncated or stale analysis results. The actual change and its consequences decide the level, not only the filename.
      - **Setting the level:** it is set before verification starts. The sealed scope gives the levels that apply and explains why. If the level is uncertain, the higher one is used. Anyone may propose raising a level. Only the owner may approve lowering one, and the reason is recorded. No agent may lower one independently. A newly discovered critical area stays most serious until the owner decides otherwise and the decision is documented.
      - **A work item red team** covers the most serious parts of the change and the tests meant to protect them. It looks for defects that the tests miss and checks that cannot fail when they should. It is a separate activity with its own limit, approved by the owner.
   2. **Rules set in advance.** The protocol, the scoring and the harness are written and hashed before anyone starts. A sealed file is never edited; changes go into a new addendum.
   3. **Isolation.** Each role gets its own copy, with only what it may see, and none of the author's results or opinions. Its tool calls are read afterwards, and reading anything else voids its result. An audit that finds no tool calls fails. One agent never has two roles if their information-access requirements conflict. A blind verifier never gets tests that it must not see. A red team never gets information that would invalidate its intended perspective. Separate agents and isolated contexts keep roles apart, but do not make the same model independent.
   4. **Scoring.** Outputs are hashed before anything runs on them. The first score counts, nothing is fixed before it, every item is reported, and later scores are reported next to the first one. The harness must pass its own control cases. Every attempted mutation, finding, survivor and unresolved dispute is recorded. This includes mutations that a verifier thinks have no effect. For each mutation, a red team keeps the exact change, its target, the execution result, whether it survived, and why it was classified as effective, ineffective or unresolved. Neither the author nor the finder may silently remove a survivor. Each survivor is recorded as a gap or sent to a judge. Only a judge may decide that a disputed survivor has no meaningful effect.
   5. **Models, disputes and recounts.**
      - Every model used as a verifier, judge or recounter must be different from the author's model. Different models may come from the same provider or model family. This alone does not need an exception. Every report names the models and provider, says if they share a provider or model family, and explains that they may share blind spots. It never claims independence between model families when there is none. Deterministic checks, reproducible tools, test execution, mutation testing and human review add to the evidence from models.
      - Using the author's model in one of these roles needs an exception for the affected work item or milestone, as decision 1.9 says.
      - A judge is independent of the author and the original finder, and uses neither one's model. If the judge is uncertain, or there is not enough time, the dispute stays open. An open dispute never counts as successful verification.
      - Recounts use raw results, not earlier totals. Each recount uses a fresh agent, and no model recounts its own results. A judge's decisions count as results of the judge's model. If one allowed model produced none of the results, it may recount all of them. Otherwise, another allowed model recounts each part, and the sealed scope defines the split. A recount never changes the original evidence, results or decisions.
      - If no permitted model or role is available, the assistant reports this to the owner.
   6. **Evidence.** The protocol, the sealed outputs, the raw results and the tools are kept in `docs/verification/<date>/`. The report identifies the commit or version that was checked. If the code was not committed, it gives the base commit and the hash of the checked copy.
   7. **Milestones and weekend checks.**
      - Every milestone that changes behaviour needs a red team that can inspect the tests. It looks for problems across the milestone's work items and covers every red team gap accepted earlier. The milestone is not complete until this red team finishes, unless the owner accepts the gap under decision 1.9.
      - The weekend checks change every expected-result entry, one at a time, to show that the checks actually compare it. A milestone that changes golden files or their comparison logic is not complete until this check covers the final version, unless the owner accepts the gap under decision 1.9.
      - If this check is unfinished for a work item that changes golden files or their comparison logic, the item can be Done only if the owner accepts that gap under decision 1.9. This also applies before the weekend check is operational. The report records the check as unfinished, and the outcome cannot be `Verified`. Accepting the work item's gap does not accept the milestone's gap.
   8. **The owner controls when verification runs and for how long.**
      - Time-consuming verification normally runs only on Saturday or Sunday, and only when the owner explicitly starts it. A date, schedule, earlier approval or automatic trigger never starts it. If the owner asks for a weekday run, the assistant reminds them of the weekend rule and waits for confirmation.
      - This covers verifiers, red teams, judges, recounts, independent model reviews, scoring runs, preparation, timed trials, re-runs and larger weekend checks. Normal builds, tests, CI, branch checks, review-gate checks and a person's own review may happen on any day.
      - The owner approves a hard limit before each time-consuming run. Preparation, verification, judging, recounting and scoring count towards it. Work done at the same time counts once. Writing fixes does not count. A work item red team never uses time set aside for other checks.
      - The standard procedure is one round of fixes, then one re-run of the affected checks. Fixes may be written on any day. If they are not ready that weekend, the re-run waits until the owner starts it on another weekend. Any additional round, recount or verification activity beyond the approved procedure needs the owner's explicit approval.
      - If the time limit is reached or the standard re-run cannot finish, the run stops. The assistant keeps the evidence and reports what was completed, what remains, unresolved findings and risks. It proposes any additional scope, time and evidence needed, then waits. It never extends a run, starts another round, or uses approved time for a different activity on its own.
   9. **Every exception needs the owner's explicit approval.**
      - This applies to missing or unfinished required checks, time limits, schedules, risk classifications, tool or model limitations, additional rounds, changed requirements and any other deviation from the approved policy. Sharing a provider or model family, as decision 1.5 describes, is not a deviation. No agent may approve, create or silently apply an exception.
      - The assistant identifies the work item or milestone and the requirement that will not be met. It gives the evidence, reason, remaining risk and gaps, reasonable alternatives and their consequences, and a recommendation with reasons. It notifies the owner and waits. Until the owner approves the exception, the requirement still applies.
      - The record gives the affected work item or milestone, the requirement or check, the reason, remaining risk and evidence gap, and the owner's explicit decision. It includes mitigation or compensating measures if they apply. Where relevant, it also includes an expiry date or review condition. The exception covers only its approved scope and never automatically becomes a rule for future work.
      - An exception may let work proceed, or let a work item be marked Done, under the approved conditions. An unfinished check stays unfinished, and the report keeps showing the gap. Nothing may claim that all required checks passed. Accepting an unfinished check never resolves a confirmed serious defect. It stays open until it is corrected and appropriately verified.
   10. **Emergency Verification starts only after the owner explicitly says to start it.**
       - If there is a severely critical issue outside the normal schedule, the assistant notifies the owner. It describes the issue, available evidence, parts or work items that may be affected, and possible impact on users, data, privacy, access or system integrity. It explains why the normal schedule may not be enough, and proposes the scope, roles, checks and time limit. Then it waits.
       - The owner's instruction sets or approves the scope, verification activities, time limit, roles, permitted change to the weekend schedule and any additional rounds. Otherwise, the rule of one fix round and one re-run still applies.
       - An earlier approval, schedule, detected issue or agent recommendation never authorizes Emergency Verification. The assistant may explain how to limit the harm, but that is not permission to make changes or take other emergency actions.
   11. **Verification outcomes are separate from work statuses.** Each completed verification report has exactly one outcome:

       | Outcome | Meaning |
       |---|---|
       | `Verified` | All required checks for the approved scope are complete, and no blocking findings are unresolved. This does not mean that the implementation has no defects |
       | `Verified with accepted exceptions` | The work was verified with one or more exceptions that the owner explicitly approved. Every accepted gap and remaining risk stays visible |
       | `Failed` | A confirmed blocking defect or failed required check prevents acceptance |
       | `Inconclusive` | The evidence, time, tools or available roles are not enough to establish the required result, or unresolved disputes prevent it. This can apply even if no defect is confirmed |

       - `Verified` is never used when a required check is unfinished. `Verified with accepted exceptions` needs the owner's explicit approval for every exception that applies. A clean red team result alone never justifies `Verified`. An exception never erases a confirmed serious defect or makes it count as successfully verified. `Inconclusive` is never silently changed to `Verified` or used to mark work Done.
       - The report gives the evidence for its outcome. It separates completed checks, defects found, mutations and their results, areas not examined, limitations, and unresolved or inconclusive results. The working instructions or Verification Blueprint give the detailed report fields.
       - Outcomes and work statuses are stored and reported separately. The statuses are `Not Started`, `In Progress`, `Blocked`, `In Review` and `Done`. Work waiting for verification stays `In Review`. An outcome never replaces a status. Work with accepted verification exceptions can be Done only if the owner explicitly accepted the relevant gaps. Its outcome is then `Verified with accepted exceptions`, and its exceptions and unfinished checks stay visible. All other Done requirements still apply.
2. **A check must be independent of what it checks:**
   - A cross-check shares no code with what it checks. `scripts/relationship-rules.ts` lists every relationship of the fixtures from the compiler's syntax tree, apart from the analyzer.
   - Expected values are written out, or come from the golden files, never from the code under test. Data for clients is compared with the golden files, because wrong data can still be valid.
   - A test that cannot run fails. `CODEATLAS_SKIP_NODE_TESTS=1` skips the tests that need Node on a developer's machine, but never in CI.
   - The architecture test also reads the source of the domain and application crates, and rejects file, process, network, environment and console access.
3. **A review gate asks a person to read the critical changes** (`.github/critical-review`, identical in the three repositories except for `rules.json`):
   1. `rules.json` groups the critical files into areas, each with a reason and questions for the reviewer. Anything that nothing matches is critical, `.github/` always is, and `ordinary` can only list single files, so a new component is never skipped.
   2. For each critical area a pull request changes, the check `critical-review` opens one review thread with the files to read and the questions to answer. It fails until a person listed in `reviewers` has resolved every thread. Then the reviewer selects **Re-run jobs**, because GitHub starts no run when a thread is resolved.
   3. A thread stands for exactly the files it shows: their mode and content before and after, and their differences. It counts only if nobody has edited it. A new change gets a new thread with a new review id. Outdated threads are removed, or marked as outdated if someone has replied, and never count again.
   4. **An AI assistant must never resolve a thread.** For each change, it gives the person the same reading list in advance: `node .github/critical-review/gate.mjs report`.
   5. The gate runs on `pull_request_target`, with the newest code and rules of `main`. A pull request cannot change them, and no code from a pull request is checked out or run. From 2 December 2026, GitHub blocks that event in public repositories, so the owner allows it for this one workflow.
   6. Anything unexpected fails the check, so a broken gate stops merging instead of letting a change pass.
4. **A required check cannot pass without its work.**
   - `ci-ok` passes only if every other required job succeeded. `gate.mjs check`, part of the required check `architecture`, pins its text, fails on a job that `ci-ok` does not wait for, on `continue-on-error`, on workflow-wide `defaults`, and unless exactly one job reports each required check.
   - Every action is pinned to a full commit. Dependabot proposes updates once a month.
   - Jobs do not keep credentials after the checkout, npm install scripts do not run, only pushes upload the contract artifact, and each push to `development` or `main` gets a complete run.
   - In the platform, every package with source code must have the standard type check. In the extension, no comment can turn a lint rule off, and the VS Code API ban also covers dynamic imports.
5. **No pull request is merged into `main`,** not even one from `development` (refines ADR-0013 decision 3). Squash and rebase merges always create new commits, so it would split the histories again. `source-branch` fails such a pull request, and so does `critical-review`, which the pull request cannot change.
6. **Branch rules are recorded and compared.** `branchRules` in `rules.json` says how strict the rules must be. `critical-review` compares it with the live rules on every pull request, and the workflow `branch-rules` does so every day and after each promotion. That workflow also checks that `main` holds only commits of `development`. The live rules may be stricter than the record, but not weaker.
7. **CODEOWNERS lists every critical file** (refines ADR-0013 decision 4), and `gate.mjs check` enforces it. When a second maintainer joins, both rulesets also turn on one required approval, code owner review, dismissing stale approvals, and approval of the most recent push. Bypass lists name people, not roles.

## Alternatives considered

- **Only the author's tests and planted defects.** They caught 29 of 29 defects, but 32 of 40 from a blind author. Rejected.
- **Only a mutation testing tool such as cargo-mutants.** It needs no model and is worth considering as one of the weekend checks, which only the owner starts. But it makes small mechanical changes, knows no specification, and checks neither the golden files nor the TypeScript analyzer. Considered for later.
- **Confirming reviews in the pull request's description.** It needs fewer rights, but the same assistant that writes the description could confirm the review in advance, and GitHub would not show who read what. Rejected.
- **A label that allows critical changes.** It shows neither what to read nor who read it. Rejected.
- **The gate on `pull_request`.** A pull request could change the check that judges it. Rejected. ADR-0013 rejected `pull_request_target` for `source-branch`, which only stops mistakes. Here the trusted copy is the point, and the gate never runs code from the pull request.
- **The gate on `workflow_run`.** It also uses the default branch's copy, and GitHub does not block it. But it needs a separate commit status and more rights, and it makes no difference whether a pull request could hide the event it waits for. Rejected.
- **A review that survives changes by others** (comparing only the changed lines, H01). An independent decision found no version that asks for fewer reviews and is safe. Repeated reviews are a cost, kept small by merging small changes to critical files one at a time.
- **A separate account for AI tools,** so that the maintainer can approve their pull requests and the rulesets can require it. Stronger, and compatible with this decision, but it needs a second account and a new workflow. It is the owner's choice.
- **The same checks for every work item.** This is thorough, but a small, harmless change would get as many checks as one that could lose data. Nobody has timed this within the new limits. Rejected, because verification effort must match the possible impact.
- **Red teams only at milestones.** In the first verification, only the red team found 33 of the 41 reported gaps, only the blind author found 5, and both found 3. Haiku recounted the figures on 3 December; the owner chose 3/5/33 by cause as primary and 4/4/32 by user-visible effect alongside it. Both describe the historical void contributions. The methods also differed: the red team tried 185 mutations and submitted survivors, while the other model planted 40 mistakes. C02, rated high severity, showed that parser warnings could be lost without the tests noticing. Rejected for the most serious changes.
- **Verification that starts on a schedule or automatically.** It could find gaps sooner, but could also take time the owner has not approved. The first verification reportedly took 466 minutes, including 429 minutes of scoring. Of those 429, 279 were for unapproved re-runs and extra rounds. These are historical figures, not independently established final measurements. Rejected.
- **An exception whenever models share a provider or model family.** If only one model family is used, no result could be plain `Verified`, even if every check was complete. Rejected by the owner on 1 December 2026. Every report states this limitation instead.

## Consequences

- Positive:
  - the first report listed 41 historical test gaps under the same-cause definition and one bug in a cross-check, although all 199 tests passed and the author's 29 planted defects were caught;
  - people read a short list of critical changes, with questions, and the check records who confirmed each one;
  - a pull request cannot change the check that asks for reviews, and it is visible when the branch rules become weaker.
- Negative:
  - each work item costs more time and tokens, and the gate adds a step to pull requests that touch critical files;
  - if two open pull requests change the same critical file, the second one needs another review after the first is merged;
  - `pull_request_target` has more rights than `pull_request`, and the owner must allow it explicitly;
  - work may wait for a weekend, a separate red team or an owner decision, and nobody has timed a work item red team yet;
  - a change to the gate works only once it is on `main`, and a broken gate can only be repaired with a settings change.
- Limits:
  - all verifiers so far are models from one vendor, so they may share blind spots. The compiler, the exhaustive golden-file changes and the mechanical scoring do not depend on a model;
  - a score is evidence, not proof. A red team that finds nothing proves nothing;
  - a resolved thread shows that a listed person confirmed a review, not how carefully they read. With one maintainer, that person is also the author;
  - GitHub knows a required check only by its name, so a workflow in a pull request can report a check with the same name. Before merging, the reviewer checks that the result comes from the workflow "Critical review";
  - if a behaviour change is not most serious, no red team that sees the tests is required before Done. A weak test may not be found until the milestone, or may be missed;
  - until the one-at-a-time check finishes, nothing shows that every expected-result entry in the final version is compared;
  - different models from the same provider or model family may share blind spots;
  - no technical check sets a change's risk level or enforces the weekend rule. These depend on the sealed scope, the report and people following the rules;
  - this decision says when work is Done, not when it may be merged. Two questions are still open: whether code may be merged before its weekend verification, and how to handle changed code that the scoring tool does not support;
  - GitHub shows who may bypass a ruleset only to administrators, so the owner checks that by hand.
- Mitigation: the setup, the test on a throwaway pull request and what to do if the gate breaks are in [`.github/critical-review/README.md`](../../.github/critical-review/README.md). Changes to the gate need a critical review like any other file in `.github/`.

### Settings for the owner

1. Required for the gate, as described in its README: the Actions policy for `critical-review.yml`, the throwaway pull request, `critical-review` and `ci-ok` as required checks in both rulesets, and approval for all external contributors' runs.
2. Recommended, not checked by any file:
   - Split `protect-main` in two. One ruleset without bypass blocks deletion and force pushes, and requires linear history and the CI checks. The other requires pull requests, `source-branch` and `critical-review`, and only the person who moves `main` may bypass it. Today one bypass switches off every rule. Test one promotion afterwards, because GitHub does not document how required checks apply to a direct push.
   - In the Actions settings, allow only GitHub's actions and the two others in use, and require full commit pins.
   - Before the first release, create the tag rulesets of ADR-0013 decision 6.

## Implementation and verification

- 2026-11-29: the first run covered ENG-01 to ENG-05 (commit `b7f9f29`) and the rules of the three repositories. Evidence: [`docs/verification/2026-11-29`](../verification/2026-11-29/README.md). The verifiers were Claude models other than the author (Opus 5.5).

  | Verifier | Result |
  |---|---|
  | A (Fable), blind defects | 40 defects; the first score was 32 caught, 8 survived |
  | B (Sonnet), blind golden files | every file, symbol, edge, unresolved reference and diagnostic of both fixtures matched. The rules did not say what `specifier` is for an unresolved call; two entries differed only there |
  | C (Sonnet), test red team | 185 defects tried, 36 delivered, and all 36 survived the full suite; 13 weak checks proved |
  | Golden files, 574 single changes | all caught, 378 by both checkers, 192 only by the engine's own tests and 4 only by the compiler check |
  | D (Fable), CI and permissions | 15 findings (2 high, 6 medium, 7 low) |
  | F (Fable), H (Sonnet) and K (Fable), the review gate | 15, 16 and 13 findings (1, 0 and 1 high); 21, 19 and 15 changes broke something the gate promises without failing a test. Each attacked a newer version and did not see earlier findings |

- The historical report identified 41 gaps. Haiku's 3 December recount retained the strict overlap (3 both, 5 only A, 33 only C) and also raised a user-visible overlap interpretation (4/4/32). On 8 December the owner selected the same-cause count as primary and the same-effect count alongside it. Both describe the historical void A/C lists. The initial test fixes grew the suite from 199 to 233; later work included a real resolution bug fix and additional tests. It is therefore incorrect to describe all later work as test-only.
- The compiler check matched declarations by line only, so it took a parameter for the function on its line. It now compares positions. Its new completeness check agrees with both golden files, which did not change.
- Recorded re-runs: A 40 caught; C 34 caught, 1 timeout and 1 invalid, with both subsequently caught in an extra run (C20 used an adjusted target); golden files 574 caught, 570 by both checks and 4 compiler-only. The 3 December confirmation gave 50 caught, 6 survived and 1 invalid out of 57. J1/J4 were caught in separate 4 December re-runs; J3 became invalid after the owner-approved rule and fix. J5 was disputed at that date. The 8 December affected rerun caught the exact deletion. First scores and failed runs are preserved alongside these results.
- The gate's tests grew from 24 to 42, and they run its commands as real processes. Of the 55 changes that F, H and K found, 16 change code that has since been rewritten. The other 39 are all caught, as are 14 of the author's own that still apply. Its branch-rule comparison was also run against the live rules of all three repositories: in each, the only differences were that the two new checks were not yet required on either branch.
- H01 was settled by a separate model, partly against the author: one of the author's two examples did not prove its point. It also found a gap that K later reported independently: for binary files, the fingerprint did not include the version before the pull request. It does now.
- Haiku recounted totals on 3 December and Sonnet recounted Haiku's verdicts; Sonnet recounted the third judge's J1/J5 verdicts on 4 December. The historical gate catch-name disagreement remains. The owner recorded both historical overlap definitions. The 4 December scoring re-runs had no independent recount. Historical elapsed times have not been recounted.
- 2026-11-29: the owner approved 45 minutes for one work item verification, 1 hour for weekend checks and 3 hours for a milestone. The owner's policy of 1 December 2026 says that the 45 minutes exclude a red team that sees the tests. Only the scoring tool has been timed. Until LOC-01 has been verified, 45 minutes is a target, not a measured result. There is no standard limit for a work item red team, so each one needs its own limit approved by the owner. This wording approves no additional time.
- Historical deployment limit: the gate had not run on GitHub at that point, and its fourth version has not been attacked independently. It needs the throwaway pull request before it is required. The bypass lists, the Actions policies and the general Actions settings can be seen only by the owner.
- Left for later: checking the vendored contract archive against a signed engine release (DIST-01), a length limit for each line of the analyzer's output (C proved no harm), a hash for the pinned pnpm version, automatic updates for the other dependencies, and mutation testing as one of the weekend checks.

### Evidence status on 6 December 2026

The [dated evidence update](../verification/2026-11-29/REPORT-2026-12-06.md) replaces
stale progress statements in the preserved historical draft. It is still a draft:
the proposed aggregate outcome is Inconclusive, pending the owner's final decision.
ARC-03 remains In Review. The [59-finding register](../verification/2026-11-29/FINDINGS-2026-12-06.md)
retains every original severity; individual closure evidence is pending, including
four high-severity findings. No requirement or severity has been relaxed.

The latest scoring-tool trial matched all 10 sealed predictions in 666 of 1,500
seconds, tool hash `4454b96d1adadf1695c4dd8533d13d2fbc6c56126d774404ac12d67b0e2bf40e`.
That trial does not establish ARC-03's outcome. The 43 gate changes still lack a
valid second run; A/C access audits, J5 and recount disagreements remain unresolved.
The gate is not demonstrated on GitHub. These gaps prevent a merge-ready or Done
claim. Original evidence is unchanged; the public export of later raw evidence is
still incomplete. No new verification ran for this documentation update.

The [targeted four-finding review attempt of 6 December](../verification/2026-12-06-high-findings/README.md)
was Inconclusive. The actual fresh-agent transcript contained automatically injected
author results, so the coordinator interrupted the reviewer and invalidated all
partial work. No recounter or replacement ran, and none of the four high-severity
findings was closed. A clean launch method or an explicitly approved scope-specific
exception is needed before another review. This changes no accepted policy.

## ARC-03 reconciliation on 9 December 2026

**ARC-03 is In Review, ready for owner review and merge. Aggregate outcome: Verified with accepted exceptions.** The coordinator reconciled 59 findings (D 15, F 15, H 16, K 13), originally 4 high, 19 medium and 36 low. Each entry links its disposition to the applicable decision or source, the validation available and the residual limit. [Register](../verification/2026-11-29/FINDINGS-2026-12-09.md) · [Evidence report](../verification/2026-11-29/REPORT-2026-12-09.md)

- D01 retains its original high severity. The owner accepts single-maintainer review acknowledgement until another maintainer joins. D02 retains the finder's high rating and the owner's current medium residual rating for all three sole-maintainer, personal GitHub Free repositories. The intact skipped-job check, trusted-main review and owner-confirmed approval for external contributors mitigate the remaining PR-controlled-CI gap. Reassess before the next merge after an Organization move or a second maintainer joins.
- F01 and K01 are closed for their tested paths. F01 excludes administrator promotion bypass. K01's live edited-comment test changed body and edit state together. Its isolated unit tests cover the two rejection conditions.
- The 8 December J5 regression caught the exact historical deletion. Point 19 is owner-accepted at 28 caught, 2 historical G1/G2 survivors and 13 changes that could not be applied to the rewritten code.
- The 29 November A/C contributions are void. Historical overlap is 3 both / 5 A-only / 33 C-only by cause and 4 / 4 / 32 by user-visible effect. The owner accepted separate new lists on Engine `a3456f4`: 30/30 blind A and 3/3 source-and-test C caught, independently recounted and audited. The bounded outcome was **Verified with accepted exceptions**.
- Fifteen minor scoring-tool findings remain open and deferred. Check the LOC-01 Cargo layout before scoring. On 9 December the owner accepted the 4 December J1 and J3/J4 results without an independent recount for this ARC-03 closeout only. J1 was caught, J3 was inapplicable after the owner-approved rule and fix, and J4 was caught. Any future verification of these paths requires an independent recount under ADR-0017. [Owner rationale and limits](../verification/2026-11-29/REPORT-2026-12-09.md#owner-exception-for-the-4-december-recounts). The historical gate catch-name disagreement and unrecounted timing remain recorded. GitHub main and development agreed on 9 December at Engine 581f23c, Platform ac9ea2d and VS Code fdce6d3. Owner review, required green checks, merges and promotion of the tested cleanup candidates and final documentation are outstanding.

## Related records

- [ADR-0009](0009-multi-repository-architecture.md) (repositories), [ADR-0010](0010-engine-clean-architecture-layering.md) (layers), [ADR-0013](0013-branch-promotion-and-rule-ownership.md) (branches and rule files), [ADR-0014](0014-engine-run-model-and-quality-targets.md) (quality targets), [ADR-0015](0015-typescript-semantic-analysis.md) (the analyzer), [ADR-0016](0016-unified-graph-and-evidence-precedence.md) (the graph)
- Traceable Implementation Plan v1.2: ARC-03, and the verification of each code work item from LOC-01 on
