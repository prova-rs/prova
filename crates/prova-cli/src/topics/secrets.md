# secrets — what prova masks, where, and since when

A proof's failure text is whatever it compared, and a log line is whatever it said, so a secret a
proof touches can end up in what prova writes. Prova masks what it can name, replacing it with
`[redacted:<what>]`. This topic says exactly what that covers, so a package knows what it can rely
on and what it must still do itself.

## What is masked

- **Secret environment variables, by name.** The value of every variable whose name has a secret
  word in it (`TOKEN`, `SECRET`, `PASSWORD`, `KEY`, `CREDENTIAL`, `AUTH`, `PAT`, `BEARER`,
  `COOKIE`, `PRIVATE`, `DSN`, and the like), when the value is 8 bytes or longer. A shorter value
  would mask ordinary words. The mask names the variable: `[redacted:DEPLOY_TOKEN]`.
- **Token shapes, whatever their source:** GitHub tokens, AWS access key ids, Slack tokens,
  Anthropic and `sk-` API keys, Google API keys, JWTs (signed or unsigned, with or without the
  signature's dot, `=`-padded or in standard base64), and PEM private key blocks.
- **Passwords in connection strings** (`prova ps` only, for now): URL userinfo, `password=` and
  `pwd=` pairs, and Oracle's `user/password@` form.

What a record is joined on (run ids, tree, commit, node paths) is left whole, so a redacted record
still resumes. A token-shaped value is masked even there.

## Where it is masked, and since which version

| Output | Masked since |
|---|---|
| The run record (`.prova/var/last-run.json`, `--record`) | 0.30.25 |
| The JUnit report (`--junit`) | 0.30.25 |
| The flake ledger | 0.30.25 |
| Attachments (`t:attach`) | 0.30.32 |
| `prova ps`, including connection-string passwords | after 0.30.32 |
| Unsigned (`alg: none`) JWTs, and JWTs that are padded, in standard base64, or logged without their signature, in each of the above | after 0.30.32 |
| The console: every report format, prova's own narration, and a suite's `print`, `io.write`, `io.stdout` and `io.stderr` | after 0.30.32 |

**The console** is masked line by line, since in CI it is the job log. One line passes whole: an
`::add-mask::<value>` command, so the runner registers the secret, not its mask.

Masking is per line, not per write. A suite's partial line waits for its newline, so a secret
written in pieces on one line is masked whole: `io.write(header, ".", payload)`, or two `io.write`
calls, or a loop forwarding a child's stream chunk by chunk. A line left without its newline is
written at its row's end. A secret split across two lines is not masked. `io.output()` hands back
the masked handle; a file you open is yours, not the console.

Also not masked: the live output of a child prova runs for itself (the project's build, cargo); a
proof's own commands run through `shell.run`, which pipes them.

## Private scratch

Every temp directory prova makes (`t:tempdir`, a fixture's `ctx:tempdir`, `fs.tempdir`) is created
0700 on unix, after 0.30.33, so no other user on the host can enter it to read what you stage there.
Files inside keep your umask. A container that runs as another user and reads a mounted temp dir
needs it widened first: `shell.run({ "chmod", "755", dir })`.

## What a package must still do itself

- **Keep secrets out of argv.** A command line is printed when a `shell.run` is slow, and other
  processes on the host can read it. Hand a secret over through `stdin` or a file in a temp dir,
  and remove the file afterwards.
- **Keep secrets out of error text.** Raise with the name of the check that failed, never the
  value: `error("jwt: signature: it does not verify")`, not the token.
- **Mask what it fetches, in CI.** A secret prova can't name, such as a token fetched at run time
  into no environment variable, is masked in GitHub Actions by writing `::add-mask::<value>` to
  stdout before anything else can print it.
- **Don't rely on a shape.** A secret with no well-known shape, held in a variable whose name has
  no secret word, is never masked.

See also: `prova learn record` (the run record) · `prova learn reports` (JUnit and other reports) ·
`prova learn package-authoring`
