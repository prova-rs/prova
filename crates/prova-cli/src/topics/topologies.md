# topologies — one environment definition, every verb

A topology is a named factory for a whole environment: tests use it, dev holds it live, CI
provisions it fresh, from one description.

```lua
local env = prova.topology("orders", function(ctx)
  local db = require("postgres").container(ctx)
  db.client:execute("create table orders (id int, sku text)")
  return { db = db }
end)

prova.test("reads through the stack", function(t)
  local e = t:use(env)                     -- in a test: it's a fixture
end)
```

## Two doors, and they are not the same door

**A test** builds one in-process with `prova.topology(...)`: a fixture, local to its files. **The
inhabited verbs** (`up`/`start`/`down`/`ps`) stand up a **registered** factory, resolved from
`[topologies]` in the manifest and **nowhere else**; they never load proof files.

So a `prova.topology(...)` in a test file is *not* visible to `prova up`. To get both verbs, export
the factory from a package and register it; a test then builds that same factory as its fixture:

```toml
[topologies]
orders = { package = "kitchen", topology = "orders" }
```

```lua
local orders = prova.topology("orders", require("kitchen").orders)   -- the same factory
```

One definition, addressed twice. `options` is the factory's second argument, and a registered
topology inherits the `requires` its package advertises.

**`startup = "15m"`** is how long it needs to come up: `prova start` waits that long (default 300s,
`--timeout` overrides once), and an expired budget stops the holder as a Ctrl-C does: what it
created is released, never orphaned.

**`scope = "run"`** shares ONE instance across the whole run: provisioned once, reaped after the
last file, still demand-driven, and a live `prova start`ed holder still outranks it. The trades:
state **accumulates across files**, and each file sees **data** (the JSON projection: urls, hosts,
ports), since a `client` userdata cannot cross a Lua state.

## One topology on another

The outer factory calls the inner package's factory with its own `ctx`:

```lua
function M.node(ctx, opts)
  local host = require("ec2").host(ctx, opts)    -- the inner topology: up first
  local node = provision_node(ctx, host)
  return { host = host, node = node }            -- the inner's endpoints travel in the value
end
```

Teardown is LIFO on one `ctx`, so the inner goes down last, whichever verb holds the composite
(`up`, `start`/`down`, a test's fixture), and `ps` shows both levels' endpoints. Register each that
should be held on its own; the outer's package lists the inner's in its `[dependencies]`.

## The verbs over the same definition

| Verb | Holds it |
|---|---|
| `prova up orders` | live, attached: prints endpoints, Ctrl-C tears down |
| `prova start orders` / `prova down orders` / `prova ps` | detached across processes: narrates while it comes up, Ctrl-C stops it |
| MCP `up { name }` → `run`/`eval` `{ topology = name }` → `down { name }` | WARM inside the server — millisecond re-runs while iterating; see `prova learn mcp` |
| `prova up <git-url>` | stand up a topology a remote repo advertises |

A held environment accumulates state: that's the point. `down` then `up` when isolation matters.

## In this package

{{topologies}}

## The network vantage — the classic mistake and its fix

Inside a topology factory (and ONLY there) `ctx.network` is an ambient managed network: resources
auto-join, aliased by recipe name, each with TWO addresses. `res.url` (127.0.0.1 + mapped port) is
what the TEST RUNNER dials; `res.network` (`{ url, host, port, alias }`) is what IN-NETWORK
consumers (a containerized SUT) dial. Wiring a container to a host `url` is the classic mistake:
inside a container, `127.0.0.1` is that container. Hand the SUT `db.network.url`; probe it yourself
over `app.url`.

See also: `prova learn fixtures` (a topology IS a fixture) · `prova learn doubles` (what it stands
up) · `prova learn running` (selecting and holding one) · `prova learn capabilities` (what the
host must provide)
