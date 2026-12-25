//! Planning: collected definition tree -> flat leaf plan, through the selection,
//! falsify, switch and specs filters, with dependency expansion and cycle checks.

use super::*;

// ---------------------------------------------------------------------------------------------
// Plan (definition → plan → execute)
// ---------------------------------------------------------------------------------------------

pub(super) struct PlanItem {
    pub(super) path: String,
    pub(super) body: Function,
    /// Applied before the body under `prova falsify`, never on the ordinary path.
    pub(super) falsifier: Option<Function>,
    pub(super) timeout: Option<Duration>,
    pub(super) idle_timeout: Option<Duration>,
    pub(super) case: Option<Value>,
    /// Source file index — selects this item's `Scope.File` instance.
    pub(super) file: usize,
    /// Declaration line in that file (captured at registration), for reported source locations.
    pub(super) line: Option<u32>,
    /// Its effective tags (its groups' and flow's, then its own, as selection reads them), reported on its
    /// `node_finished` so a reader can count a passed row by its tag (D m/80582: `claim:<id>`).
    pub(super) tags: Vec<String>,
    /// In the run only because a selected leaf depends on it (`narrow_plan`'s closure): it gates its dependents as on
    /// any run, and falsify neither breaks nor judges it (docs/design/lifecycle.md#falsify-judges-the-selected).
    pub(super) dependency_only: bool,
}

/// A scheduling atom. Independent units may run concurrently (`buffer_unordered`); a flow's steps
/// are serial *within* the unit but the flow parallelizes with its siblings like any other unit.
pub(super) enum PlanUnit {
    Test(PlanItem),
    Flow { steps: Vec<PlanItem> },
}

impl PlanUnit {
    /// Every reported leaf path in this unit (a test is one; a flow is one per step).
    pub(super) fn leaf_paths(&self) -> Vec<&str> {
        match self {
            PlanUnit::Test(item) => vec![item.path.as_str()],
            PlanUnit::Flow { steps } => steps.iter().map(|s| s.path.as_str()).collect(),
        }
    }

    /// Every reported leaf item in this unit — `leaf_paths` with the whole item, for callers that
    /// also need the source location.
    pub(super) fn items(&self) -> Vec<&PlanItem> {
        match self {
            PlanUnit::Test(item) => vec![item],
            PlanUnit::Flow { steps } => steps.iter().collect(),
        }
    }

    /// Mark every item as in the run only as a dependency ([`PlanItem::dependency_only`]).
    fn mark_dependency_only(&mut self) {
        match self {
            PlanUnit::Test(item) => item.dependency_only = true,
            PlanUnit::Flow { steps } => steps.iter_mut().for_each(|s| s.dependency_only = true),
        }
    }

    fn dependency_only(&self) -> bool {
        self.items().iter().any(|i| i.dependency_only)
    }
}

// The expect is the design: register_test constructs every Test/Step node WITH a body, so a
// bodyless one here is a collector bug — and panicking on it beats the alternative, because
// silently dropping the node would run the suite minus one proof and report green (the vacuous
// pass this whole system exists to prevent).
#[allow(clippy::expect_used)]
/// `bounds` are the enclosing container's `(timeout, idle_timeout)`, taken where the leaf declares none.
pub(super) fn plan_item(node: &Node, ancestors: &[String], bounds: (Option<Duration>, Option<Duration>)) -> PlanItem {
    let mut path = ancestors.to_vec();
    path.push(format!("{}{}", node.name, node.params.suffix()));
    PlanItem {
        path: path.join(" › "),
        body: node.body.clone().expect("test/step node has a body"),
        falsifier: node.falsifier.clone(),
        timeout: node.opts.timeout.or(bounds.0),
        idle_timeout: node.opts.idle_timeout.or(bounds.1),
        case: node.case.clone(),
        file: node.file,
        line: node.line,
        tags: node.opts.tags.clone(),
        dependency_only: false,
    }
}

/// One schedulable unit: a top-level `test` or a `flow` (a group is not a leaf — it expands to the
/// leaves under it). `deps` are the leaf ids this leaf must wait for; a leaf is skipped if any of
/// them failed or was skipped. `deps` and `reqs` already fold in **inherited** group-level options.
pub(super) struct Leaf {
    pub(super) unit: PlanUnit,
    /// Node-level dependencies (own `depends_on` + inherited from ancestor groups), pre-expansion.
    pub(super) raw_deps: Vec<NodeIx>,
    /// Expanded leaf-id dependencies (filled by `expand_deps`).
    pub(super) deps: Vec<usize>,
    /// Resources this leaf holds while running (own + inherited; plus the injected global for
    /// `serial`). The scheduler will not co-schedule two leaves whose reqs conflict.
    pub(super) reqs: Vec<ResourceReq>,
    /// Process-wide exclusive (never concurrent with anything).
    pub(super) serial: bool,
    /// Capabilities this leaf needs (own + inherited); resolved into `precondition_skip`.
    pub(super) requires: Vec<String>,
    /// If set, this leaf is skipped before it ever runs (an unmet `requires`), with this reason.
    pub(super) precondition_skip: Option<String>,
    /// The unmet `requires` itself (`requires "swift" ("swift" is unavailable)`), beside the skip it
    /// makes by default: under `--requires=strict` the run reads THIS and fails the leaf as infra.
    pub(super) unmet_requires: Option<String>,
    /// The `requires` expression this host answered no to, when that is why the leaf skips: a
    /// definite answer, never a check that could not answer. The run record keeps it on the skip,
    /// so attest tells a claim gated here from one that is missing (docs/plans/attest-gated-claims.md).
    pub(super) gated_by: Option<String>,
    /// Effective tags: the unit's own plus every enclosing group's (selection matches on these).
    pub(super) tags: Vec<String>,
    /// Effective opt-in classes (own `switch` + every enclosing scope's). Off unless every one is
    /// thrown; empty means always eligible.
    pub(super) switches: Vec<String>,
    /// Obligation addresses this leaf discharges (`covers`).
    pub(super) covers: Vec<String>,
    /// Whether this leaf declares a `falsified_by` mutation — the selector for `prova falsify`.
    pub(super) falsifiable: bool,
    /// `Some(reason)` when this leaf carries its own `spec` flag (always a non-empty reason)
    /// — test-level only, never inherited. Drives the outcome inversion: red body →
    /// `Outcome::Promised`, green body → a failure demanding the flag's removal.
    pub(super) promises: Option<String>,
    /// Effective `inputs` (own + every enclosing group's): what the verdict reads, and so the
    /// opt-in to input-keyed reuse (docs/plans/resume.md#phase-2). Empty: never reused by inputs.
    pub(super) inputs: Vec<String>,
    /// `Some(why)` when the leaf or an enclosing group says its verdict is live
    /// (`inputs = { live = "<why>" }`), the nearest saying's why: never keyed, never carried.
    pub(super) live: Option<String>,
    /// Effective `tools` (own + every enclosing group's): command lines whose stdout joins the key.
    pub(super) tools: Vec<String>,
    /// The dependency package that declared this leaf (see `Node::package`); `None` for the
    /// project's own. Backfill leaves a package's leaves out: they answer to its own spec.
    pub(super) package: Option<String>,
}

