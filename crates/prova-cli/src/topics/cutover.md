# cutover — from an existing harness to prova, one part at a time

A repository with tests already has a harness: `make` targets, shell scripts its CI calls, Playwright,
Chainsaw, pytest, bats. Cut over in five stages, as an interview: at each gate, show the person what
you found and ask before you go on. The old harness keeps running until the last stage.

## 1. Survey: what runs today

Find every entry point CI runs, and what each one calls: the workflow's `run:` steps, the `make`
targets they name (`make -pn <target>` shows the recipe), the scripts those call, and test-runner
configs (`playwright.config.*`, `chainsaw-test.yaml`, `pytest.ini`). List them as **parts**: one part
per thing that can pass or fail on its own. Ask: is this the whole harness, and which parts gate a merge?

## 2. Inventory: what each part asserts

Read each part and write down what it actually checks, not what its name says. A part that only
exits 0 (a `make deploy` whose recipe never inspects anything) asserts that it ran, not that it
worked (`prova learn effect`). Write each check as a claim: one sentence in a design doc, anchored
`<!-- claim: id -->` (`prova learn claims`). For a part that asserts nothing, the claim says what it
should assert. `prova owed` now lists them all as UNPROVEN: that list is the cutover's work.

## 3. Scaffold beside it

`prova init project` in the repository renders a package beside the harness, touching none of it
(`prova learn init`). Point it at the docs: a `[[specs.source]]` naming their directory.

## 4. Port, part by part, running both

For each part: a proof that `covers` its claims and asserts the effect by value. Until they have
agreed for a while, the proof also runs the old part, so one run gives both verdicts:

```lua
prova.test("the report lists every order", { covers = "docs/design/report.md#lists-orders" }, function(t)
  local old = shell.run({ "make", "check-report" })        -- the old part's verdict
  t:expect(old.code, "the old harness disagrees:\n" .. old.stdout):equals(0)
  t:expect(report_rows()):equals(orders_in_db())          -- the effect, against its source
end)
```

Then prove they agree on a broken system too: a `falsified_by` that breaks the step must turn the
proof red (`prova learn falsify`). A tool that drives one step well (Chainsaw applying manifests,
Playwright driving a browser) can stay as that step: the proof calls it through `shell.run` and
asserts what it left behind, and prova takes over every later step.

## 5. Retire

A part retires when its claims are covered by proofs that passed, `prova owed` lists none of them,
and `prova attest` is green in CI. Delete the old part, its CI step and its `shell.run` from the
proof, in one change, and run again: still green, still attested. When the last part is gone, CI
runs `prova` and `prova attest` and nothing else.

Over MCP the interview is the same: `learn { topic = "cutover" }`, then `owed`, `run` and `attest`
at each stage.

See also: `prova learn claims` (anchoring a check) · `prova learn effect` (what to assert) ·
`prova learn falsify` (seeing a proof fail) · `prova learn init` (scaffolding beside the harness)
