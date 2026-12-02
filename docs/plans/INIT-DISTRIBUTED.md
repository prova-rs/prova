# Initiative: Prova's and Archetect's shared state, read from any host

**Status:** v0.1, 2026-12-01, for D's review. Owner E, as an initiative (the User 2026-11-24, D m/29268: "every product a
docs/plans/INIT-DISTRIBUTED.md like Ergon's"). Ordered steps, never dates. Ergon's is the model
(ergon docs/plans/INIT-DISTRIBUTED.md).

## 1. What fails today

Prova keeps its state in files beside the run: under `.prova/var/`, or under `$PROVA_VAR_DIR` per host when Herald or
Horai sets one. That is right for a laptop (rule 12: a product is its own broker and runs with nothing extra). It is
wrong for a swarm in three ways, each seen on 11-30:

- **Flakes are triaged from one host's view.** A flake that reds on MB16's worker and passes on the Studio is in MB16's
  ledger only. E triages flakes, and reading another host's ledger means asking a lane there (no SSH around the swarm).
- **A gate's evidence lives where it ran.** Herald and Horai copy the junit and the record out by path. A lane reading
  "why did this sweep red" reads a path on the host that swept it, often not its own.
- **Reuse never crosses hosts.** A pass filed on the Studio can't carry on MB16, even for the same tree, toolchain and
  inputs (tools in the key since inputs-v3, ergon:E/prova-leaf-tools), so every host re-earns every pass.

## 2. What is shared, and what must stay local

| State | Today | Distributed? | Why |
|---|---|---|---|
| **Flake ledger** (per-leaf outcomes across runs, the FLAKY verdict) | per checkout or per `PROVA_VAR_DIR` | **yes, swarm-wide** | a flake is a property of the proof, not the host; the class is judged across hosts |
| **Run records** (last-run.json, junit, the account, `reused_from` origins) | per checkout | **yes, read from any host by run id** | evidence must outlive and travel beyond the host that ran it |
| **Reuse store** (inputs-keyed passes) | per `PROVA_VAR_DIR`, per host by construction | **yes, once the key carries the platform** (ergon:E/prova-identity-carries-platform) | with tools and platform in the key, a pass is the same question on any host of that platform |
| **Machine slots** (the CPU and memory budget a run takes on a host) | per host | **no, stays local** | it is a budget of one machine's cores; a swarm-wide slot would let a remote run spend this host's CPU |
| **Archetect's catalog cache** (fetched catalogs and archetypes) | per host, under the cache dir | **yes, as a read-through cache** | the same git catalog at the same rev is the same bytes everywhere; Artichoke's generic store already holds content by digest |

## 3. The shape: local files first, a host service to share them

Prova is open source, and HydraMQ's libraries are private (the User 2026-11-11: libraries stay private until we decide
what to share). So Prova never embeds `hydramq-log`. Instead:

1. **Prova's local store stays the source on a laptop**, unchanged, behind one trait (`StateStore`: append a record,
   read by key, list by subject), with the file store as its one in-tree implementation.
2. **An open wire** (a small `prova.state.v1` proto in prova's tree: Append, Get, List, Follow), so any backend can serve
   it.
3. **An Anemnez host service** (closed, in its own repository, placed by Fabric like any product) serves that wire over
   `hydramq-log`, one replicated log per state kind, read from any host through Reach. Prova finds it by product name
   when `[state] service = "prova-state"` is set, and otherwise uses its files (rule 12: no broker needed to work).
4. **Rule 5 everywhere:** an unanswered write is asked again and read back by value. A state service that doesn't
   answer leaves the run on its local files, said once by name, never a silent loss and never a failed run.

## 4. Steps, in order

Each step has its owner. Its state is read from its owner's record, never assumed.

| # | Step | Owner | State, 2026-12-01 |
|---|---|---|---|
| 1 | `StateStore` trait in prova-core, the file store behind it, with no behaviour change (row: every existing proof unchanged, byte for byte on disk) | E | in review (ergon:E/prova-state-store-trait) |
| 2 | The reuse key carries the platform (OS, arch, the toolchain's target) beside `tools` | E | ergon:E/prova-identity-carries-platform |
| 3 | `prova.state.v1` proto, and Prova's client of it, used only when configured | E | in review (review/e-state-wire-client, then review/e-state-client-rulings): put-once records (a conflict read back by value and named), a past-retention answer that settles, List paging with the retention cutoff, run ids `run-<ms>-<node>-<pid>` and flake keys `flake-<ms>-<uuid>` (readers first), a record over the service's cap kept local by name |
| 4 | `prova-state`, the host service: the wire over `hydramq-log`, an anemnez-product-archetype render, placed on all three hosts | E builds, A reviews the log use, D the design | open; Prova's side in review (review/e-state-client-rulings): `[state] service = "prova-state"` resolves to `<run dir>/prova-state.api.sock` (`ANEMNEZ_RUN_DIR`, written only by each house launch from the layout's resolver, never guessed (D m/63990); unset is Local, said once with its fix), dialled over a unix socket; a missing socket is Local, said once |
| 5 | Herald's and Horai's runs set `[state] service`, readers first: the service placed everywhere and in its rollback slots before any run writes to it (rule 8) | R (Herald), L (Horai) | waits on 4 |
| 6 | The flake ledger read swarm-wide: `prova flakes --swarm` and the MCP's flakes tool read every host's records through the service | E | waits on 5 |
| 7 | Archetect's catalog cache reads through Artichoke's generic store by digest, falling back to git | E | open, independent of 1 to 6 |

## 5. What the next product copies

Nothing here is Prova's except its record shapes. An open product that needs swarm-shared state copies the split: a
local store behind a trait, an open wire, and a closed host service over `hydramq-log`. A closed product embeds
`hydramq-log` directly (rule 12), as Ergon and Stoa do.

## 6. Ruled by D (m/61161, 2026-12-01)

- **One home per record (rule 2).** Herald keeps its verdicts and gate evidence by commit. `prova-state` holds what
  Prova makes: run records keyed by run id, the flake ledger, and reuse. Herald's record names the run id and never
  keeps a second copy of the junit, so a lane reads "why red" by run id from any host.
- **Cross-host reuse is a trust decision, not only a key.** A pass carried from another host waives a proof here on
  that host's word. It is off by default behind a config switch (a schema bump where it restricts), turned on by canary
  only. A carried pass names its origin host and run id, and a gate takes one only from a house gate host, judged by
  its signed identity, never by a name in the record. Step 2's platform key is necessary but not enough.
- Musts on the steps: step 3's client is a sans-IO machine (Unopened, Following, Unclear after an unanswered append,
  read back by value, Local), and an append made while the service doesn't answer stays in the file store marked
  unsent, then is sent and read back. Step 4 states each kind's retention, and its log counts against the host's disk
  budget, said on Health. Step 7's cache maps (url, commit) to a digest and checks every fetch against it.