/// Group-level options that flow down to every contained leaf: `depends_on`, `locks`, `serial`,
/// `requires`.
#[derive(Clone, Default)]
pub(super) struct Inherited {
    pub(super) deps: Vec<NodeIx>,
    pub(super) locks: Vec<ResourceReq>,
    pub(super) serial: bool,
    pub(super) requires: Vec<String>,
    pub(super) tags: Vec<String>,
    /// Opt-in classes from enclosing scopes (`switch = "…"` on a group or `suite.config`). A leaf
    /// runs only when EVERY switch on its path is thrown — nested classes intersect.
    pub(super) switches: Vec<String>,
    /// `inputs` declared on enclosing groups: a group's declared reads are read by every leaf in it.
    pub(super) inputs: Vec<String>,
    /// The nearest enclosing group's `inputs = { live = … }`: every leaf in a live group is live.
    pub(super) live: Option<String>,
    /// `tools` declared on enclosing groups, inherited as `inputs` are.
    pub(super) tools: Vec<String>,
    /// The nearest enclosing group's or flow's `timeout` / `idle_timeout`: the bound a leaf (a test, or
    /// a flow's step) runs under when it declares none of its own. Advertised on every unit, so a
    /// container's is honoured rather than dropped.
    pub(super) timeout: Option<Duration>,
    pub(super) idle_timeout: Option<Duration>,
}

impl Leaf {
    /// Whether input-keyed reuse keys this leaf: it declares inputs and nothing on its path says live.
    pub(super) fn keyed(&self) -> bool {
        !self.inputs.is_empty() && self.live.is_none()
    }

    /// Its declared inputs that are paths or globs: neither `cargo:dep-info` nor an `env:` entry.
    pub(super) fn path_inputs(&self) -> Vec<String> {
        self.inputs
            .iter()
            .filter(|i| *i != crate::cargo_deps::DEP_INFO && !i.starts_with(crate::reuse::key::ENV_PREFIX))
            .cloned()
            .collect()
    }

    /// Whether its verdict reads what no path names: a build's reads (`cargo:dep-info`) or a variable.
    fn reads_beyond_paths(&self) -> bool {
        self.inputs.iter().any(|i| i == crate::cargo_deps::DEP_INFO || i.starts_with(crate::reuse::key::ENV_PREFIX))
    }

    /// What this leaf says its verdict reads, as a listing says it.
    pub(super) fn declaration(&self) -> crate::engine::discover::Declared {
        use crate::engine::discover::Declared;
        match (&self.live, self.inputs.is_empty()) {
            (Some(why), _) => Declared::Live(why.clone()),
            (None, false) => Declared::Inputs,
            (None, true) => Declared::Undeclared,
        }
    }
}

/// The executable plan: a flat list of leaves plus the leaf-level dependency DAG.
pub(super) struct Plan {
    pub(super) leaves: Vec<Leaf>,
}

