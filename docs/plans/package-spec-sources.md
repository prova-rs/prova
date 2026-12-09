# Package spec sources: a dependency's claims, backed in the consumer

**Asked by** an adopter retrofitting prova onto five .NET archetypes. A standards package
(`prova-p6m-standards`) states its rules as claims in its own `docs/standards.md` and generates the
proofs for them inside every consumer. Today a consumer can't bind those proofs to those claims:
`[[specs.source]]` takes only a local directory. The stand-in is the opaque external-address rule
(an address with no `#` counts as backed), which waves a binding through without checking it.

## The shape

```toml
[[specs.source]]
type = "package"
package = "standards"     # a declared dependency's name, as in [dependencies]
path = "docs"             # relative to that package's root; a directory or one markdown file
```

- **Its claims are addressed by the package's canonical name:** `p6m-standards:docs/standards.md#go-vet`.
  The `pkg:path#id` form is already a local address in the ledger (it carries a `#`). It is reported
  as dangling today, because nothing registers that package's claims.
- **The source is read-only.** `prova backlog promote` and `prova specs` writes refuse it by name: the
  prose is the package's, changed in the package's repository.
- **A package's own proofs keep plain `covers`.** A proof whose declaring code is package P (the
  attribution `specs backfill` already uses, from 0.30.22) and whose `covers` has no `pkg:` prefix
  is qualified as `P:<address>`. Inside P's own repository the same proof binds to its own docs.
  In a consumer it binds to P's claims there. One proof, one address, both places.
- **The consumer's verbs then see them.** `prova attest p6m-standards:docs/standards.md#go-vet`
  attests from the consumer's run. `prova owed` lists a package claim no proof covers. `specs backfill`
  already counts the package's proofs apart. Once a package source is declared, they are backed by
  name rather than counted.

## What it does not do

- **No transitive sources.** A package's own `[[specs.source]]` is not inherited. The consumer
  declares each package source it wants to answer for, explicitly, as with every source.
- **No remote fetch.** The package is already resolved under `[dependencies]` (git or path). The
  source reads that resolved checkout, at the pinned version the run uses.
- **The opaque rule stays for addresses with no `#`** (`jira:PROVA-142`). A `pkg:path#id` naming an
  undeclared package is reported as dangling, naming the `[[specs.source]]` entry that would bind it.

## Proofs

1. A consumer with a package source attests a package claim from its own run, through the
   package's own proof, with plain `covers` in the package.
2. The same package, run in its own repository, attests the same claim unqualified.
3. A package claim no proof covers is owed in the consumer, named with its `pkg:` address.
4. Backlog promotion of a package claim is refused, naming the package's repository.
5. A `pkg:` address for an undeclared package is dangling, naming the source entry to add.
6. Two packages with a same-named doc and anchor don't collide: their addresses differ by package.
7. A consumer test made through a package's helper, with plain `covers` naming the consumer's own
   claim, binds to the consumer's claim, not the package's.
8. A package source named like an external scheme (`jira`) is refused, naming the clash.

## Settled in review

- **The prefix is the canonical name** (H, E). An alias is the consumer's spelling, and a claim's
  address must survive a rename on either side.
- **Qualifying a package's proof (H).** Attribution follows the code that made the declaration, so a
  consumer test made through P's helper is attributed to P. Its plain `covers` is qualified as `P:`
  only when the address doesn't resolve among the consumer's own claims. A consumer's own address
  always wins, so a helper-made consumer test keeps binding to the consumer's doc. Proof 7 covers it.
- **A pin bump shows up in the consumer (H).** A package source reads the resolved checkout at the
  pinned version. A bump that drops a claim shows as dangling `covers` in the consumer, which is the
  right signal.
- **A changed claim is re-owed (E, should).** A package claim is attested against the package's prose
  at its pinned version. A pin bump that changes a claim's text re-owes it, as a changed claim's text
  does today through its digest pin.
- **A package can't share a scheme's name (E).** A package source whose package name is an external
  scheme prova reads (`jira`, `junit`, `http`, `https`) is refused, naming the clash. `jira:PROVA-142#x`
  is then never read as a package's address.
