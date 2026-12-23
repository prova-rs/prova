# prova-expect

prova's assertion core: the `t:expect` matchers, `:eventually`, snapshots, the structural
compare and display helpers, and the per-test record they write.

It is its own crate so every Lua host links one implementation of the matchers: the prova engine,
and any host that embeds prova's proof API in a Lua VM of its own. Everything in it is `Send`, so a
host built with mlua's `send` feature links it unchanged. `:eventually` reads time through a
`Waiter` the host may hand in, so a host whose proofs run on a manual clock keeps them on it.