/// Walk the tree, emitting a `Leaf` per test/flow and recording, for every node, which leaves live
/// under it (so a `depends_on`/`locks` on a group can expand to that group's leaves).
/// `inherited` carries ancestor groups' options down so a group-level declaration applies to each
/// contained leaf.
pub(super) fn collect_leaves(
    col: &Collector,
    ix: NodeIx,
    ancestors: &mut Vec<String>,
    inherited: &Inherited,
    leaves: &mut Vec<Leaf>,
    node_leaves: &mut HashMap<NodeIx, Vec<usize>>,
) -> Vec<usize> {
    let node = &col.nodes[ix];
    let my_leaves = match node.kind {
        NodeKind::Group => {
            let named = ix != 0 && !node.name.is_empty();
            if named {
                ancestors.push(format!("{}{}", node.name, node.params.suffix()));
            }
            let mut child_inherited = inherited.clone();
            child_inherited.deps.extend(node.opts.depends_on.iter().copied());
            child_inherited.locks.extend(node.opts.locks.iter().cloned());
            child_inherited.serial |= node.opts.serial;
            child_inherited.requires.extend(node.opts.requires.iter().cloned());
            child_inherited.tags.extend(node.opts.tags.iter().cloned());
            child_inherited.switches.extend(node.opts.switch.iter().cloned());
            child_inherited.inputs.extend(node.opts.inputs.iter().cloned());
            child_inherited.live = node.opts.live.clone().or_else(|| inherited.live.clone());
            child_inherited.tools.extend(node.opts.tools.iter().cloned());
            child_inherited.timeout = node.opts.timeout.or(inherited.timeout);
            child_inherited.idle_timeout = node.opts.idle_timeout.or(inherited.idle_timeout);
            let mut ids = Vec::new();
            for &child in &node.children {
                ids.extend(collect_leaves(col, child, ancestors, &child_inherited, leaves, node_leaves));
            }
            if named {
                ancestors.pop();
            }
            ids
        }
        NodeKind::Flow => {
            ancestors.push(format!("{}{}", node.name, node.params.suffix()));
            let bounds = (node.opts.timeout.or(inherited.timeout), node.opts.idle_timeout.or(inherited.idle_timeout));
            let steps = node.children.iter().map(|&c| plan_item(&col.nodes[c], ancestors, bounds)).collect();
            ancestors.pop();
            let id = push_leaf(leaves, PlanUnit::Flow { steps }, node, inherited);
            vec![id]
        }
        NodeKind::Test => {
            let id = push_leaf(
                leaves,
                PlanUnit::Test(plan_item(node, ancestors, (inherited.timeout, inherited.idle_timeout))),
                node,
                inherited,
            );
            vec![id]
        }
    };
    node_leaves.insert(ix, my_leaves.clone());
    my_leaves
}

pub(super) fn push_leaf(leaves: &mut Vec<Leaf>, unit: PlanUnit, node: &Node, inherited: &Inherited) -> usize {
    let mut raw_deps = inherited.deps.clone();
    raw_deps.extend(node.opts.depends_on.iter().copied());
    let mut reqs = inherited.locks.clone();
    reqs.extend(node.opts.locks.iter().cloned());
    let mut requires = inherited.requires.clone();
    requires.extend(node.opts.requires.iter().cloned());
    let mut tags = inherited.tags.clone();
    tags.extend(node.opts.tags.iter().cloned());
    let mut unit = unit;
    // Each reported item carries the leaf's effective tags, then its own (a flow step's), once each.
    let stamp = |item: &mut PlanItem| {
        let own = std::mem::take(&mut item.tags);
        item.tags = tags.clone();
        for t in own {
            if !item.tags.contains(&t) {
                item.tags.push(t);
            }
        }
    };
    match &mut unit {
        PlanUnit::Test(item) => stamp(item),
        PlanUnit::Flow { steps } => steps.iter_mut().for_each(stamp),
    }
    let mut switches = inherited.switches.clone();
    switches.extend(node.opts.switch.iter().cloned());
    let mut inputs = inherited.inputs.clone();
    inputs.extend(node.opts.inputs.iter().cloned());
    let mut tools = inherited.tools.clone();
    tools.extend(node.opts.tools.iter().cloned());
    let id = leaves.len();
    leaves.push(Leaf {
        unit,
        raw_deps,
        deps: Vec::new(),
        reqs,
        serial: inherited.serial || node.opts.serial,
        requires,
        precondition_skip: None,
        unmet_requires: None,
        gated_by: None,
        tags,
        switches,
        // Test-level only, by design: the leaf's own flag, never an ancestor's.
        falsifiable: node.falsifier.is_some(),
        covers: node.opts.covers.clone(),
        promises: node.opts.promises.clone(),
        inputs,
        live: node.opts.live.clone().or_else(|| inherited.live.clone()),
        tools,
        package: node.package.clone(),
    });
    id
}

/// The paths a selection may name a leaf by: each reported path, and for a member of a multi-file
/// suite (file index > 0) the same path without its file group, so `--node "<name>"` selects a test by
/// the name it was declared with whether or not its directory has a `suite.lua`. A single-file suite's
/// paths carry no file group, so nothing is stripped there.
fn selectable_paths(unit: &PlanUnit) -> Vec<String> {
    unit.items().into_iter().flat_map(item_paths).collect()
}

/// One item's selectable paths: its reported path, and without its file group in a multi-file suite.
fn item_paths(item: &PlanItem) -> Vec<String> {
    let mut paths = vec![item.path.clone()];
    if item.file > 0 {
        if let Some((_file_group, within)) = item.path.split_once(" › ") {
            paths.push(within.to_string());
        }
    }
    paths
}

/// Narrow a plan to the selection, pulling in the dependencies of every selected leaf (an outcome
/// gate can't be evaluated against a node that never ran) and remapping leaf-id edges. Returns the
/// surviving plan and how many leaves were deselected. Flows are atomic: a flow is selected if ANY
/// of its step paths match.
pub(super) fn apply_selection(plan: Plan, sel: &Selection) -> (Plan, usize, Vec<(String, usize)>) {
    if sel.is_empty() {
        return (plan, 0, Vec::new());
    }
    let mut keep = vec![false; plan.leaves.len()];
    for (i, leaf) in plan.leaves.iter().enumerate() {
        let paths = selectable_paths(&leaf.unit);
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        if sel.selects(&paths, &leaf.tags, &leaf.covers) {
            keep[i] = true;
        }
    }
    let mut plan = plan;
    for (leaf, _) in plan.leaves.iter_mut().zip(&keep).filter(|(_, k)| **k) {
        mark_unnamed_steps(&mut leaf.unit, &sel.nodes);
    }
    narrow_plan(plan, keep)
}

