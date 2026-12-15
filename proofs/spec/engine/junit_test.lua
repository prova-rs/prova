--- The verdict-ingestion seam (docs/design/verifiers.md), proven black-box: `junit.load` parses
--- the lingua franca into named cases, `junit.verify` conducts a deputy and adopts its verdict
--- (freshness-gated, vacuity-refusing), the ingested cases land in the run record as the deputed
--- account, and `prova attest junit:<suite>#<case>` answers against it.

-- A surefire-shaped document: 1 pass, 1 failure (with entities), 1 skip.
local MIXED_XML = [[<?xml version="1.0" encoding="UTF-8"?>
<testsuite name="com.acme.OrderTest" tests="3" failures="1" skipped="1" time="0.31">
  <testcase name="drains" classname="com.acme.OrderTest" time="0.10"/>
  <testcase name="rejects" classname="com.acme.OrderTest" time="0.12">
    <failure message="expected 400 &amp; got 500" type="AssertionError"/>
  </testcase>
  <testcase name="windows only" classname="com.acme.OrderTest" time="0">
    <skipped/>
  </testcase>
</testsuite>]]

local GREEN_XML = [[<testsuite name="com.acme.GreenTest" tests="1">
  <testcase name="holds" classname="com.acme.GreenTest" time="0.01"/>
</testsuite>]]

local scratch = prova.fixture("junit-scratch", Scope.Test, function(ctx)
  return ctx:tempdir()
end)

prova.test("junit.load parses the stable core into named cases, never a blob", {
  covers = "docs/design/verifiers.md#ingest-structured",
  proves = "structured sub-verdicts are the difference between federating a deputy and grepping its stdout",
}, function(t)
  local dir = t:use(scratch)
  fs.write(dir .. "/results.xml", MIXED_XML)
  local report = junit.load(dir .. "/results.xml")
  t:expect(report.total):equals(3)
  t:expect(report.passed):equals(1)
  t:expect(report.failed):equals(1)
  t:expect(report.skipped):equals(1)
  t:expect(report.cases[1].suite):equals("com.acme.OrderTest")
  t:expect(report.cases[1].name):equals("drains")
  t:expect(report.cases[1].outcome):equals("passed")
  -- Entities decode — the message reaches the account as the deputy meant it.
  t:expect(report.cases[2].message):equals("expected 400 & got 500")
end)

-- nextest's shape for an `assert_eq!` that failed: the header in the message, the panic's words in the output.
local PANIC_XML = [[<testsuites><testsuite name="agora">
  <testcase name="read_plane" classname="agora"><failure message="thread 'read_plane' panicked at src/read_plane_tests.rs:93:5:" type="test failure with exit code 101"/>
    <system-err>thread 'read_plane' panicked at src/read_plane_tests.rs:93:5:
assertion `left == right` failed: the read answers its own rows
  left: Unclear("reach timed out after 5s")
 right: Rows(3)
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace</system-err>
  </testcase>
</testsuite></testsuites>]]

prova.test("a deputed panic keeps its whole message, every line the assert said", {
  proves = "ergon:E/prova-deputed-panic-message: the record kept only 'panicked at file:line' and the panic's first line, so what an assert_eq! compared (the read's actual answer) was lost to every triage; read through the subject",
}, function(t)
  local dir = t:use(scratch)
  fs.write(dir .. "/nextest.xml", PANIC_XML)
  local r = shell.run({ prova.bin, "eval", 'return junit.load("' .. dir .. '/nextest.xml").cases[1].message' })
  t:expect(r.code, r.stderr):equals(0)
  t:expect(r.stdout):contains("panicked at src/read_plane_tests.rs:93:5: assertion `left == right` failed")
  t:expect(r.stdout, "what the assert compared is kept"):contains('left: Unclear("reach timed out after 5s")')
  t:expect(r.stdout):contains("right: Rows(3)")
  t:expect(r.stdout, "the runtime's note is not the message"):never():contains("RUST_BACKTRACE")
end)

