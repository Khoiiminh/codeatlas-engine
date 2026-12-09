# ARC-03 four high-severity findings: attempted review, 6 December 2026

**Outcome: Inconclusive. Work status of ARC-03: In Review.**

The fresh review could not meet its sealed isolation requirement. The actual
transcript shows that the runtime automatically supplied root AGENTS.md, including
historical author results, before the reviewer began. This happened despite
`fork_turns=none` and instructions restricting reads to the supplied folder.
The coordinator interrupted the agent. **Its partial review and test activity are
void: no finding closure, pass, fail or independent tally is accepted from them.**

This attempt changes no original severity and resolves none of D01, D02, F01 or
K01. It does not settle the other 55 findings, J5, A/C access disputes, recount
disagreements, missing gate scoring, live GitHub evidence or any LOC-01 condition.

## Authorization and scope

The owner answered "Yes, please" to a maximum 45-minute targeted review of the
four high-severity findings, using fresh GPT-6.2 Astra and GPT-6.1 Terra agents.
Preparation, audits and document updates were included; code fixes, mutation
scoring, Git/GitHub changes and LOC-01 were excluded. It was Sunday; no weekday
exception was needed. Full scope is in [scope.md](scope.md).

Clock start: 06:05:33 UTC / 13:05:33 +07:00. Hard stop: 06:50:33 UTC / 13:50:33
+07:00. The first reviewer tool action was 06:08:35.643 UTC. The isolation problem
was detected at about 06:11 UTC and the reviewer was interrupted. Document updates
were completed within the approved limit, as recorded in the private work record.
The unused time authorizes neither a replacement agent nor an extra round.

## Roles and evidence

| Role | Model | Actual activity |
|---|---|---|
| Historical production author | Claude Opus 5.5 | No activity in this run |
| Coordinator and documentation author | GPT-6.2 Sol, confirmed by runtime metadata | Prepared inputs, audited actual transcript, interrupted reviewer, recorded limitation |
| Reviewer | GPT-6.2 Astra, confirmed in actual turn metadata | Started with unwanted injected context; partial work invalid |
| Recounter | GPT-6.1 Terra, approved but not launched | No valid reviewer results to recount |

The two planned verification models share OpenAI's provider and model family and
may share blind spots. Neither model was substituted for an earlier Claude role.
The saved default recounter model was not used because it conflicts with the
current documentation author's model. No Fable model was started.

[The source index](source-copy.json) identifies 33 copied files and their exact
SHA-256 hashes; [the input seal](sealed-inputs.sha256) covers 42 prepared inputs.
All sealed inputs remained unchanged at audit. Git base commits are in the scope;
the copied files include uncommitted work. These hashes do not identify live GitHub
state, and this run makes no assertion about a remote commit or effective settings.

## Transcript audit and invalidation

[audit.json](audit.json) records the actual model, first tool action, sanitized
tool actions, hashes of the injected context and raw transcript, and why the role
is invalid. The raw transcript is retained privately on D:, outside the repository;
it is not edited or published. The audit has actual tool calls, not only a
reviewer's self-report. Instructions and folders alone did not isolate startup
context. No outside source-file read was identified in the recorded shell actions;
the disallowed material was already present in the model's starting context.

The reviewer inspected copied source and ran a subset of existing gate tests in
the three copies. It saved logs and partial disposition data. Those are retained
in the private reviewer folder, but **none of their results count** after this
invalidation. No totals, closure decisions or successful checks are imported into
the finding register. A Terra recount was not started, and no replacement agent,
judge, extra review or re-run was launched.

A preparation CLI help command also attempted a C: helper directory despite D:
TEMP settings. The attempt was denied; that CLI was not used to run any role.
The explicitly created review inputs, work, output and audit copies are on D:.
The pre-existing application-managed session transcript was read for audit and
copied to D:. The CLI attempt was a preparation mistake: its helper path had not
been redirected successfully. This report does not claim that no partial helper
file was created. Any inspection and owner-approved cleanup is separate work.

## What remains

All four high-severity findings still need a valid closure assessment. The previous
[dated ARC-03 draft](../2026-11-29/REPORT-2026-12-06.md) and its
[59-finding register](../2026-11-29/FINDINGS-2026-12-06.md) remain unchanged.
Other earlier evidence and failed outcomes are unchanged. No exception has been
requested or accepted for counting this contaminated attempt.

**Recommendation:** establish a clean launch method that demonstrably omits the
author-result context before authorizing another review attempt. A new launcher
implementation requires a new chat and the owner's instruction. Alternatively,
the owner could consider a narrowly stated exception for specified context, with
the risk recorded; this report recommends clean isolation and grants no exception.
No replacement run begins without the owner's explicit scope and time approval.