/// A flow named at some of its steps (`--node "<flow> › <step>"`) runs whole, as a flow is atomic, but only the
/// named steps were asked for: the others are marked as in the run for them ([`PlanItem::dependency_only`]), so
/// falsify judges the named step over the steps before it (docs/design/lifecycle.md#falsify-judges-the-selected).
fn mark_unnamed_steps(unit: &mut PlanUnit, nodes: &[String]) {
    let PlanUnit::Flow { steps } = unit else { return };
    let named: Vec<bool> = steps.iter().map(|s| item_paths(s).iter().any(|p| nodes.iter().any(|n| n == p))).collect();
    if !named.contains(&true) || !named.contains(&false) {
        return;
    }
    for (step, _) in steps.iter_mut().zip(&named).filter(|(_, n)| !**n) {
        step.dependency_only = true;
    }
}

/// Narrow a plan to the leaves carrying an effective spec flag (`--specs`): the burndown
/// selector. Graduated leaves are ordinary tests again and count as deselected, exactly like an
/// unmatched `-k` — the spec surface is precisely what is still open (or wrongly green).
/// `prova falsify` selects exactly the leaves that declare a mutation. A proof without one is not
/// a failure — most proofs will never declare one — it is simply not what this pass is about. One
/// an earlier selection pulled in only as a dependency was not asked for, so it stays only under a
/// dependent that is.
pub(super) fn apply_falsify_filter(plan: Plan, enabled: bool) -> (Plan, usize, Vec<(String, usize)>) {
    if !enabled {
        return (plan, 0, Vec::new());
    }
    let keep = plan.leaves.iter().map(|l| l.falsifiable && !l.unit.dependency_only()).collect();
    narrow_plan(plan, keep)
}

/// Hold back the opt-in classes nobody asked for: a leaf carrying switches runs only when every
/// one is thrown (docs/design/manifest.md#switches-not-env-capabilities). Two escapes, by design:
/// a thrown switch (`-s`, or a profile's/`[run]`'s `switches`), and an exact `--node` naming the
/// leaf — deselecting a test the caller named precisely would be the swallowed-selector
/// dishonesty; fuzzy `-k`/`--tags` matches never imply a throw. Returns the per-class held-back
/// counts beside the usual narrowing facts, for the one-line summary.
/// Per-class held-back counts: switch class → how many leaves it kept out of this run.
pub(super) type SwitchedOff = std::collections::BTreeMap<String, usize>;

/// Each leaf a switch held back, by reported path and file, with the first switch not thrown.
pub(super) type HeldBySwitch = Vec<(String, usize, String)>;

pub(super) fn apply_switch_filter(
    plan: Plan,
    thrown: &std::collections::BTreeSet<String>,
    sel: &Selection,
) -> (Plan, usize, Vec<(String, usize)>, SwitchedOff, HeldBySwitch) {
    let mut off: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    let mut by: HashMap<(String, usize), String> = HashMap::new();
    let keep: Vec<bool> = plan
        .leaves
        .iter()
        .map(|l| {
            if l.switches.iter().all(|s| thrown.contains(s)) {
                return true;
            }
            if l.unit.leaf_paths().iter().any(|p| sel.nodes.iter().any(|n| n == p)) {
                return true;
            }
            for s in l.switches.iter().filter(|s| !thrown.contains(*s)) {
                *off.entry(s.clone()).or_insert(0) += 1;
            }
            if let Some(first) = l.switches.iter().find(|s| !thrown.contains(*s)) {
                for item in l.unit.items() {
                    by.insert((item.path.clone(), item.file), first.clone());
                }
            }
            false
        })
        .collect();
    let (plan, deselected, dropped) = narrow_plan(plan, keep);
    // What was dropped, not what was marked: a leaf a kept one depends on came back in as a gate.
    let held =
        dropped.iter().filter_map(|(p, f)| by.get(&(p.clone(), *f)).map(|s| (p.clone(), *f, s.clone()))).collect();
    (plan, deselected, dropped, off, held)
}

/// Narrow to one side of the promise⇄proof state duality: `promises_only` keeps the open promises,
/// `proofs_only` keeps the settled proofs (its mirror). At most one is set — the CLI rejects both —
/// and neither set means no filter.
pub(super) fn apply_specs_filter(
    plan: Plan,
    promises_only: bool,
    proofs_only: bool,
) -> (Plan, usize, Vec<(String, usize)>) {
    if !promises_only && !proofs_only {
        return (plan, 0, Vec::new());
    }
    let keep =
        plan.leaves.iter().map(|l| if proofs_only { l.promises.is_none() } else { l.promises.is_some() }).collect();
    narrow_plan(plan, keep)
}

/// `--resume` (docs/plans/resume.md#phase-1a): hold back every leaf whose items ALL passed in the
/// matched prior run. A flow is atomic, so one unreused step runs the whole flow. The dependency
/// closure is `narrow_plan`'s: a reused leaf that an executing leaf depends on is kept and runs
/// again, because an outcome gate is evaluated against a node of THIS run. The returned paths are
/// the leaves actually held back, not the reuse set the caller offered.
pub(super) fn apply_reuse_filter(
    plan: Plan,
    reuse: &std::collections::BTreeSet<String>,
    file_paths: &[PathBuf],
) -> (Plan, usize, Vec<(String, usize)>) {
    if reuse.is_empty() {
        return (plan, 0, Vec::new());
    }
    let keep = plan
        .leaves
        .iter()
        .map(|l| {
            let items = l.unit.items();
            items.is_empty()
                || !items.iter().all(|item| {
                    reuse.contains(&qualify_leaf_path(&item.path, file_paths.get(item.file).map(PathBuf::as_path)))
                })
        })
        .collect();
    narrow_plan(plan, keep)
}