prova.test("junit.verify adopts the verdict loudly, with the deputed cases' own names", {
  covers = "docs/design/verifiers.md#verifier-falsifiable",
  proves = "the negative control: a facet proven only on green fixtures is a rubber stamp — this drives the deputy red and asserts the facet surfaces it",
}, function(t)
  -- A nested sandbox whose proof conducts a fake deputy: the "runner" just copies a RED
  -- fixture into place, exactly the shape of `mvn test` writing surefire reports.
  local root = t:use(scratch)
  local proj = root .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/fixtures.xml", MIXED_XML)
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/deputy_test.lua", [[
prova.test("the deputy's suite holds", function(t)
  junit.verify(t, {
    run = "cp fixtures.xml out.xml",
    results = "out.xml",
    cwd = prova.root,
  })
end)
]])
  local r = shell.run(prova.bin, { cwd = proj, merge_stderr = true })
  t:expect(r.code, "a red deputed case must fail the conducting proof"):never():equals(0)
  t:expect(r.stdout, "the failure names the deputed case"):contains("com.acme.OrderTest#rejects")
  t:expect(r.stdout, "with the deputy's own message"):contains("expected 400 & got 500")
  -- The count is its own line: after the last case it read as that case's message (E 2026-11-14).
  t:expect(r.stdout, "the count never trails a case's message"):never():contains("got 500: expected 0")
  t:expect(r.stdout, "the count says what it counts"):contains("the count of deputed failures")
end)

-- A nextest account: `a::flakes` failed once and passed on its retry, `a::breaks` failed.
local CLAIM_XML = [[<testsuites><testsuite name="k">
  <testcase name="a::flakes" classname="k"><flakyFailure message="first try"/></testcase>
  <testcase name="a::breaks" classname="k"><failure message="boom"/></testcase>
</testsuite></testsuites>]]

prova.test("junit.claim: a flaked case discharges its claim, said FLAKY; a failed one stays red", {
  covers = "docs/design/verifiers.md#claim-discharged-by-cases",
  proves = "D's should flaky-says-what-it-proves: a case that passed on a retry discharges, never silently, and only a red fails the claim. Seen red with flaky read as not passed",
}, function(t)
  local root = t:use(scratch)
  local proj = root .. "/claims"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/out.xml", CLAIM_XML)
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/claims_test.lua", [=[
prova.test("claim flakes", function(t) junit.claim(t, prova.root .. "/out.xml", { "a::flakes" }) end)
prova.test("claim breaks", function(t) junit.claim(t, prova.root .. "/out.xml", { "a::breaks" }) end)
]=])
  local r = shell.run({ prova.bin, "--format", "json" }, { cwd = proj, merge_stderr = true })
  t:expect(r.stdout, "the flaked case's claim holds"):contains('"outcome":"passed","path":"claim flakes"')
  t:expect(r.stdout, "and says it flaked"):contains("discharge it FLAKY")
  t:expect(r.stdout, "the failed case's claim is red"):contains('"outcome":"failed","path":"claim breaks"')
  t:expect(r.stdout, "naming its case"):contains("a::breaks — failed")
end)

-- A nextest-shaped account: each binary its own suite, a lib's and an integration test's, and another package's case of
-- the same name, which never discharges a marker of this one's.
local MARKED_XML = [[<testsuites>
<testsuite name="demo"><testcase name="tests::holds" classname="demo"/><testcase name="tests::holds_on_one_line" classname="demo"/><testcase name="tests::breaks" classname="demo"><failure message="boom"/></testcase></testsuite>
<testsuite name="demo::wire"><testcase name="over_the_wire" classname="demo::wire"/></testsuite>
<testsuite name="other"><testcase name="tests::renamed_since" classname="other"/></testsuite>
</testsuites>]]

local function marked_tree(t, lib)
  local proj = t:use(scratch) .. "/marked"
  fs.mkdir(proj .. "/proofs")
  fs.mkdir(proj .. "/crates/demo/src")
  fs.mkdir(proj .. "/crates/demo/tests")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/out.xml", MARKED_XML)
  -- A list before `name` (authors, keywords) is still the [package] section.
  fs.write(proj .. "/crates/demo/Cargo.toml", '[package]\nauthors = ["a"]\nname = "demo"\nversion = "0.1.0"\n\n[dependencies]\nname = "not-this"\n')
  fs.write(proj .. "/crates/demo/src/lib.rs", lib)
  fs.write(proj .. "/crates/demo/tests/wire.rs", "// claim: a-thing-holds\n#[test]\nfn over_the_wire() {}\n")
  fs.write(proj .. "/proofs/claims_test.lua", 'junit.claims(prova.root .. "/out.xml", { doc = "SPEC.md" })\n')
  local r = shell.run({ prova.bin, "--format", "json" }, { cwd = proj, merge_stderr = true })
  return r.stdout
