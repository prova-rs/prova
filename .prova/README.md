# .prova — prova's own files

This directory is the nook: prova's manifest and the files beside it, tucked out of the way of the
code. The package root is this directory's parent, and every path in the manifest resolves
against it. Run `prova` from anywhere in the repository.

- `prova.toml` — the manifest: the `[runner]` that builds the binary under test, what a bare
  `prova` runs, the profiles (`prova run --list`), the pinned `[dependencies]`, and the spec
  sources under `docs/design/`.
- `nextest.toml` — the `prova` nextest profile the `prova run ut` gate conducts (junit,
  fail-fast off), handed to nextest as tool config beside the workspace's `.config/nextest.toml`.
- `baselines/quality.json` — the committed floors the ratchets hold: unwrap/expect counts,
  oversized files and functions, clones, coverage. A floor moves with `--update-baseline`, and
  loosening one is a hand edit you own in review.
- `packages/` — this repository's own local packages (see [packages/README.md](packages/README.md)).
- `CONTEXT.md` — the house rules for capturing and writing in this repository.
- `var/` — prova's generated state; it ignores itself and is never committed.

A proof file is spelled `*.prova.lua`: a new one, or one a change moves. The older `*_test.lua`
files under `proofs/` are read the same way and are renamed as they are touched, never in one
sweep.

## The bar

```bash
prova                    # the black-box suite — the inner loop
prova --last-failed      # re-run only what's red
prova run quality        # clippy -D warnings, unwrap/expect ratchet, file sizes, duplication
prova run ut             # unit tests, conducted once via cargo nextest, adopted into the account
prova run coverage       # layered coverage, ratcheted against the committed baseline
prova run all            # before you commit: proofs + ut + the debt ratchets
prova run release        # before you release: everything `all` runs, plus coverage
```