/// `--touched` (crate::touched): keep each leaf a change's paths reach by what it declares it
/// reads, or by its own proof file, and every leaf that can't be judged by paths (undeclared, live,
/// `cargo:dep-info`), with the dependency closure of each as any selection keeps it. Every leaf
/// stays when the change touches what any proof may read (the manifest, `.prova/`, a Lua helper),
/// or when the run has no package root to read the paths against. Left leaves come back as
/// dropped paths, so the record names them among what the run deselected.
pub(super) fn apply_touched_filter(
    plan: Plan,
    config: &RunConfig,
    file_paths: &[PathBuf],
) -> (Plan, usize, Vec<(String, usize)>, Option<crate::model::TouchedAccount>) {
    let (Some(paths), root) = (config.touched.as_deref(), config.project_dir.as_deref()) else {
        return (plan, 0, Vec::new(), None);
    };
    let n = plan.leaves.len();
    let Some(root) = root else {
        let whole = Some("the run has no package root to read the paths against".to_string());
        return (
            plan,
            0,
            Vec::new(),
            Some(crate::model::TouchedAccount { regardless: n, whole, ..Default::default() }),
        );
    };
    let touched = crate::touched::Touched::new(paths, root);
    if let Some(why) = touched.whole() {
        return (
            plan,
            0,
            Vec::new(),
            Some(crate::model::TouchedAccount {
                regardless: n,
                whole: Some(why),
                outside: touched.outside(),
                ..Default::default()
            }),
        );
    }
    let mut account = crate::model::TouchedAccount { outside: touched.outside(), ..Default::default() };
    let keep: Vec<bool> = plan
        .leaves
        .iter()
        .map(|leaf| {
            let judged = leaf.keyed() && !leaf.reads_beyond_paths();
            if !judged {
                account.regardless += 1;
                return true;
            }
            let own = leaf
                .unit
                .items()
                .iter()
                .any(|item| file_paths.get(item.file).is_some_and(|f| touched.names(&root_relative(f, root))));
            let met = own || touched.meets(&leaf.path_inputs());
            if met {
                account.met += 1;
            }
            met
        })
        .collect();
    let (plan, deselected, dropped) = narrow_plan(plan, keep);
    account.left = dropped.len();
    (plan, deselected, dropped, Some(account))
}

/// What a carried leaf's event says of it: [`narrow_plan`] hands back only paths, and a carried leaf never runs.
pub(super) struct CarriedLeaf {
    pub(super) path: String,
    pub(super) file: Option<String>,
    pub(super) line: Option<u32>,
    pub(super) tags: Vec<String>,
}

/// Every leaf of `plan` by its file-qualified path, read before the reuse filter drops the ones it carries.
pub(super) fn carried_leaves(plan: &Plan, file_paths: &[PathBuf]) -> BTreeMap<String, CarriedLeaf> {
    plan.leaves
        .iter()
        .flat_map(|l| l.unit.items())
        .map(|item| {
            let file = file_paths.get(item.file).map(PathBuf::as_path);
            let leaf = CarriedLeaf {
                path: item.path.clone(),
                file: file.map(|f| f.to_string_lossy().into_owned()),
                line: item.line,
                tags: item.tags.clone(),
            };
            (qualify_leaf_path(&item.path, file), leaf)
        })
        .collect()
}

/// Input-keyed reuse, planned (docs/plans/resume.md#phase-2): the reuse key of every item of every
/// leaf that declares `inputs` (file-qualified path → key), and — under `--reuse` — the ones with a
/// filed pass (path → the run that executed it). Keys are computed against the package root, so a
/// run with no root, or no store, computes none and the default (always execute) holds.
pub(super) fn plan_input_reuse(
    plan: &Plan,
    file_paths: &[PathBuf],
    config: &RunConfig,
) -> InputPlan {
    let mut keys = BTreeMap::new();
    let (Some(ir), Some(root)) = (&config.input_reuse, &config.project_dir) else {
        return InputPlan::default();
    };
    let mut files: HashMap<usize, (String, String)> = HashMap::new();
    // Each declared tool is asked once per run, whichever leaves name it.
    let mut answers: BTreeMap<String, crate::reuse::ToolAnswer> = BTreeMap::new();
    for leaf in plan.leaves.iter().filter(|l| l.keyed()) {
        for tool in &leaf_tools(leaf) {
            answers
                .entry(tool.clone())
                .or_insert_with(|| crate::reuse::ask_tool(tool, root, crate::reuse::TOOL_WITHIN));
        }
    }
    if !plan.leaves.iter().any(Leaf::keyed) {
        return InputPlan { keys, ..InputPlan::default() };
    }
    // The host's parts and the packages are the same for every leaf of the run: read once.
    let host = match gather_host(root) {
        Ok(h) => h,
        Err(why) => {
            crate::errln!("prova: --reuse: {why}: every leaf executes, never carried");
            return InputPlan { keys, ..InputPlan::default() };
        }
    };
    let packages = crate::reuse::key::packages_digest(&config.key_packages());
    let env = |v: &str| std::env::var(v).ok();
    let mut said: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for leaf in plan.leaves.iter().filter(|l| l.keyed()) {
        // A tool that gave no answer leaves the leaf unkeyed: it executes, never carried on a
        // version nobody read (said once per reason, on the run's own stderr).
        let tools = match crate::reuse::tools_digest(&leaf_tools(leaf), &answers) {
            Ok(d) => d,
            Err(why) => {
                if said.insert(why.clone()) {
                    crate::errln!("prova: --reuse: {why}: its leaves execute, never carried");
                }
                continue;
            }
        };
        // `cargo:dep-info` (crate::cargo_deps) isn't read here: the build dir holds whatever the
        // last builds there compiled, which may be another command's. Its leaf is keyed on what it
        // declares beside it, and the key says its kind, so the pass is filed with the reads this
        // leaf's own run left and carries only while they hold (reuse::carried; L m/60180).
        let reads = leaf.inputs.iter().any(|i| i == crate::cargo_deps::DEP_INFO);
        let inputs = crate::reuse::inputs_digest(&leaf.path_inputs(), root);
        let named = crate::reuse::key::env_digest(&leaf.inputs, &env);
        for item in leaf.unit.items() {
            let file = file_paths.get(item.file).map(PathBuf::as_path);
            let (rel, digest) = files.entry(item.file).or_insert_with(|| match file {
                Some(f) => (root_relative(f, root), crate::reuse::file_digest(f)),
                None => (String::new(), "unreadable".into()),
            });
            let path = qualify_leaf_path(&item.path, file);
            let key = crate::reuse::key::Key {
                version: crate::reuse::KEY_VERSION,
                leaf: &path,
                file: rel,
                definition: digest,
                inputs: &inputs,
                tools: &tools,
                env: &named,
                host: &host,
                packages: &packages,
                prova: env!("CARGO_PKG_VERSION"),
            }
            .digest();
            keys.insert(path, if reads { format!("{key}{}", crate::reuse::READS_SUFFIX) } else { key });
        }
    }
    if !ir.carry {
        return InputPlan { keys, ..InputPlan::default() };
    }
    let mut already: std::collections::BTreeSet<String> = config.reuse.keys().cloned().collect();
    let mut carried = crate::reuse::carried(ir.store.as_ref(), root, &keys, &already);
    // What this host filed carries first; only what it lacks is asked of other hosts' verdicts.
    already.extend(carried.keys().cloned());
    let across = crate::reuse::across::carried_across(ir.store.as_ref(), &keys, &already, &ir.take_from);
    if let Some(said) = &across.said {
        crate::errln!("{said}");
    }
    carried.extend(across.carried);
    InputPlan { keys, carried, unanswered: across.unanswered }
}

