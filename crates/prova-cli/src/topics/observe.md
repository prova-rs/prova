# observe — proofs from what a live system shows

Some facts live only in the running system: the config a node wrote, a unit's state, what an agent
installed. Nothing in the repository says them, so read them from the system, record each with the
command that showed it, and turn the ones that are the contract into claims and proofs.

## 1. Hold it

`prova start node` holds the topology across processes (`prova learn topologies`); `prova ps` says
when it is ready and shows its endpoints.

## 2. Probe it

`prova eval --topology node '<lua>'` runs a snippet against the held instance: its recorded value
is the global `node` (`_G["orders-db"]` for a name Lua can't spell), and the eval never tears it
down. Over MCP: `eval { topology = "node", code }`.

```sh
prova eval --topology node 'return shell.run({ "ssh", node.host, "cat /etc/node/config.json" }).stdout'
```

## 3. Record what you saw, with the command

Each observation becomes a backlog item: captured in the docs, not yet owed. Its prose says what
was seen and the exact command, so anyone can see it again:

```sh
prova specs capture writes-node-ip "The node writes its wg0 address to config.json's node.ip. \
Observed: prova eval --topology node '<code>' gave 10.0.0.4." --file docs/design/node.md
```

## 4. Decide what is the contract

Ask the person which observations the system promises and which are incidental. `prova specs
promote <id>` turns one into a claim, owed from then on (`prova learn claims`); the rest stay in the
backlog or are deleted.

## 5. Prove it

Write a proof that `covers` the claim, from the same probe, asserting the value against its source
rather than the literal you saw (the address the interface has, not `10.0.0.4`; `prova learn effect`).
Run it against the held instance, `prova --topology node`, which records the run as live evidence;
then run it fresh, `prova --fresh`, as CI will. `prova attest` reads that run, and `prova owed` no
longer lists the claim.

See also: `prova learn topologies` (holding one) · `prova learn claims` (backlog, promote, covers) ·
`prova learn effect` (what to assert) · `prova learn mcp` (eval over MCP)
