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
  Anthropic and `sk-` API keys, Google API keys, JWTs (signed or unsigned), and PEM private key
  blocks.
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
| Unsigned (`alg: none`) JWTs, in each of the above | after 0.30.32 |

**The console isn't masked yet.** What a run prints is not redacted: its report, a failure's
message, `t:log` lines shown on failure, a slow `shell.run`'s command line, and anything a proof
`print`s. In CI the console is the job log, which anyone who can read the repository can see.
Masking it is planned, and this table will say from which version.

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
