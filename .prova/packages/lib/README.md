# `lib` — a package with a private dependency

`require("lib")` reaches this package from any proof. It is the fixture for prova's package
isolation: `lib` depends on `inner` (in `deps/inner`, declared in its own `prova.toml`
`[dependencies]`), uses it inside its own surface (`lib.derived`, `lib.lazy_secret()`), and never
re-exports it. A proof that requires `lib` gets `lib`, and `require("inner")` fails for it.

- `init.lua` — the module. Its `require("inner")` binds to `lib`'s own dependency map, at load and
  lazily at call time alike.
- `prova.toml` — the package's `[package]` section and its private `[dependencies]`, declared the
  same way a project declares its own.
- `deps/inner` — the private dependency. It lives inside this package, not at the top of
  `.prova/packages/`, because a top-level directory there is requirable by everyone.

`proofs/packages/` holds the proofs that pin this behavior.
