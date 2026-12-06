# Critical review

Nobody can read every line of a large pull request carefully. This gate picks out the changes a person **must** read, says why they matter and what to check, and blocks merging until someone confirms each one ([ADR-0017](https://github.com/Khoiiminh/codeatlas-engine/blob/development/docs/adr/0017-independent-verification-and-critical-review.md)).

This file, `gate.mjs`, `gate.test.mjs` and the workflows `critical-review.yml`, `branch-rules.yml` and `branch-policy.yml` are identical in `codeatlas-engine`, `codeatlas-platform` and `codeatlas-vscode`. Change them together. Only `rules.json` differs.

## Reviewing a pull request

1. Open the pull request against `development`. GitHub suggests `main`, and the check `critical-review` fails until you change it. For each critical area the pull request changes, such as "CI, branch rules and permissions" or "Core rules", the check opens one thread that lists the files to read and the questions to answer.
2. Read those changes yourself. If something is wrong, or you don't understand it, reply in the thread and leave it open. If you reopen a thread after the check has passed, select **Re-run jobs** again: reopening it doesn't take the pass back. For the same reason, leave auto-merge off.
3. When you are satisfied, select **Resolve conversation**. After the last thread, open the check `critical-review` and select **Re-run jobs**. It passes only when someone listed in `reviewers` in `rules.json` has resolved every thread. If anyone else resolves one, or it is deleted, the check asks again.
4. If an area changes again, it gets a new thread, and an older one that is still open is deleted (or marked out of date, if someone replied to it). So a thread always stands for exactly the changes it shows. Its review id changes with them: if it isn't the id you saw when you read the changes, read them again. A thread that anyone has edited doesn't count. Changes elsewhere don't affect it.

**An AI assistant must not resolve these threads**, and neither must a script. They record that a person has read the changes.

Dependabot's pull requests need one extra step: the first run fails, because GitHub only lets a run that Dependabot starts read. Edit the pull request's title to start a run as yourself.

You can preview the reading list before opening a pull request, including changes you haven't committed. It uses your copy of the rules, and shows a renamed file as one removed and one added:

```sh
node .github/critical-review/gate.mjs report
```

To list every critical file in the repository, for example for a first review of existing code:

```sh
node .github/critical-review/gate.mjs list
```

## What counts as critical

`rules.json` groups files into areas, each with a reason and questions for the reviewer. Its patterns mean the same as in `CODEOWNERS`: `/folder/` is a folder and everything below it, `/folder/file.ext` is one file, `file.ext` is a file of that name anywhere, and `*` stands for any part of one name.

- A file can be in several areas. An area beats `ordinary`.
- **A file that nothing matches is critical** ("Files nobody has classified yet"), so a new component is never skipped. Nothing in `.github/` can be ordinary, and `ordinary` lists single files, never folders or `*`.
- A renamed file counts under its old and new names.
- A review covers the exact mode and content of an area's files, before and after, and their differences. If another pull request changes one of these files, the merged file is new once you update your branch, so it needs a new review, even if your own lines are the same. Read it again rather than resolving it from memory. To avoid repeated reviews, keep pull requests that change critical files small, and merge them one at a time.
- `"newFiles": "ordinary"` ignores files that are new in the pull request, in that area only. Existing tests use it, because a new test cannot weaken an old one.

The required check `architecture` fails if:

- a file is not classified, a pattern matches no file, or a critical file has no owner in `CODEOWNERS`;
- a job in `ci.yml` is neither in the `needs` of `ci-ok` nor in `optionalJobs`, or `ci-ok` differs from the version in `gate.mjs`;
- a required check is reported by no job, or by more than one, in any workflow;
- any workflow uses `continue-on-error`.

That check comes from the pull request itself, so a reviewer must still read changes to workflows. `critical-review` does not.

**The gate uses `main`'s copy of everything here.** Move `main` forward straight after merging a change to this folder. Then start a new run on each open pull request, by pushing to it, editing its title or selecting **Re-run jobs**: it was judged by the old rules. Every run, and every re-run, uses the newest `main`. Only the workflow file itself stays as it was when a run first started.

## Branch rules

Branch rules are GitHub settings, so no pull request shows a change to them. `branchRules` in `rules.json` records the rules we expect. `critical-review` compares it with the live rules on every pull request, and the workflow `branch-rules` does so every day. Live rules may be stricter than this file, but not weaker.

**To relax a rule on purpose,** change `rules.json`, merge it and move `main` forward, and only then change the setting. **To tighten a rule,** change the setting first.

**To rename or remove a required check,** use two pull requests:

1. Remove the old name from `checks` in `rules.json`, merge that, and move `main` forward. Then remove the old name from both rulesets.
2. Rename the job, add its new name to `checks`, merge that, and add the new name to both rulesets. Then move `main` forward.

Check by hand, whenever someone joins or leaves and at least once a quarter:

- **Who can bypass each ruleset.** GitHub shows this only to administrators, so the gate can't check it. `protect-development` should have no bypass, and `protect-main` only the person who moves `main` forward.
- **That the Actions policy from the setup below is still there, and covers only `critical-review.yml`.** The gate can't see it.
- **That the `Branch rules` workflow is still on and ran today.** GitHub turns off scheduled workflows after 60 days without activity in the repository.

## One-time setup (repository owner)

Do this in each repository, after these files reach `main`:

1. **Allow the trigger.** The gate runs on `pull_request_target`, so a pull request can't change the check that judges it. From 2 December 2026, GitHub blocks that event in public repositories unless a policy allows it. Go to **Settings > Actions > Policies** and create an active policy that targets only `.github/workflows/critical-review.yml` and allows only the event `pull_request_target`. Then check that other workflows still can't use that event. If GitHub's default policy no longer covers them, add a second policy for every other workflow that leaves this event out.
2. **Test it with a throwaway pull request** into `development` that changes one comment in a critical file:
   - A thread appears, and `critical-review` fails. Until step 3 it also says that `ci-ok` and `critical-review` are not required.
   - If you can, also try a binary file, a renamed file and a deleted file. GitHub does not say which files it takes comments on.

   Leave the pull request open.
3. **Require the checks.** In **Settings > Rules > Rulesets**, add `critical-review` and `ci-ok` (source: GitHub Actions) to both `protect-development` and `protect-main`. Keep `source-branch` in `protect-main`. GitHub offers a check only after it has run. Until this step is done, `critical-review` and `branch-rules` fail and say what is missing.
4. **Finish the test** on the same pull request, and close it without merging:
   - After you resolve every thread and select **Re-run jobs**, `critical-review` passes.
   - After you push another change to the critical file, a new thread with another review id appears, and it fails again.
   - After you change the base to `main`, it fails because of the base branch.
5. **Protect against pull requests from forks.** In **Settings > Actions > General**, require approval for all external contributors. Before you approve a run or merge, check that the pull request adds no workflow, and that the passing `critical-review` belongs to the workflow **Critical review**.

Never require `critical-review` before step 1 works: it could not pass, and nothing could be merged.

## If the gate itself is broken

A pull request that repairs the gate is judged by the broken copy on `main`. If that copy fails every pull request, only the owner can get out of it:

1. Remove `critical-review` from `protect-development`. `branch-rules` reports this until step 3.
2. Merge the repair, read every line of it, and move `main` forward.
3. Add `critical-review` back, and check that it passes on the next pull request.

## Limits

- The gate proves that someone resolved each thread, not that they read the changes carefully. With one maintainer, that person is also the author. When a second maintainer joins, also require an approval and a code owner's review (see the notes in `CODEOWNERS`).
- GitHub starts no run when a thread is resolved, so the check looks at who resolved it only when it runs again. It can't tell a reviewer from an AI assistant that uses the reviewer's account, so never give an assistant that account or its tokens.
- It knows reviewers by their GitHub login. If a reviewer renames or deletes their account, take the old name out of `reviewers` at once, before someone else can use it.
- It reads the whole file lists of the head commit and the merge base. GitHub cuts such a list off at 100,000 files, and then the check fails on every pull request.
- It can still be got around on purpose. GitHub knows a required check only by its name, so a workflow in a pull request, also one from a fork, can report a check with the same name. Before you merge, check that the result belongs to the workflow **Critical review**. The gate is there to stop mistakes and unreviewed AI changes, not a malicious maintainer. Changes to workflows always need a review.