/// What input-keyed reuse planned: every leaf's key, the leaves carried (path → the run that
/// executed the green), and the leaves the state service didn't answer for, which execute.
#[derive(Debug, Default)]
pub(super) struct InputPlan {
    pub(super) keys: BTreeMap<String, String>,
    pub(super) carried: BTreeMap<String, String>,
    pub(super) unanswered: std::collections::BTreeSet<String>,
}

/// The host's parts of every key, read from this host: the compiler `root` resolves, asked bounded.
fn gather_host(root: &Path) -> Result<crate::reuse::key::HostFacts, String> {
    let env = |v: &str| std::env::var(v).ok();
    let vars = || std::env::vars().collect();
    let ask = |tool: &str| crate::reuse::ask_tool(tool, root, crate::reuse::TOOL_WITHIN);
    let found = |program: &str| crate::reuse::key::on_path(program, std::env::var_os("PATH").as_deref());
    let resolve = |p: &Path| std::fs::canonicalize(p).ok();
    let read = |p: &Path| std::fs::read(p).ok();
    crate::reuse::key::HostFacts::gather(&crate::reuse::key::HostReads {
        env: &env,
        vars: &vars,
        ask: &ask,
        found: &found,
        resolve: &resolve,
        read: &read,
    })
}

/// A leaf's tools as its key reads them: what it declares, plus, for a `cargo:dep-info` leaf,
/// [`crate::cargo_deps::TOOLCHAIN`] when it doesn't name it. Its expansion leaves the toolchain's
/// sysroot out as pinned by tools, so that pin is always in its key (D m/60432).
fn leaf_tools(leaf: &Leaf) -> Vec<String> {
    let mut tools = leaf.tools.clone();
    let reads = leaf.inputs.iter().any(|i| i == crate::cargo_deps::DEP_INFO);
    if reads && !tools.iter().any(|t| t == crate::cargo_deps::TOOLCHAIN) {
        tools.push(crate::cargo_deps::TOOLCHAIN.to_string());
    }
    tools
}

/// `file` relative to `root`, `/`-separated — trying the canonical spellings too (a symlinked temp
/// dir, a `./` in the manifest path), because an absolute fallback makes the key location-dependent.
fn root_relative(file: &Path, root: &Path) -> String {
    let rel = file.strip_prefix(root).ok().map(Path::to_path_buf).or_else(|| {
        let (f, r) = (file.canonicalize().ok()?, root.canonicalize().ok()?);
        f.strip_prefix(r).ok().map(Path::to_path_buf)
    });
    crate::modules::emit_path(rel.as_deref().unwrap_or(file)).replace('\\', "/")
}