end

prova.test("junit.claims: a claim is bound by a marker beside its test, one claim per anchor, in its package's suites", {
  covers = "docs/design/verifiers.md#claim-marked-beside-its-test",
  proves = "a change adds or drops a claim's binding with its test, never by editing one shared list (13 of 21 bounces "
    .. "in one file). Seen red with the suite unchecked (another package's case discharged it) and with markers unread",
}, function(t)
  local out = marked_tree(t, table.concat({
    "#[cfg(test)]", "mod tests {", "    // claim: a-thing-holds", "    #[test]", "    fn holds() {}", "",
    "    #[tokio::test(flavor = \"multi_thread\")]", "    // claim: OTHER.md#it-breaks", "    async fn breaks() {}", "",
    "    // claim: was-renamed", "    #[test]", "    fn renamed_since() {}", "",
    "    // claim: floats", "", "    #[test]", "    fn after_a_blank() {}", "",
    "    // claim: SPEC.md#it-breaks", "    #[test] fn holds_on_one_line() {}", "}", "" }, "\n"))
  t:expect(out, "two markers, a lib's and an integration test's, discharge one claim")
    :contains('"outcome":"passed","path":"claim a-thing-holds — spoken for by its unit tests"')
  t:expect(out, "a red case fails its claim, named by its doc where that isn't the proof's own")
    :contains('"outcome":"failed","path":"claim OTHER.md#it-breaks — spoken for by its unit tests"')
  t:expect(out, "the same anchor in the proof's own doc is a claim of its own name, its fn read after an attribute on its line")
    :contains('"outcome":"passed","path":"claim it-breaks — spoken for by its unit tests"')
  t:expect(out, "the fn after an attribute on one line is bound, so it isn't said to bind no fn")
    :never():contains("lib.rs:20: the marker binds no fn")
  t:expect(out, "naming the case"):contains("tests::breaks — failed")
  t:expect(out, "a test renamed in the account is red, never discharged by another package's case")
    :contains('"outcome":"failed","path":"claim was-renamed — spoken for by its unit tests"')
  t:expect(out, "said missing, with its marker"):contains("demo renamed_since (crates/demo/src/lib.rs:11) is missing from the account")
  t:expect(out, "a marker that binds no fn is red by file and line")
    :contains("crates/demo/src/lib.rs:15: the marker binds no fn")
end)

prova.test("junit.claims: a claim says the doc it covers, from its marker or the proof's default", {
  covers = "docs/design/verifiers.md#claim-marked-beside-its-test",
}, function(t)
  local proj = t:use(scratch) .. "/marked"
  marked_tree(t, "// claim: OTHER.md#elsewhere\n#[test]\nfn holds() {}\n")
  local function covering(claim)
    return shell.run({ prova.bin, "--covering", claim, "--list" }, { cwd = proj, merge_stderr = true }).stdout
  end
  t:expect(covering("OTHER.md#elsewhere"), "the marker's own doc, in its name"):contains("claim OTHER.md#elsewhere")
  t:expect(covering("OTHER.md#elsewhere"), "and only it"):never():contains("claim a-thing-holds")
  t:expect(covering("SPEC.md#a-thing-holds"), "the proof's default"):contains("claim a-thing-holds")
end)

