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

## Questions for review

- **The address prefix.** I propose the canonical name, the one `require` and attribution already
  use, so it's stable whatever the consumer aliases the dependency as. The alternative is the
  consumer's alias. It's shorter, but it changes when someone renames the dependency.
- **Qualifying only package-declared proofs.** A consumer's own proof naming a package claim writes
  the `pkg:` prefix explicitly. Is that the right asymmetry?
