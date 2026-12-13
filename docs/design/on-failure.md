# A red test explains itself

A failing test whose report says only `expected "Running", got "Pending"` sends its reader to rerun it by
hand to find out why. Two seams let a test, or the fixture it uses, hand the report what explains a red
while the system that produced it is still standing.

## Attachments

<!-- claim: attach -->
`t:attach(name, text)` or `t:attach(name, { path = p })` copies the text or the file into the run's own
directory at once, `.prova/var/attachments/<run id>/<leaf>/<name>`, and returns the copy's path. Copying
at once means a teardown that removes the source loses nothing. The path is absolute, and the run id is the
record's own, so a record's attachments sit under its run. Text, any bytes that are UTF-8, is redacted as
every artifact is before it is written: a describe or a pod log is where a secret turns up, and the file is
uploaded as a CI artifact. Other bytes are stored as they are. A name is made one safe path segment, each
leaf has its own directory (its readable name plus a short hash of its file and path), and a name a test
already attached is refused by name, never overwritten. One attachment keeps at most its last 10 MiB (a
log ends where it failed) and says on the test's log what it left out.

A run's attachments together hold at most 256 MiB, so a failure loop over many leaves can't fill the host's
disk: past it an attachment is dropped, `t:attach` returns nil, and the test's log says so. A run's
attachments go when its record does: each time a run's record is written, every run's attachments are
removed but the last run's and those of each record kept by id (the newest not-green runs). So
`.prova/var` never grows for good.

Each attachment is reported beside the test's verdict: the record's failure names it (`attachments`, each
`{ name, file }`), the console prints `attached: <name> → <file>` under the failure, the JSON stream sends
an `attachment` event before the test's `node_finished`, and the JUnit case's `<system-out>` carries
`[[ATTACHMENT|<file>]]` after its log lines, the line Jenkins' JUnit attachments read and every other reader
shows as text.

## Diagnostics on failure

<!-- claim: on-failure -->
`ctx:on_failure(fn)` registers `fn` on the context's own scope: a test's, a flow's, a file's or a suite's
(a run-scoped fixture is refused, as for `ctx:defer`, since its value outlives every Lua state). When a
test or a flow step fails, every handler of its test, flow, file and suite scopes runs, innermost first,
before its teardown, each called with the failing test's own context. So a fixture that stands up a
cluster registers once what to gather (its events, a pod's logs), and each failing test that used it gets
that gathered while the cluster is still up, attached and logged on that test. A file's or a suite's
handler answers each failing test in it; a flow's answers each failing step.

A failure's handlers share one budget, nested inside the test's own bound: the smaller of 60 s and what is
left of the test's wall bound. A test its bound stopped has none left, and its handlers have the 60 s alone:
a hung test is when they matter most. A handler still running when the budget ends is cut off, and once it
is spent no further handler starts. A handler never changes a verdict: one that raises or is cut off is
said as a line on the test's log, and the next handler (while budget remains) and the teardown still run.
Under `--falsify` no handler runs: a mutant's failure needs no diagnosis.