prova.test("deputed cases are never nodes: one conducting proof, not N test-shaped impostors", {
  covers = "docs/design/verifiers.md#deputed-not-nodes",
  proves = "the deputy owns selection and re-runs; prova owns the account — the same separate-account lesson reminders taught",
}, function(t)
  local root = t:use(scratch)
  local proj = root .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/fixtures.xml", GREEN_XML)
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/deputy_test.lua", [[
prova.test("the deputy's suite holds", function(t)
  junit.verify(t, { run = "cp fixtures.xml out.xml", results = "out.xml", cwd = prova.root })
end)
]])
  local l = shell.run(prova.bin .. " tests", { cwd = proj, merge_stderr = true })
  t:expect(l.stdout):contains("the deputy's suite holds")
  t:expect(l.stdout, "deputed cases are not collectible"):never():contains("GreenTest")
  local r = shell.run(prova.bin, { cwd = proj, merge_stderr = true })
  t:expect(r.code, r.stdout):equals(0)
  t:expect(r.stdout, "the tally counts the conducting proof alone"):contains("1 passed, 0 failed")
end)

prova.test("ingested cases land in the record with provenance; attest answers deputed addresses", {
  covers = "docs/design/verifiers.md#deputed-in-record",
  proves = "'the deputy passed' becomes checkable case by case, from the same file attest already reads",
}, function(t)
  local root = t:use(scratch)
  local proj = root .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/fixtures.xml", GREEN_XML)
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/deputy_test.lua", [[
prova.test("the deputy's suite holds", function(t)
  junit.verify(t, { run = "cp fixtures.xml out.xml", results = "out.xml", cwd = prova.root })
end)
]])
  local r = shell.run(prova.bin, { cwd = proj, merge_stderr = true })
  t:expect(r.code, r.stdout):equals(0)
  local recorded = json.decode(fs.read(proj .. "/.prova/var/last-run.json"))
  t:expect(#recorded.deputed):equals(1)
  t:expect(recorded.deputed[1].verifier):equals("junit")
  t:expect(recorded.deputed[1].suite):equals("com.acme.GreenTest")
  t:expect(recorded.deputed[1].outcome):equals("passed")
  t:expect(recorded.deputed[1].file, "provenance rides along"):contains("out.xml")
end)

prova.test("a skipped deputed case keeps the reason a Playwright report gives as its skip property", {
  covers = "docs/design/verifiers.md#deputed-in-record",
  proves = "an adopter's release gate: Playwright writes test.skip's reason as <property name=\"skip\">, not on <skipped>, so the record's skipped rows said nothing about why",
}, function(t)
  local root = t:use(scratch)
  local proj = root .. "/pw"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/pw.xml", [[
<testsuites><testsuite name="users.spec.ts" tests="2" skipped="1">
<testcase name="[admin] Users › opens the sheet" classname="users.spec.ts" time="1.2"></testcase>
<testcase name="[admin] Users › selects two rows" classname="users.spec.ts" time="0.1">
<properties><property name="skip" value="Fewer than two users to select"></property></properties>
<skipped></skipped>
</testcase>
</testsuite></testsuites>
]])
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/deputy_test.lua", [[
prova.test("the deputy's suite holds", function(t)
  junit.verify(t, { run = "cp pw.xml out.xml", results = "out.xml", cwd = prova.root })
end)
]])
  local r = shell.run(prova.bin, { cwd = proj, merge_stderr = true })
  t:expect(r.code, r.stdout):equals(0)
  local recorded = json.decode(fs.read(proj .. "/.prova/var/last-run.json"))
  local skipped
  for _, d in ipairs(recorded.deputed) do
    if d.outcome == "skipped" then skipped = d end
  end
  t:expect(skipped, "the skipped case is in the record"):never():equals(nil)
  t:expect(skipped.name):equals("[admin] Users › selects two rows")
  t:expect(skipped.message, "why it was skipped"):equals("Fewer than two users to select")
end)