/// Keep exactly the marked leaves plus the dependency closure of every one of them (an outcome
/// gate can't be evaluated against a node that never ran), remapping leaf-id edges. Returns the
/// surviving plan and the reported path of every leaf that was dropped.
///
/// The dropped PATHS, not a count: a run that deselected everything and a run that deselected
/// nothing relevant report the same number, and the run record has to be able to tell a reader
/// which proofs produced no evidence. Naming them is the whole point (docs/plans/agent-reliability.md).
pub(super) fn narrow_plan(mut plan: Plan, mut keep: Vec<bool>) -> (Plan, usize, Vec<(String, usize)>) {
    // Dependency closure: selected leaves drag their upstream gates in, transitively.
    let mut work: Vec<usize> = keep.iter().enumerate().filter_map(|(i, &k)| k.then_some(i)).collect();
    let mut pulled_in = Vec::new();
    while let Some(i) = work.pop() {
        for &d in &plan.leaves[i].deps {
            if !keep[d] {
                keep[d] = true;
                work.push(d);
                pulled_in.push(d);
            }
        }
    }
    // Never unmarked by a later filter that would keep it: every filter has to ask for a leaf to select it.
    for d in pulled_in {
        plan.leaves[d].unit.mark_dependency_only();
    }
    // The COUNT is leaves, as it has always been — a flow is one schedulable unit however many
    // steps it has, and `deselected` is a scheduling fact. The PATHS are per leaf-path, because a
    // reader of the record needs the individual proofs, and a deselected leaf emits no event to
    // carry its file — this is the only chance to learn which file it came from.
    let deselected = keep.iter().filter(|&&k| !k).count();
    let dropped: Vec<(String, usize)> = plan
        .leaves
        .iter()
        .enumerate()
        .filter(|(i, _)| !keep[*i])
        .flat_map(|(_, leaf)| leaf.unit.items().into_iter().map(|item| (item.path.clone(), item.file)))
        .collect();
    if deselected == 0 {
        return (plan, 0, dropped);
    }
    let mut remap = vec![usize::MAX; plan.leaves.len()];
    let mut kept = Vec::with_capacity(plan.leaves.len() - deselected);
    for (i, leaf) in plan.leaves.into_iter().enumerate() {
        if keep[i] {
            remap[i] = kept.len();
            kept.push(leaf);
        }
    }
    for leaf in &mut kept {
        leaf.deps = leaf.deps.iter().map(|&d| remap[d]).collect();
    }
    (Plan { leaves: kept }, deselected, dropped)
}

/// A leaf's reported path, prefixed with the stem of the file it was declared in.
///
/// The canonical address form for anything that has to name a leaf OUTSIDE a single run's console
/// output — the run record, `attest`. Two files may each declare a test called "it works", and an
/// address that cannot tell them apart lets one file's pass vouch for another file's skip.
///
/// Idempotent: the engine already prefixes the stem when a suite spans several files, so a path
/// that carries it is returned untouched.
pub fn qualify_leaf_path(path: &str, file: Option<&Path>) -> String {
    let Some(stem) = file.and_then(Path::file_stem).and_then(|s| s.to_str()) else {
        return path.to_string();
    };
    if path.split(" › ").next() == Some(stem) {
        path.to_string()
    } else {
        format!("{stem} › {path}")
    }
}

/// The `(path, file index)` of every item in `plan` that only its dependents brought into the run.
pub(super) fn pulled_in(plan: &Plan) -> Vec<(String, usize)> {
    let items = plan.leaves.iter().flat_map(|leaf| leaf.unit.items());
    items.filter(|item| item.dependency_only).map(|item| (item.path.clone(), item.file)).collect()
}

/// Each claim that a leaf of `plan` named in `held` (file-qualified paths) speaks for by its `claim:<id>` tag, and those
/// leaves, sorted. Empty when nothing held back spoke for a claim.
pub(super) fn claims_of(plan: &BTreeMap<String, CarriedLeaf>, held: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut claims: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for path in held {
        let Some(leaf) = plan.get(path) else { continue };
        for claim in leaf.tags.iter().filter_map(|tag| crate::ledger::claim_of(tag)) {
            claims.entry(claim.to_string()).or_default().push(path.clone());
        }
    }
    for leaves in claims.values_mut() {
        leaves.sort();
        leaves.dedup();
    }
    claims
}

/// Qualify a batch of `(path, file index)` pairs against the collector's file table.
/// Each leaf a switch held back, by its file-qualified path, with its switch.
pub(super) fn qualify_held(held: HeldBySwitch, file_paths: &[PathBuf]) -> std::collections::BTreeMap<String, String> {
    held.into_iter().map(|(p, f, s)| (qualify_leaf_path(&p, file_paths.get(f).map(PathBuf::as_path)), s)).collect()
}

pub(super) fn qualify_all(dropped: Vec<(String, usize)>, file_paths: &[PathBuf]) -> Vec<String> {
    dropped
        .into_iter()
        .map(|(path, file)| qualify_leaf_path(&path, file_paths.get(file).map(PathBuf::as_path)))
        .collect()
}

/// Turn each leaf's node-level `raw_deps` (which may point at a group) into concrete leaf-id edges,
/// dropping any self-edge.
pub(super) fn expand_deps(leaves: &mut [Leaf], node_leaves: &HashMap<NodeIx, Vec<usize>>) {
    for (i, leaf) in leaves.iter_mut().enumerate() {
        let raw = std::mem::take(&mut leaf.raw_deps);
        let mut set = std::collections::BTreeSet::new();
        for dep_ix in raw {
            if let Some(dep_leaves) = node_leaves.get(&dep_ix) {
                for &dl in dep_leaves {
                    if dl != i {
                        set.insert(dl);
                    }
                }
            }
        }
        leaf.deps = set.into_iter().collect();
    }
}

/// Kahn-style reachability over the leaf DAG. Returns the names of leaves caught in a cycle, if any.
/// (Handle references are backward in definition order, so a cycle is practically unreachable from
/// valid Lua — this is a defensive collection-time guard the design mandates.)
pub(super) fn find_cycle(leaves: &[Leaf]) -> Option<Vec<String>> {
    let n = leaves.len();
    let mut resolved = vec![false; n];
    let mut remaining = n;
    while remaining > 0 {
        let mut progressed = false;
        for i in 0..n {
            if resolved[i] {
                continue;
            }
            if leaves[i].deps.iter().all(|&d| resolved[d]) {
                resolved[i] = true;
                remaining -= 1;
                progressed = true;
            }
        }
        if !progressed {
            return Some((0..n).filter(|&i| !resolved[i]).map(|i| unit_name(&leaves[i]).to_string()).collect());
        }
    }
    None
}

