# Project packages

Each top-level directory here is a package local to this repository. The manifest names this
directory as its packages directory (`packages = ".prova/packages"` in `.prova/prova.toml`), so a
proof reaches each one with `require("<dir-name>")` and no per-package entry. A package from
elsewhere is declared under `[dependencies]` in the manifest with a pinned source instead.

- `deputies` — the shared conducts: one `cargo nextest` of the workspace, and the conduct wrapper
  the coverage leg runs `cargo llvm-cov` through.
- `coverage_basis` — what each coverage layer was measured against, judged for every layer at once.
- `env` — prova's own capability predicates, named in the manifest's `[capabilities]`.
- `lib` — a package with a private dependency, the fixture for package isolation
  (see [lib/README.md](lib/README.md)).
- `placement` — the thin client the placement conformance suite frames its requests with.
- `scaffold` — the builder for the sandbox packages engine proofs run a nested prova in.
- `shared` — fixtures registered once and built per suite, the out-of-the-box shared package.
- `strays` — finding a proof's own children by command line, and reaping only those.
- `tlspki` — a test CA, leaf certificates and a TLS terminator, for proving prova's TLS clients.
- `workspace` — structure discovery for the quality gates, from `cargo metadata`, never a
  hard-coded list of crates.