-- A real Playwright 1.66 JSON report: two projects, retries 1, a test that failed then passed on retry, one
-- skipped with a reason, one that failed every try (its messages keep Playwright's ANSI colour codes). Trimmed of
-- stacks and snippets, its paths scrubbed. Its JUnit, written by the same run, named these cases exactly so.
local PLAYWRIGHT_JSON = prova.root .. "/proofs/spec/engine/playwright-1.66-report.json"

prova.test("junit.load reads Playwright's JSON report, its retry flakes said flaky, under its JUnit names", {
  covers = "docs/design/verifiers.md#playwright-json",
  proves = "an adopter's release gate: Playwright's JUnit writes a pass on retry as a plain pass, so a gate reading it never saw a flake",
}, function(t)
  local dir = t:use(scratch)
  fs.write(dir .. "/report.json", fs.read(PLAYWRIGHT_JSON))
  local report = junit.load(dir .. "/report.json")
  t:expect(report.total):equals(10)
  t:expect(report.passed):equals(4)
  t:expect(report.flaky, "the retry pass, in each project"):equals(2)
  t:expect(report.failed):equals(2)
  t:expect(report.skipped):equals(2)
  local by = {}
  for _, c in ipairs(report.cases) do by[c.name] = c end
  for _, name in ipairs({
    "[admin] top level", "[member] top level",
    "[admin] Users › Bulk › passes plainly", "[member] Users › Bulk › passes plainly",
  }) do
    t:expect(by[name], name):never():equals(nil)
    t:expect(by[name].outcome, name):equals("passed")
    t:expect(by[name].suite, "the spec's file, as JUnit's classname"):equals("users.spec.ts")
  end
  t:expect(by["[admin] Users › Bulk › fails once then passes"].outcome):equals("flaky")
  t:expect(by["[admin] Users › Bulk › fails once then passes"].message, "the failure it recovered from")
    :equals("first try fails")
  t:expect(by["[member] Users › Bulk › fails every try"].outcome):equals("failed")
  t:expect(by["[member] Users › Bulk › fails every try"].message, "the error's first line, no ANSI")
    :equals("two is not three")
  t:expect(by["[admin] Users › Bulk › skipped with a reason"].outcome):equals("skipped")
  t:expect(by["[admin] Users › Bulk › skipped with a reason"].message):equals("Fewer than two users to select")
end)

-- A real Playwright 1.66 JSON report of a run whose globalSetup threw: no suites at all, the failure only in the
-- report's top-level `errors` (a spec that fails to import lands there too). Its paths scrubbed.
local PLAYWRIGHT_SETUP_ERROR = prova.root .. "/proofs/spec/engine/playwright-1.66-global-setup-error.json"

prova.test("a Playwright run that failed outside any test is red by value, never fewer cases all green", {
  covers = "docs/design/verifiers.md#playwright-json",
}, function(t)
  local root = t:use(scratch)
  fs.write(root .. "/report.json", fs.read(PLAYWRIGHT_SETUP_ERROR))
  local report = junit.load(root .. "/report.json")
  t:expect(report.total, "the setup's failure is a case"):equals(1)
  t:expect(report.errors):equals(1)
  t:expect(report.passed):equals(0)
  local case = report.cases[1]
  t:expect(case.name, "named where it was thrown"):equals("Playwright error at global-setup.ts:1")
  t:expect(case.outcome):equals("error")
  t:expect(case.message, "the error's first line"):equals("database seed refused: connection reset")
  -- A gate verifying it (its deputy writes the report) is red, the setup's failure named.
  local proj = root .. "/pw-setup"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/setup.json", fs.read(PLAYWRIGHT_SETUP_ERROR))
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/gate_test.lua", [=[
prova.test("the gate", function(t)
  junit.verify(t, { run = "cp setup.json report.json", results = "report.json" })
end)
]=])
  local run = shell.run({ prova.bin }, { cwd = proj, merge_stderr = true, timeout = "60s" })
  t:expect(run.code, run.stdout):equals(1)
  t:expect(run.stdout, "the cause is said"):contains("database seed refused: connection reset")
end)

