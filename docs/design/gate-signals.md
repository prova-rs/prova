# What a gate reads without opening the log

A required check (a branch ruleset, Herald, a compliance policy) acts on a run's exit code and its
record. Two signals let it do so without reading the console: whose fault a red is, and which commit
the run was for.

## An infra-only run is the host's

<!-- claim: infra-only-exit -->
A run whose every failure is infra (`prova.infra`, typed by its cause, never inferred from text) and
in which nothing flaked exits 2, the host's code, and says `infra: rerun` with each failure's path
and cause. One failure of any other kind beside it keeps the run red, exit 1, with no rerun advice:
the host's failure never hides the change's. "Rerun" is advice to a gate, never a promise that a
rerun will pass: a change can itself cause an infra failure (a port it leaks, a fixture it breaks),
so a gate that paces on 2 bounds its reruns of one head and, past that bound, rejects the head,
naming the cause that repeated.

<!-- claim: infra-is-junit-error -->
The JUnit report keeps the distinction too, in JUnit's own terms: a failure `prova.infra` raised is
an `<error>`, typed by its kind (`registry-refused`, or `infra` when it names none), and counted in
`errors`, while an assertion's is a `<failure>` counted in `failures`. A dashboard that reads the
standard shows a broken environment apart from a broken change. Each such case carries the property
`prova.cause` = `infra`, so prova's own reader (`junit.load`) reads that `<error>` back as infra, its kind
kept: a nested run's broken environment stays the environment's in the outer run's record.

<!-- claim: junit-system-out -->
Each case carries what its test wrote with `ctx:log`, in order, as its own `<system-out>`, the element
every JUnit reader shows as a case's output, so a red case on a dashboard shows what the test was doing
when it failed, a test its bound stopped included. A test that logged nothing writes none, and a quiet pass
stays a bare `<testcase/>`. The lines are redacted wherever they go, the JSON stream's `log` event too, and
bounded: the first 100 and the last 100 are kept, with how many were left out between, and a line is cut at
2000 characters. A character XML cannot hold (an ANSI colour's ESC) is written as its control picture (`␛`),
so one coloured line never leaves a report no reader opens.

## The record names its commit

<!-- claim: record-commit -->
The run record carries `commit`, so an auditor joins a record to its pull request without
recomputing the tree. On a GitHub `pull_request` or `pull_request_target` event it is the pull
request's head (`GITHUB_SHA` is the merge commit there); otherwise `GITHUB_SHA`; outside CI, the
commit a clean working copy sits on, since a dirty one holds bytes no commit does: git's `HEAD`, or
jj's `@-` (a clean `@` is the empty change on top, which no remote holds), and none when `@` has
more than one parent. Absent when none is known. The field is optional: an older reader ignores it.

## Artifacts are redacted

<!-- claim: artifacts-are-redacted -->
A run record and a JUnit report are uploaded as CI artifacts, which anyone who can read the
repository can download, and a proof's failure text is whatever it compared. So before either is
written, every secret prova can name is replaced by `[redacted:<what>]`: the value of each
environment variable whose name says it is secret (a TOKEN, SECRET, PASSWORD, KEY, CREDENTIAL, AUTH
PAT, BEARER word, and the like), when it is 8 bytes or longer, and strings shaped like a well-known token
(GitHub, AWS access key ids, Slack, Anthropic, `sk-` API keys, Google API keys, JWTs signed or
unsigned, padded, in standard base64 or without their signature, PEM private keys), whatever
their source. A secret-named variable that holds a path (`SIGNING_KEY_PATH=/Users/…`) masks that path
wherever it appears, in a failure message or a traceback. What an artifact is joined on (its run
ids, tree, commit and node paths) is left whole where it appears, since masking it would break every
reader that joins on it. Only that span is spared: a test named at runtime from a secret keeps the
secret in its node path, and the same secret anywhere else in the artifact, a failure message
included, is still masked. A value of a token's shape (a `ghp_…`, say) is masked even inside an
identity, since the shapes run after the identities are restored. So a redacted record still resumes, and its rows keep their names. The flake
ledger is masked the same way. The console is not: it is the runner's own, and CI masks its
registered secrets there.

## A registry's refusal is the host's


<!-- claim: console-is-redacted recorded=2026-12-15 -->
In CI a run's console is the job log, readable by anyone who can read the repository, so it is
masked like every artifact, by the same redactor, line by line, before it is written: the report in
every format (human, JSON, TAP), prova's own narration on stderr, and what a suite writes itself
(`print`, `io.write`, `io.stdout`, `io.stderr`). One line passes whole: a GitHub Actions
`::add-mask::<value>` command, which registers its value with the runner, which never shows that
line. Masking it would register the mask instead of the secret.

This holds by construction. `clippy.toml` disallows `println!`, `print!`, `eprintln!`, `eprint!`,
`std::io::stdout`, `std::io::stderr`, `std::process::Stdio::inherit`, `tokio::io::stdout` and
`tokio::io::stderr`, and the workspace gates on clippy at `-D warnings`, so new code can only reach
the terminal through `prova_core::console` (`outln!`, `errln!`, `Masked`). Each exception is an
`#[allow(..., reason = "...")]` at its site, and is one of these: a build script talking to Cargo,
the release tool, the relay's byte channel, and `console::passthrough()`, a child prova runs for
itself (the project's build, cargo listing tests, a stdio double's own server) whose output goes to
the terminal as it is. A proof's own command never does: `shell.run` pipes it. What stays outside the
masking: a secret split across two lines. A suite's console is one masking writer per stream for the
run, which holds a partial line across writes until its newline and writes what is left at each row's
end, and `io.output()` hands back the masked handle. prova's own `out!` and `err!` mask each call,
since prova writes whole lines of its own text there.

<!-- claim: masking-is-taught recorded=2026-12-15 -->
`prova learn secrets` says what is masked, in which outputs, since which prova version, what is not
masked yet, and what a package must still do itself. A package author learns it there, never from
the source.

<!-- claim: registry-refusal-is-infra -->
An image pull that the registry refuses for rate (Docker Hub's pull limit, HTTP 429,
`toomanyrequests`), or that never reaches the registry (DNS, a refused or timed-out connection, a
502, 503 or 504), fails its proof as infra, kind `registry-refused`, naming the image and the
registry's own words. This holds whether the daemon says so in its response status or partway
through the pull's stream. A `docker.build` counts only a base image it could not resolve or was
refused for rate while resolving it: a `RUN` step's own network failure, a 429 from its own
package mirror included, is the Dockerfile's. A registry that answered
that the reference doesn't exist (not found, manifest unknown, pull access denied) is the proof's: a
wrong image name stays red.

## A full disk is the host's

<!-- claim: a-full-disk-is-the-hosts -->
A failure whose own message carries the operating system's words for a full disk ("No space left on
device"), or for a quota reached, is infra, kind `disk-full`. It is so for a test and for a case a
deputy ran alike, and its first line says the words and the room now on the volumes of the temporary
and the working directory. This is the one cause read from a message rather than typed, because the
error is raised far from prova, in whatever the test ran.

The words decide and the room is only said: a failing test gives its files back, so the disk often
has room again by the time anyone looks. Neither volume is blamed, since the words name none. Only
the failure that carries the words is the host's. Any other failing test or case beside it keeps the
run red, and words found only in a case's captured output change nothing. A case its deputy retried is
the disk's only when every failed try said so; otherwise it stays red, and says the try that failed
for another reason.

A change can fill a disk itself, and a test about full disks can fail while quoting the words. So a
gate that tries a `disk-full` run again elsewhere bounds how often it does, and the same failure met
twice is the change's. The run is never green either way.
