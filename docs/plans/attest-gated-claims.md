# A claim proven only where it can run

Status: proposed.

## The gap

Some proofs can only run in certain places, and are skipped everywhere else:

- one gated on a capability, `requires = { "aws" }`;
- one behind a switch, `switch = "live"`.

Such a proof can't both back its claim and stay out of a gate that can't run it:

- With no `covers`, `prova specs backfill` lists it as UNBACKED.
- With `covers`, `prova attest` in a job without the capability says
  `NOT … did not execute (skipped: requires "aws" …)` and exits 1.

The only workaround today is to move the claim to the backlog. That mutes it everywhere: it drops
out of `owed`, out of attest, and out of the record of what the project claims.

`attest --record a --record b` already handles the case where some other job runs the proof: join
that job's record, and the pass there attests the claim. What is left is a gate that knows it will
never run the proof, and has to say so.

## The proposal

1. **A new verdict, GATED.** It applies to a claim whose only missing evidence is proofs this run
   was not allowed to run:
   - a `requires` that wasn't met (a skip whose reason prova wrote as `requires "<cap>" (…)`);
   - a switch that wasn't thrown.

   It names what is missing:

   ```
   GATED  docs/spec.md#live  — a_test › live needs "aws" (unavailable here)
   ```

   A covering proof that failed, was absent, was deselected by a selection, or was skipped for
   any other reason is still NOT. GATED never hides a red.

2. **GATED fails by default.** A gate that can't run a claim's proof hasn't attested it, so
   `prova attest` still exits 1. This follows the never-seen-red rule: the right behaviour is the
   default.

3. **The escape is per run: `prova attest --gated=warn`.** A job that knows it can't run the
   gated proofs reports each GATED claim and does not fail on them. The tally says how many claims
   were left unattested this way: `3 of 4 attested, 1 gated (not run here)`. There is no project
   setting, no claim property and no `[attest]` table. Whether to accept GATED is the job's
   decision, made where the job is defined.

4. **The record says why a leaf was held back by a switch.** Today a switched-off leaf is only in
   `deselected`, which a selection also fills. A new field, `switched_off: [path]`, is defaulted and
   skipped when empty. It is additive, so an older reader skips it. Without it, attest could not
   tell "not thrown" from "not selected", and would have to guess.

5. **The joint form agrees.** `attest --record …` computes GATED per covering proof across all its
   records:
   - a pass in any record still attests the claim;
   - GATED applies only when every record was gated for that proof.

   So a fan-out where one leg has the capability attests the claim, and one where no leg has it
   says GATED.

## What this does not do

- It doesn't make a skip count as a pass. GATED is never ATTESTED, and `--gated=warn` says GATED
  out loud on every run.
- It doesn't change `specs backfill`. A gated proof with `covers` is already backed.
- It doesn't touch the backlog, which stays the muted state for a claim nobody is proving yet.

## Proofs, red first

- A claim covered only by a `requires`-gated proof: `attest` exits 1 with GATED; `--gated=warn`
  exits 0 with GATED and the tally.
- The same claim with a second covering proof that fails: NOT under `--gated=warn`, exit 1.
- A switch-gated proof: GATED. The same proof deselected by `--node`: NOT.
- Two records, one with the capability: ATTESTED. Neither with it: GATED.
- `--gated=fail` behaves as the default does. An unknown value (`--gated=maybe`) is refused with
  exit 78, naming both accepted values.
