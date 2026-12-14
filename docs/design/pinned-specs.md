# Specs kept outside the repository, read by digest

A spec is usually a file beside its code, so one commit changes both and a proof reads its claims at that commit. Some
teams keep their specs in a shared knowledge base instead. A `pinned` source lets them, and keeps what the file gave:
spec and code still change in one commit, and an old commit still reads the spec it was written against.

```toml
[[specs.source]]
type  = "pinned"
pins  = "specs.toml"
fetch = [["blobs", "get", "{sha256}"], ["pages", "read", "{page}", "--version", "{version}"]]
```

```toml
# specs.toml
schema = 1

[pages]
"docs/specs/POOL.md" = { page = "a1b2", version = "v7", from = "v6", sha256 = "<64 hex characters>" }
```

The key is the address proofs cover: `covers = "docs/specs/POOL.md#a-claim"` is the same line whether the spec is a
file or a page, so moving one changes no proof. `sha256` binds the page's bytes. `page` and `version` only say how to
ask a place that keeps pages by version, and `from` names the version a change began from, for tools that check it.

## What is read, and what a miss means

<!-- claim: pinned-page-is-judged-by-its-digest -->
A pinned page is read from this machine's cache by its digest, then from each `fetch` command in order. Bytes of any
other digest are never used, wherever they came from, and a page's current version is never read in their place.

<!-- claim: pinned-miss-is-the-hosts -->
When no place gives the page, the verb exits 2, the host's code, naming the page and what each place answered: a store
that is down says nothing of the change. So is a store asked by digest that answers other bytes: it is damaged, and the
next place is asked.

<!-- claim: pinned-wrong-digest-is-red -->
When a place asked by page and version holds that version with other bytes, the pin is wrong, and the verb exits 1.

<!-- claim: pinned-version-is-checked-once -->
That is so even where the pinned bytes are already at hand, in this machine's cache or from a place asked by digest:
the bytes of another version would be read as this one's. So a pin that says its page and version is checked against a
place that keeps pages by version, once on each machine, and the cache remembers that it matched. When no such place
answers, the page is used and the verb says its version wasn't checked: the digest still binds the bytes, and a store
that is down says nothing of the pin. The next run asks again. One verb gives all of these checks 30 seconds together.

Each command has 30 seconds. Past them it is stopped, with whatever it started, and the next place is asked. A command
is run as written, with no shell, and what stands in for `{sha256}`, `{page}` and `{version}` is one argument or part
of one. It writes the page's bytes to stdout and exits 0, or exits anything else and says why on stderr.

## A page is read-only here

<!-- claim: pinned-readable-copies -->
Every page read is left at `.prova/var/specs/<address>`, read-only and ignored by version control, so a person or an
agent finds a spec by looking for it. The copy is for reading: a changed one is written again and never read, and the
copy of a page no longer pinned is taken away.

<!-- claim: pinned-page-is-changed-where-it-is-kept -->
`prova specs promote` and `prova specs capture` refuse a pinned page, naming its pin. It is changed where it is kept,
and then its pin is moved.

<!-- claim: pinned-file-beside-page-agrees -->
A file still in the repository at a page's address must hold the page's bytes. Any other file there is red, naming the
address, since a reader of either couldn't tell which one counts. Its claims are counted once.

## Asking whether a store keeps a page

<!-- claim: pinned-kept-is-the-stores-word -->
`prova specs fetch <sha256> --kept` asks whether the bytes are kept, for a tool that moves a pin only to a page its
store already has. Only the `fetch` commands that ask by `{sha256}` alone are asked, and never this machine's copy,
which may be the one place that has them. It answers `kept`, naming the command, and exits 0; `absent`, when every one
said it holds no such bytes, and exits 1; or `unread`, when one couldn't say, and exits 2.

A command says it holds no such bytes with the exit code its source names, `absent_code = 4` beside `fetch`. Without
that key no failure is read as absent: most commands exit the same way for a store that is down, and a store that is
down says nothing of the change.

## Showing a page's change

`prova specs fetch <sha256>` prints the path of the checked copy, for a tool that shows a page's change between two
pins. It is the one reader of these bytes, so every tool judges them the same way.