prova.test("a claim bound by JUnit name holds over Playwright's JSON, a retry flake said FLAKY in the record", {
  covers = { "docs/design/verifiers.md#playwright-json", "docs/design/verifiers.md#claim-discharged-by-cases" },
}, function(t)
  local root = t:use(scratch)
  local proj = root .. "/pw-claims"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/report.json", fs.read(PLAYWRIGHT_JSON))
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/claims_test.lua", [=[
local r = prova.root .. "/report.json"
-- What a gate's verify does after loading: files every case into the run's deputed account.
prova.test("the gate files its cases", function(t) junit.ingest(junit.load(r)) end)
prova.test("story holds", function(t) junit.claim(t, r, { "[admin] Users › Bulk › fails once then passes", "[admin] top level" }) end)
prova.test("story breaks", function(t) junit.claim(t, r, { "[member] Users › Bulk › fails every try" }) end)
]=])
  local run = shell.run({ prova.bin, "--format", "json" }, { cwd = proj, merge_stderr = true })
  t:expect(run.stdout, "the flaked case's claim holds"):contains('"outcome":"passed","path":"story holds"')
  t:expect(run.stdout, "and says it flaked"):contains("discharge it FLAKY")
  t:expect(run.stdout, "a case red on every try fails its claim"):contains('"outcome":"failed","path":"story breaks"')
  local recorded = json.decode(fs.read(proj .. "/.prova/var/last-run.json"))
  local outcomes = {}
  for _, d in ipairs(recorded.deputed or {}) do outcomes[d.name] = d.outcome end
  t:expect(outcomes["[admin] Users › Bulk › fails once then passes"], "the record keeps the flake"):equals("flaky")
end)

prova.test("`prova attest junit:<suite>#<case>` gates on the deputed account", {
  covers = "docs/design/verifiers.md#attest-deputed",
  proves = "the attestation question, one layer down: a red or absent deputed case attests nothing, one exit code for a pipeline",
}, function(t)
  local root = t:use(scratch)
  local proj = root .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/fixtures.xml", GREEN_XML)
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/deputy_test.lua", [[
prova.test("the deputy's suite holds", function(t)
  junit.verify(t, { run = "cp fixtures.xml out.xml", results = "out.xml", cwd = prova.root })
end)
]])
  shell.run(prova.bin, { cwd = proj, merge_stderr = true })
  local yes = shell.run(prova.bin .. ' attest "junit:com.acme.GreenTest#holds"',
    { cwd = proj, merge_stderr = true })
  t:expect(yes.code, yes.stdout):equals(0)
  t:expect(yes.stdout):contains("attested")
  local no = shell.run(prova.bin .. ' attest "junit:com.acme.GreenTest#imaginary"',
    { cwd = proj, merge_stderr = true })
  t:expect(no.code, "an absent case attests nothing"):never():equals(0)
  t:expect(no.stdout):contains("NOT attested")
end)

prova.test("freshness: a stale artifact is never adopted as this run's evidence", {
  covers = "docs/design/verifiers.md#verify-freshness",
  proves = "ingesting last week's results.xml is the green lie the run-and-ingest motion exists to forbid",
}, function(t)
  local dir = t:use(scratch)
  fs.write(dir .. "/old.xml", GREEN_XML)
  -- Age the artifact past the freshness window, then conduct a "deputy" that writes nothing.
  shell.run("touch -t 202001010000 " .. dir .. "/old.xml", { merge_stderr = true })
  local ok, err = pcall(function()
    junit.verify(t, { run = "true", results = dir .. "/old.xml" })
  end)
  t:expect(ok, "stale results must refuse, not pass"):is_false()
  t:expect(tostring(err)):contains("predates the run")
end)

prova.test("vacuity: zero parsed cases fails — a wrong glob must never read as green", {
  covers = "docs/design/verifiers.md#two-provenances",
  proves = "deputed evidence is held to the observed bar: 'the glob matched nothing' reading green would be the vacuous pass one tool further out",
}, function(t)
  local root = t:use(scratch)
  local proj = root .. "/pkg"
  fs.mkdir(proj .. "/proofs")
  fs.write(proj .. "/prova.toml", '[run]\nproofs = ["proofs"]\n')
  fs.write(proj .. "/proofs/deputy_test.lua", [[
prova.test("the deputy's suite holds", function(t)
  junit.verify(t, { results = prova.root .. "/nowhere/*.xml" })
end)
]])
  local r = shell.run(prova.bin, { cwd = proj, merge_stderr = true })
  t:expect(r.code, "zero cases must fail the conducting proof"):never():equals(0)
  t:expect(r.stdout):contains("zero cases parsed")
end)

prova.test("the binary teaches the seam: `prova learn verifiers` names the contract", function(t)
  local r = shell.run(prova.bin .. " learn verifiers", { merge_stderr = true })
  t:expect(r.code):equals(0)
  t:expect(r.stdout):contains("junit.verify")
  t:expect(r.stdout):contains("deputed")
end)
