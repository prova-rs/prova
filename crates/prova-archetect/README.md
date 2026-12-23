# prova-archetect

The `archetect` module for [prova](https://github.com/prova-rs/prova): renders an
[Archetect](https://github.com/archetect/archetect) archetype **in-process** and exposes it to
proofs as `archetect.render{ ... }`.

Testing rendered archetypes is the use case prova was built for. Rendering in-process means
answers pass as data and a failed render surfaces as a real diagnostic, not a subprocess's exit
code. The render is headless (it never prompts: give `answers`, or `defaults = true`) and runs on
its own OS thread, so archetect's synchronous render never meets prova's async runtime.

It is its own crate so [prova-core](../prova-core/) stays domain-agnostic: `prova_archetect::install`
is a plugin module the host wires in.