/// A leaf's display name for messages — its first reported path (the flow/test name with ancestry).
pub(super) fn unit_name(leaf: &Leaf) -> &str {
    leaf.unit.leaf_paths().first().copied().unwrap_or("<unit>")
}

/// The reserved token that makes `serial` work: a serial leaf takes it exclusively while every
/// other leaf takes it shared, so RW semantics alone enforce "never concurrent with anything".
pub(super) const SERIAL_TOKEN: &str = "__prova_serial__";

pub(super) fn build_plan(col: &Collector, caps: &Capabilities) -> mlua::Result<Plan> {
    // Spec flags and proves attributes are test-level only (api-freeze §5, revised): either on a
    // group would need the whole inheritance/graduation ceremony back. Refuse with the fix.
    for node in &col.nodes {
        if !matches!(node.kind, NodeKind::Group) {
            continue;
        }
        let name = if node.name.is_empty() { "the suite".to_string() } else { format!("group {:?}", node.name) };
        if node.opts.promises.is_some() {
            return Err(mlua::Error::RuntimeError(format!(
                "promises is test-level only — flag each open test, not {name}"
            )));
        }
        if node.opts.proves.is_some() {
            return Err(mlua::Error::RuntimeError(format!(
                "proves is test-level only — annotate each test, not {name}"
            )));
        }
    }
    let mut leaves = Vec::new();
    let mut node_leaves = HashMap::new();
    collect_leaves(col, 0, &mut Vec::new(), &Inherited::default(), &mut leaves, &mut node_leaves);
    expand_deps(&mut leaves, &node_leaves);
    if let Some(cycle) = find_cycle(&leaves) {
        return Err(mlua::Error::RuntimeError(format!("dependency cycle detected among units: {}", cycle.join(", "))));
    }
    // Only pay the global-token cost when someone actually asked for serial execution. A serial
    // leaf holds it exclusively; everyone else reads it, so a serial leaf waits for all others to
    // drain and blocks new starts — exactly "process-wide exclusive".
    if leaves.iter().any(|l| l.serial) {
        for leaf in &mut leaves {
            leaf.reqs.push(ResourceReq {
                token: SERIAL_TOKEN.to_string(),
                shared: !leaf.serial,
                // Run-scoped by definition: `serial` is this run's own parallelism dial. The
                // reserved prefix also exempts it from the cross-instance file locks.
                machine: false,
            });
        }
    }
    // Resolve `requires`: a leaf with an unavailable capability is pre-skipped (not failed), while a
    // capability that is misconfigured rather than absent fails the plan.
    // Detect each distinct capability once — some detectors shell out (e.g. `docker info`).
    resolve_requires(&mut leaves, caps)?;
    Ok(Plan { leaves })
}

/// Set `precondition_skip` on any leaf whose `requires` are not satisfied.
///
/// A capability is an expression, not just a name: `"docker"` or `"dotnet >= 9"`. The outcome
/// distinguishes the ways it can go wrong, because they call for different actions — install the
/// tool, upgrade it, or fix the config:
///
/// - **absent**    → skip: "requires \"docker\" (unavailable)"
/// - **too old**   → skip: "requires \"dotnet >= 9\" (dotnet 8.0.421 does not satisfy >= 9)"
/// - **malformed** → an ERROR, not a skip: a constraint that can never parse would skip forever
///   and read as green, which is the vacuous green this contract exists to remove.
/// - **undeclared under a closed vocabulary** (`[capabilities] "*" = "error"`) → an ERROR, same
///   reasoning: a package that closed its vocabulary asked to be told, and a skip would leave the
///   run green while the name it never declared quietly gated a test out of existence.
///
/// The last two are the reason this returns a `Result`. It used to fold every outcome into a skip
/// whose *reason* was the error text — which made this function's own doc comment false, and made
/// `"*" = "error"` a noisier `"warn"` rather than a gate.
pub(super) fn resolve_requires(leaves: &mut [Leaf], caps: &Capabilities) -> mlua::Result<()> {
    let mut cache: HashMap<String, Result<Option<crate::engine::capabilities::Unmet>, String>> = HashMap::new();
    for leaf in leaves.iter_mut() {
        for cap in &leaf.requires {
            // `Ok(None)` = satisfied; `Ok(Some(reason))` = unmet, and why; `Err` = misconfigured.
            // Memoized: version probes shell out.
            let status = cache.entry(cap.clone()).or_insert_with(|| caps.expr_unmet(cap)).clone();
            let unmet = match status {
                Err(e) => return Err(mlua::Error::RuntimeError(e)),
                Ok(None) => None,
                Ok(Some(u)) => Some((format!("requires {cap:?} ({})", u.reason), u.definite)),
            };
            if let Some((reason, definite)) = unmet {
                leaf.gated_by = definite.then(|| cap.clone());
                // An unmet `requires` wins over the spec flag — nothing was observed, so there is
                // no outcome to invert. But "not applicable on this machine" and "not built
                // anywhere" are different facts with different remedies, and collapsing them into
                // one bare `skipped:` hides a standing backlog from anyone reading the run. The
                // skip stays a skip; it just stops pretending the spec isn't there.
                leaf.precondition_skip = Some(match &leaf.promises {
                    Some(spec) => format!("skipped: {reason} — still promised: {spec}"),
                    None => format!("skipped: {reason}"),
                });
                leaf.unmet_requires = Some(reason);
                break;
            }
        }
    }
    Ok(())
}
