# Decision on H01 (verbatim report of the deciding agent, Fable)

The agent saw both positions as X (the finder) and Y (the author), without names, and the
author's experiment. It used no tools.

---

**Overall:** Y is right that neither of X's fixes should be made as proposed, but Y's `if: false` experiment does not prove what Y claims. The fingerprint should stay, with one optional hardening. I ran nothing; this is reasoning from the material given.

## 1. X's problem description: real symptom, wrong cause

- **Symptom is real.** A resolved thread is invalidated although the pull request's own `+`/`-` lines are identical.
- **Cause is wrong.** In X's example the head file now contains the two new lines, so the head blob id in `content` changes too. Y's first experiment shows this (13eb… → 37ce…). Removing `patch` entirely would still open a new thread.
- **"Every rebase" is overstated.** It happens only when `development` changed a critical file that the pull request also changes, anywhere in that file, and the branch is then updated. If the base did not touch those files, both blob and patch are unchanged and the thread stays valid.

## 2. Option 1 (base blob id instead of `patch`): no reduction, slightly stricter

- **No reduction in X's example.** Both blobs change (ac98… → 1725…), so a new thread still appears. Y is right.
- **No reduction anywhere realistic.** The patch is determined by the base and head blobs, so identical blobs give an identical patch.
- **It misses nothing the current fingerprint notices**, for the same reason. This holds provided that renames use the previous path in the merge base, and added files use a fixed "none" value.
- **Head same, base changed.** If the base reverts or adopts the change, both the current fingerprint and option 1 notice it (patch changes; base blob changes).
- **Files with no `patch`** (binary or too large). Here option 1 is stricter than today. Today only the head blob and line counts cover such a file. If the head is unchanged and the base changes with equal counts, the current fingerprint matches although the pull request's effect differs. Option 1 catches this.

So option 1 fails X's goal, but Y's "never make it" overlooks that it closes a narrow gap.

## 3. Option 2 (`+`/`-` lines only): useless or unsafe, depending on the reading

- **Reading A: replace only `patch`, keep `content`.**
  - Y's counterexample fails. The job-a and job-b variants have different head blobs, so the fingerprints differ. Y hashed only the `+`/`-` lines, not the full fingerprint; that is the flaw in Y's second experiment.
  - Option 2 then removes no repeated reviews, because the head blob still changes on update.
  - It is slightly weaker than today. With the head unchanged, the base can move a duplicated line (base had `if: false` on job-b, later has it on job-a). The `+` lines, counts and head blob are then identical, but the pull request now disables a different job. Today's context lines catch this.
- **Reading B: also drop the head blob.** Repeated reviews disappear, but Y's counterexample is fully valid. This is unsafe.

## 4. Verdict: do not relax the fingerprint

No option both reduces repeated reviews and stays safe. Any fingerprint that survives a base change to the same file must ignore the surrounding content, and that content decides what the lines mean.

**Smallest safe change (optional hardening):** add, per critical file, the blob id (with mode) at the previous path in the merge-base tree, or a fixed sentinel when the file is absent there. Keep `patch` and `content`. This invalidates existing resolved threads once, so version the fingerprint.

**Document:**
- A new thread appears whenever `development` changes a critical file the pull request also changes, and the branch is updated.
- This is intentional: the merged result of a critical file is new.
- The reviewer should re-read the thread's diff, not resolve it blindly.
- Advice: keep pull requests on critical files small, and merge them in sequence.
