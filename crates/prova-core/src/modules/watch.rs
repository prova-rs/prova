//! `watch` — proving how a source changes, not only what it ends as (docs/plans/state-transitions.md).
//!
//! A proof watches a source from before it drives the system, then judges the sequence of states the
//! source showed: the order `expect` names, a `forbid` list, an `invariant` at every state, and the
//! state that must settle within a bound (and, with `holds`, stay). The judgement is [`kernel`], pure and
//! clock-free; the host here samples on a `spawn_local` task beside the test body, as a mock serves.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use prova_clock::{Clock, Mono};

use mlua::{Function, Lua, LuaSerdeExt, ObjectLike, Table, UserData, UserDataMethods, Value};

/// The judgement, over samples already taken. Pure: no clock, no I/O, no Lua.
pub mod kernel {
    use std::time::Duration;

    /// A state as the kernel compares it: `None` is absent (the source returned nothing), `Some` the
    /// state's projection as text.
    pub type State = Option<String>;

    /// One read of the source, `at` after the watch began.
    #[derive(Clone, Debug, PartialEq)]
    pub enum Sample {
        /// A read that answered: the state it showed, and, when the proof's invariant failed on it, why.
        Seen { at: Duration, state: State, broken: Option<String> },
        /// A read that answered nothing: it raised (a torn write, a decode error) or outlasted its own
        /// bound. It is no state, never absent: it only widens the gap around it.
        Unread { at: Duration, why: String },
    }

    /// What the proof expects of the sequence.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Spec {
        /// The states that must each be seen, in this order. Others between them are allowed.
        pub expect: Vec<State>,
        /// States that must never be seen.
        pub forbid: Vec<State>,
        /// The state the source must reach.
        pub settles: State,
        /// The bound, from the watch's start, by which it must settle.
        pub within: Duration,
        /// How long the settled state must then hold.
        pub holds: Duration,
    }

    /// A run of equal states: where the sequence changed, and what lay between it and the run before.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Step {
        pub state: State,
        /// The first and last samples that showed it.
        pub first: Duration,
        pub last: Duration,
        /// The measured time since the run before it was last seen (zero for the first run).
        pub gap: Duration,
        /// Reads in that gap that answered nothing.
        pub unread: usize,
    }

    /// The outcome, judged in this order.
    #[derive(Clone, Debug, PartialEq)]
    pub enum Verdict {
        Settled { at: Duration },
        InvariantBroken { state: State, at: Duration, why: String },
        Forbidden { state: State, at: Duration },
        OutOfOrder { state: State, after: State, at: Duration },
        NotObserved { missing: State, before: Option<State>, after: State, gap: Duration, unread: usize },
        NotSettled { last: Option<State>, within: Duration, unread: usize },
        DidNotHold { settled: State, left_to: State, after: Duration },
    }

    impl Verdict {
        /// The outcome's name, as a proof reads it.
        pub fn outcome(&self) -> &'static str {
            match self {
                Verdict::Settled { .. } => "settled",
                Verdict::InvariantBroken { .. } => "invariant broken",
                Verdict::Forbidden { .. } => "forbidden",
                Verdict::OutOfOrder { .. } => "out of order",
                Verdict::NotObserved { .. } => "not observed",
                Verdict::NotSettled { .. } => "not settled",
                Verdict::DidNotHold { .. } => "did not hold",
            }
        }
    }

    /// A state as a sentence says it.
    pub fn name(state: &State) -> String {
        match state {
            None => "absent".to_string(),
            Some(s) => format!("{s:?}"),
        }
    }

    fn ms(d: Duration) -> String {
        format!("{}ms", d.as_millis())
    }

    impl std::fmt::Display for Verdict {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Verdict::Settled { at } => write!(f, "settled at {}", ms(*at)),
                Verdict::InvariantBroken { state, at, why } => {
                    write!(f, "invariant broken at {} in state {}: {why}", ms(*at), name(state))
                }
                Verdict::Forbidden { state, at } => write!(f, "forbidden state {} seen at {}", name(state), ms(*at)),
                Verdict::OutOfOrder { state, after, at } => write!(
                    f,
                    "out of order: {} came back at {}, after {}, which `expect` puts after it",
                    name(state),
                    ms(*at),
                    name(after)
                ),
                Verdict::NotObserved { missing, before, after, gap, unread } => {
                    let from = match before {
                        Some(b) => format!("between {} and {}", name(b), name(after)),
                        None => format!("before the first state seen, {}", name(after)),
                    };
                    write!(
                        f,
                        "not observed: {} was never seen, {from}; the samples around it were {} apart",
                        name(missing),
                        ms(*gap)
                    )?;
                    if *unread > 0 {
                        write!(f, " and {unread} read(s) in it answered nothing (unread, not skipped)")?;
                    }
                    write!(f, ". The system may have skipped it, or passed through it between samples: sample faster, or watch a source that keeps its history")
                }
                Verdict::NotSettled { last, within, unread } => {
                    let last = match last {
                        Some(s) => format!("the last state seen was {}", name(s)),
                        None => "no read answered".to_string(),
                    };
                    write!(f, "not settled within {}: {last}", ms(*within))?;
                    if *unread > 0 {
                        write!(f, " ({unread} read(s) answered nothing)")?;
                    }
                    Ok(())
                }
                Verdict::DidNotHold { settled, left_to, after } => write!(
                    f,
                    "did not hold: settled in {}, then left for {} {} later",
                    name(settled),
                    name(left_to),
                    ms(*after)
                ),
            }
        }
    }

    /// The sequence of states the samples show, equal neighbours collapsed. An unread sample never
    /// starts or ends a run: it is counted in the gap before the next state that differs.
    pub fn steps(samples: &[Sample]) -> Vec<Step> {
        let mut out: Vec<Step> = Vec::new();
        let mut unread = 0;
        for s in samples {
            match s {
                Sample::Unread { .. } => unread += 1,
                Sample::Seen { at, state, .. } => match out.last_mut() {
                    Some(run) if run.state == *state => {
                        run.last = *at;
                        unread = 0;
                    }
                    prev => {
                        let gap = prev.map(|p| at.saturating_sub(p.last)).unwrap_or_default();
                        out.push(Step { state: state.clone(), first: *at, last: *at, gap, unread });
                        unread = 0;
                    }
                },
            }
        }
        out
    }

    /// When the settled state was first seen, if it was.
    fn settled_at(samples: &[Sample], spec: &Spec) -> Option<Duration> {
        samples.iter().find_map(|s| match s {
            Sample::Seen { at, state, .. } if *state == spec.settles => Some(*at),
            _ => None,
        })
    }

    /// Whether the watch has seen enough to be judged at `now`: settled and held, or past its bound.
    pub fn finished(samples: &[Sample], spec: &Spec, now: Duration) -> bool {
        match settled_at(samples, spec) {
            Some(at) if now >= at + spec.holds => true,
            _ => now >= spec.within,
        }
    }

    /// Judge the samples against the spec.
    pub fn judge(samples: &[Sample], spec: &Spec) -> Verdict {
        for s in samples {
            if let Sample::Seen { at, state, broken: Some(why) } = s {
                return Verdict::InvariantBroken { state: state.clone(), at: *at, why: why.clone() };
            }
        }
        let steps = steps(samples);
        if let Some(step) = steps.iter().find(|s| spec.forbid.contains(&s.state)) {
            return Verdict::Forbidden { state: step.state.clone(), at: step.first };
        }
        let settle = steps.iter().position(|s| s.state == spec.settles && s.first <= spec.within);
        let walked = settle.map(|i| &steps[..=i]).unwrap_or(&steps[..]);
        let mut next = 0;
        for (i, step) in walked.iter().enumerate() {
            let before = i.checked_sub(1).map(|p| walked[p].state.clone());
            if next < spec.expect.len() && step.state == spec.expect[next] {
                next += 1;
            } else if spec.expect[next..].contains(&step.state) {
                // A later expected state came first: the one owed before it was never seen.
                return Verdict::NotObserved {
                    missing: spec.expect[next].clone(),
                    before,
                    after: step.state.clone(),
                    gap: step.gap,
                    unread: step.unread,
                };
            } else if spec.expect[..next].contains(&step.state) {
                return Verdict::OutOfOrder {
                    state: step.state.clone(),
                    after: before.unwrap_or(None),
                    at: step.first,
                };
            }
        }
        let Some(settle) = settle else {
            let unread = samples.iter().filter(|s| matches!(s, Sample::Unread { .. })).count();
            return Verdict::NotSettled { last: steps.last().map(|s| s.state.clone()), within: spec.within, unread };
        };
        // Settled, but owing an expected state the walk never reached (`settles` named apart from `expect`).
        if let Some(missing) = spec.expect.get(next) {
            let step = &steps[settle];
            return Verdict::NotObserved {
                missing: missing.clone(),
                before: settle.checked_sub(1).map(|p| steps[p].state.clone()),
                after: step.state.clone(),
                gap: step.gap,
                unread: step.unread,
            };
        }
        let at = steps[settle].first;
        if let Some(left) = steps.get(settle + 1) {
            return Verdict::DidNotHold {
                settled: spec.settles.clone(),
                left_to: left.state.clone(),
                after: left.first.saturating_sub(at),
            };
        }
        Verdict::Settled { at }
    }
}

use kernel::{Sample, Spec, State};

/// The address `watch.absent` points at: a sentinel only by identity, as `json.null` is.
static ABSENT: u8 = 0;

fn absent() -> Value {
    Value::LightUserData(mlua::LightUserData(std::ptr::addr_of!(ABSENT) as *mut std::ffi::c_void))
}

fn is_absent(v: &Value) -> bool {
    matches!(v, Value::Nil) || *v == absent()
}

/// A Lua value as the kernel compares it.
fn project(lua: &Lua, v: &Value) -> mlua::Result<State> {
    Ok(match v {
        _ if is_absent(v) => None,
        Value::String(s) => Some(s.to_string_lossy().to_string()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::Boolean(b) => Some(b.to_string()),
        Value::Table(_) => Some(lua.from_value::<serde_json::Value>(v.clone())?.to_string()),
        other => Some(format!("<{}>", other.type_name())),
    })
}

/// One sample as the host keeps it: the kernel's half, and the Lua values the invariant is called with.
struct Kept {
    sample: Sample,
    values: Option<(Value, Value)>,
}

struct Inner {
    clock: Clock,
    began: Mono,
    every: Duration,
    /// The per-read `timeout`, when the proof named one: `w:transitions` refuses one past its `within`.
    named_bound: Option<Duration>,
    kept: Vec<Kept>,
    task: Option<tokio::task::AbortHandle>,
}

/// A watch on one source.
#[derive(Clone)]
pub struct Watch {
    inner: Rc<RefCell<Inner>>,
}

impl Inner {
    /// How long since the watch began, on the run's clock.
    fn elapsed(&self) -> Duration {
        self.clock.now_mono().saturating_since(self.began)
    }
}

/// `fut`, bounded on the run's clock: `None` when `bound` passed first.
async fn bounded<F: std::future::Future>(clock: &Clock, bound: Duration, fut: F) -> Option<F::Output> {
    tokio::select! {
        out = fut => Some(out),
        _ = clock.sleep_async(bound) => None,
    }
}

/// What one read showed: the raw bytes (nil when absent) and its state, or why it answered nothing.
async fn read_once(
    clock: &Clock,
    source: &Function,
    read: &Option<Function>,
    bound: Duration,
) -> Result<(Value, Value), String> {
    let raw = match bounded(clock, bound, source.call_async::<Value>(())).await {
        None => return Err(format!("the read outlasted its bound of {}ms", bound.as_millis())),
        Some(Err(e)) => return Err(e.to_string()),
        Some(Ok(v)) => v,
    };
    if is_absent(&raw) {
        return Ok((Value::Nil, absent()));
    }
    let state = match read {
        None => raw.clone(),
        Some(f) => match bounded(clock, bound, f.call_async::<Value>(raw.clone())).await {
            None => return Err(format!("`read` outlasted its bound of {}ms", bound.as_millis())),
            Some(Err(e)) => return Err(format!("`read` raised: {e}")),
            Some(Ok(v)) => v,
        },
    };
    Ok((raw, if is_absent(&state) { absent() } else { state }))
}

fn keep(lua: &Lua, inner: &Rc<RefCell<Inner>>, got: Result<(Value, Value), String>) {
    let at = inner.borrow().elapsed();
    let kept = match got {
        Ok((raw, state)) => match project(lua, &state) {
            Ok(projected) => {
                Kept { sample: Sample::Seen { at, state: projected, broken: None }, values: Some((state, raw)) }
            }
            Err(e) => Kept { sample: Sample::Unread { at, why: e.to_string() }, values: None },
        },
        Err(why) => Kept { sample: Sample::Unread { at, why }, values: None },
    };
    inner.borrow_mut().kept.push(kept);
}

fn opt_duration(opts: &Option<Table>, site: &str, key: &str, default: Duration) -> mlua::Result<Duration> {
    match opts {
        Some(t) => match t.get::<Option<String>>(key)? {
            Some(s) => crate::model::require_duration(site, key, &s).map_err(mlua::Error::RuntimeError),
            None => Ok(default),
        },
        None => Ok(default),
    }
}

/// `watch.source(t, fn, opts)`: the first sample before it returns, then one each `every`.
async fn start(lua: Lua, ctx: Value, source: Function, opts: Option<Table>) -> mlua::Result<Watch> {
    let every = opt_duration(&opts, "watch", "every", Duration::from_millis(100))?;
    let bound = opt_duration(&opts, "watch", "timeout", Duration::from_secs(10))?;
    let named_bound = match &opts {
        Some(t) if t.contains_key("timeout")? => Some(bound),
        _ => None,
    };
    let read: Option<Function> = match &opts {
        Some(t) => t.get("read")?,
        None => None,
    };
    // The run's one clock (docs/design/clock.md#one-clock), handed in as the state's app data.
    let clock = lua
        .app_data_ref::<Clock>()
        .map(|c| c.clone())
        .ok_or_else(|| mlua::Error::RuntimeError("watch: no clock was handed to this Lua state".into()))?;
    let began = clock.now_mono();
    let inner =
        Rc::new(RefCell::new(Inner { clock: clock.clone(), began, every, named_bound, kept: Vec::new(), task: None }));
    let got = read_once(&clock, &source, &read, bound).await;
    keep(&lua, &inner, got);
    let task = {
        let (lua, inner) = (lua.clone(), inner.clone());
        tokio::task::spawn_local(async move {
            loop {
                clock.sleep_async(every).await;
                let got = read_once(&clock, &source, &read, bound).await;
                keep(&lua, &inner, got);
            }
        })
    };
    inner.borrow_mut().task = Some(task.abort_handle());
    let watch = Watch { inner };
    let stopper = watch.clone();
    let stop = lua.create_function(move |_, ()| {
        stopper.stop();
        Ok(())
    })?;
    call_on(&ctx, "defer", stop)?;
    Ok(watch)
}

/// `v:name(args)` on a test context or a matcher, whichever kind of Lua object it is.
fn call_on(v: &Value, name: &str, args: impl mlua::IntoLuaMulti) -> mlua::Result<Value> {
    match v {
        Value::UserData(u) => u.call_method(name, args),
        Value::Table(t) => t.call_method(name, args),
        other => Err(mlua::Error::RuntimeError(format!(
            "watch: the first argument is the test (`t`), not a {}",
            other.type_name()
        ))),
    }
}

impl Watch {
    fn stop(&self) {
        if let Some(task) = self.inner.borrow_mut().task.take() {
            task.abort();
        }
    }

    fn samples(&self) -> Vec<Sample> {
        self.inner.borrow().kept.iter().map(|k| k.sample.clone()).collect()
    }
}

/// A list of states as the spec spells them, each projected.
fn states_of(lua: &Lua, t: &Table, key: &str) -> mlua::Result<Vec<State>> {
    match t.get::<Option<Table>>(key)? {
        None => Ok(Vec::new()),
        Some(list) => (1..=list.raw_len()).map(|i| project(lua, &list.raw_get::<Value>(i)?)).collect(),
    }
}

fn spec_of(lua: &Lua, t: &Table) -> mlua::Result<(Spec, Option<Function>)> {
    let expect = states_of(lua, t, "expect")?;
    let settles = match t.get::<Value>("settles")? {
        Value::Nil => match expect.last() {
            Some(last) => last.clone(),
            None => {
                return Err(mlua::Error::RuntimeError(
                    "w:transitions: name the state it settles in, `settles = …`, or list `expect`".into(),
                ))
            }
        },
        v => project(lua, &v)?,
    };
    let opts = Some(t.clone());
    let spec = Spec {
        expect,
        forbid: states_of(lua, t, "forbid")?,
        settles,
        within: opt_duration(&opts, "w:transitions", "within", Duration::from_secs(30))?,
        holds: opt_duration(&opts, "w:transitions", "holds", Duration::ZERO)?,
    };
    Ok((spec, t.get("invariant")?))
}

/// The steps as a proof reads them: `{ state, at_ms, gap_ms, unread }`.
fn steps_table(lua: &Lua, samples: &[Sample], kept: &[Value]) -> mlua::Result<Table> {
    let out = lua.create_table()?;
    for (i, step) in kernel::steps(samples).iter().enumerate() {
        let row = lua.create_table()?;
        let shown =
            kept.iter().find(|v| project(lua, v).ok().as_ref() == Some(&step.state)).cloned().unwrap_or_else(absent);
        row.set("state", shown)?;
        row.set("at_ms", step.first.as_millis() as i64)?;
        row.set("gap_ms", step.gap.as_millis() as i64)?;
        row.set("unread", step.unread as i64)?;
        out.raw_set(i + 1, row)?;
    }
    Ok(out)
}

/// Wait until the watch can be judged (settled and held, or past its bound), stop it, evaluate the
/// invariant at every state a read answered, and judge: `{ outcome, message, states }`.
async fn verdict(lua: &Lua, this: &Watch, spec: &Table) -> mlua::Result<Table> {
    let (spec, invariant) = spec_of(lua, spec)?;
    // Nested bounds, inner shorter: a read the proof bounded past the whole watch's could never be said.
    // The default read bound is cut by `within` instead, since the watch stops there.
    if let Some(read) = this.inner.borrow().named_bound.filter(|b| *b > spec.within) {
        return Err(mlua::Error::RuntimeError(format!(
            "w:transitions: a read's `timeout` ({}ms) is longer than `within` ({}ms): an inner bound must be shorter; lower the watch's `timeout` or raise `within`",
            read.as_millis(),
            spec.within.as_millis()
        )));
    }
    loop {
        let (now, every, clock) = {
            let inner = this.inner.borrow();
            (inner.elapsed(), inner.every, inner.clock.clone())
        };
        if kernel::finished(&this.samples(), &spec, now) {
            break;
        }
        clock.sleep_async(every.min(Duration::from_millis(50))).await;
    }
    this.stop();
    // The invariant, at every state a read answered with bytes: an unread sample never reaches it,
    // and an absent source has nothing for it to hold over.
    if let Some(invariant) = &invariant {
        let pending: Vec<(usize, Value, Value)> = this
            .inner
            .borrow()
            .kept
            .iter()
            .enumerate()
            .filter_map(|(i, k)| k.values.clone().map(|(s, raw)| (i, s, raw)))
            .filter(|(_, _, raw)| !is_absent(raw))
            .collect();
        for (i, state, raw) in pending {
            let broken = match invariant.call_async::<Value>((state, raw)).await {
                Ok(Value::Nil) | Ok(Value::Boolean(false)) => Some("the invariant returned false".to_string()),
                Ok(_) => None,
                Err(e) => Some(e.to_string()),
            };
            if let Sample::Seen { broken: slot, .. } = &mut this.inner.borrow_mut().kept[i].sample {
                *slot = broken;
            }
        }
    }
    let samples = this.samples();
    let verdict = kernel::judge(&samples, &spec);
    let result = lua.create_table()?;
    result.set("outcome", verdict.outcome())?;
    result.set("message", verdict.to_string())?;
    let values: Vec<Value> =
        this.inner.borrow().kept.iter().filter_map(|k| k.values.as_ref().map(|(s, _)| s.clone())).collect();
    result.set("states", steps_table(lua, &samples, &values)?)?;
    Ok(result)
}

impl UserData for Watch {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("stop", |_, this, ()| {
            this.stop();
            Ok(())
        });
        methods.add_method("states", |lua, this, ()| {
            let inner = this.inner.borrow();
            let values: Vec<Value> =
                inner.kept.iter().filter_map(|k| k.values.as_ref().map(|(s, _)| s.clone())).collect();
            let samples: Vec<Sample> = inner.kept.iter().map(|k| k.sample.clone()).collect();
            steps_table(lua, &samples, &values)
        });
        methods.add_async_method("verdict", |lua, this, spec: Table| async move { verdict(&lua, &this, &spec).await });
        methods.add_async_method("transitions", |lua, this, (t, spec): (Value, Table)| async move {
            let result = verdict(&lua, &this, &spec).await?;
            let (outcome, message): (String, String) = (result.get("outcome")?, result.get("message")?);
            let m = call_on(&t, "expect", (outcome, message))?;
            call_on(&m, "equals", "settled")?;
            Ok(result)
        });
    }
}

/// The `watch` global: `source`, `file`, and `absent`.
pub(crate) fn make(lua: &Lua) -> mlua::Result<Table> {
    let m = lua.create_table()?;
    m.set("absent", absent())?;
    m.set(
        "source",
        lua.create_async_function(|lua, (t, source, opts): (Value, Function, Option<Table>)| async move {
            super::runtime_only("watch.source")?;
            start(lua, t, source, opts).await
        })?,
    )?;
    m.set(
        "file",
        lua.create_async_function(|lua, (t, path, opts): (Value, String, Option<Table>)| async move {
            super::runtime_only("watch.file")?;
            let source = lua.create_function(move |lua, ()| match std::fs::read(&path) {
                Ok(bytes) => Ok(Value::String(lua.create_string(bytes)?)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Value::Nil),
                Err(e) => Err(mlua::Error::RuntimeError(format!("reading {path}: {e}"))),
            })?;
            start(lua, t, source, opts).await
        })?,
    )?;
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::kernel::*;
    use std::time::Duration;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }
    fn s(v: &str) -> State {
        Some(v.to_string())
    }
    fn seen(at: u64, state: State) -> Sample {
        Sample::Seen { at: ms(at), state, broken: None }
    }
    fn unread(at: u64) -> Sample {
        Sample::Unread { at: ms(at), why: "timed out".into() }
    }
    fn spec() -> Spec {
        Spec {
            expect: vec![None, s("Pending"), s("Running"), s("Ready")],
            forbid: vec![],
            settles: s("Ready"),
            within: ms(10_000),
            holds: Duration::ZERO,
        }
    }

    #[test]
    fn the_right_order_settles() {
        let v = judge(
            &[seen(0, None), seen(100, None), seen(200, s("Pending")), seen(300, s("Running")), seen(400, s("Ready"))],
            &spec(),
        );
        assert_eq!(v, Verdict::Settled { at: ms(400) });
    }

    #[test]
    fn settling_apart_from_expect_still_owes_every_expected_state() {
        let spec = Spec { expect: vec![s("A"), s("B")], settles: s("C"), ..spec() };
        let v = judge(&[seen(0, s("A")), seen(100, s("C"))], &spec);
        assert_eq!(v.outcome(), "not observed", "{v}");
        assert!(v.to_string().contains("\"B\" was never seen"), "{v}");
        let all = judge(&[seen(0, s("A")), seen(50, s("B")), seen(100, s("C"))], &spec);
        assert_eq!(all, Verdict::Settled { at: ms(100) });
    }

    #[test]
    fn states_expect_does_not_list_are_allowed_between() {
        let v = judge(
            &[
                seen(0, None),
                seen(100, s("Pending")),
                seen(150, s("ContainerCreating")),
                seen(200, s("Running")),
                seen(300, s("Ready")),
            ],
            &spec(),
        );
        assert_eq!(v.outcome(), "settled");
    }

    #[test]
    fn a_state_going_back_is_out_of_order() {
        let v = judge(
            &[
                seen(0, None),
                seen(100, s("Pending")),
                seen(200, s("Running")),
                seen(250, s("Pending")),
                seen(300, s("Ready")),
            ],
            &spec(),
        );
        assert_eq!(v.outcome(), "out of order", "{v}");
    }

    #[test]
    fn a_skipped_state_is_not_observed_with_its_measured_gap() {
        let v = judge(&[seen(0, None), seen(100, None), seen(900, s("Running")), seen(950, s("Ready"))], &spec());
        let Verdict::NotObserved { missing, gap, unread, .. } = &v else { panic!("{v:?}") };
        assert_eq!((missing.clone(), *gap, *unread), (s("Pending"), ms(800), 0), "{v}");
        let v = judge(&[seen(0, None), seen(100, s("Pending")), seen(900, s("Ready"))], &spec());
        let Verdict::NotObserved { missing, gap, .. } = &v else { panic!("{v:?}") };
        assert_eq!((missing.clone(), *gap), (s("Running"), ms(800)), "the gap is measured, not `every`: {v}");
    }

    #[test]
    fn an_unread_sample_is_no_state_and_is_said_beside_a_miss() {
        // A read that timed out between Pending and Ready is never absent: no absent→Ready transition.
        let samples = [seen(0, None), seen(100, s("Pending")), unread(300), seen(600, s("Ready"))];
        assert_eq!(steps(&samples).len(), 3, "the unread sample starts no run");
        let v = judge(&samples, &spec());
        let Verdict::NotObserved { missing, unread: n, .. } = &v else { panic!("{v:?}") };
        assert_eq!((missing.clone(), *n), (s("Running"), 1));
        assert!(v.to_string().contains("unread, not skipped"), "{v}");
        // Unread samples between equal states change nothing.
        let v = judge(
            &[
                seen(0, None),
                unread(50),
                seen(100, None),
                seen(200, s("Pending")),
                seen(300, s("Running")),
                seen(400, s("Ready")),
            ],
            &spec(),
        );
        assert_eq!(v.outcome(), "settled");
    }

    #[test]
    fn an_invariant_broken_at_any_state_is_named() {
        let mut samples = vec![seen(0, None), seen(100, s("Pending")), seen(200, s("Running")), seen(300, s("Ready"))];
        samples[2] = Sample::Seen { at: ms(200), state: s("Running"), broken: Some("node is missing".into()) };
        let v = judge(&samples, &spec());
        assert_eq!(v, Verdict::InvariantBroken { state: s("Running"), at: ms(200), why: "node is missing".into() });
    }

    #[test]
    fn a_forbidden_state_is_red_even_if_it_settles() {
        let mut sp = spec();
        sp.forbid = vec![s("Failed")];
        let v = judge(
            &[
                seen(0, None),
                seen(100, s("Pending")),
                seen(150, s("Failed")),
                seen(200, s("Running")),
                seen(300, s("Ready")),
            ],
            &sp,
        );
        assert_eq!(v, Verdict::Forbidden { state: s("Failed"), at: ms(150) });
    }

    #[test]
    fn no_settle_within_the_bound_is_not_settled() {
        let v = judge(&[seen(0, None), seen(100, s("Pending")), seen(200, s("Running"))], &spec());
        assert_eq!(v, Verdict::NotSettled { last: Some(s("Running")), within: ms(10_000), unread: 0 });
        let mut sp = spec();
        sp.within = ms(250);
        let v = judge(&[seen(0, None), seen(100, s("Pending")), seen(200, s("Running")), seen(300, s("Ready"))], &sp);
        assert_eq!(v.outcome(), "not settled", "a settle past the bound is late: {v}");
        let v = judge(&[unread(0), unread(100)], &spec());
        assert_eq!(v, Verdict::NotSettled { last: None, within: ms(10_000), unread: 2 });
    }

    #[test]
    fn leaving_the_settled_state_within_holds_did_not_hold() {
        let mut sp = spec();
        sp.holds = ms(500);
        let v = judge(
            &[
                seen(0, None),
                seen(100, s("Pending")),
                seen(200, s("Running")),
                seen(300, s("Ready")),
                seen(500, s("Running")),
            ],
            &sp,
        );
        assert_eq!(v, Verdict::DidNotHold { settled: s("Ready"), left_to: s("Running"), after: ms(200) });
    }

    #[test]
    fn finished_waits_for_the_hold_or_the_bound() {
        let mut sp = spec();
        sp.holds = ms(500);
        let samples = [seen(0, None), seen(300, s("Ready"))];
        assert!(!finished(&samples, &sp, ms(700)));
        assert!(finished(&samples, &sp, ms(800)));
        assert!(!finished(&[seen(0, None)], &sp, ms(9_999)));
        assert!(finished(&[seen(0, None)], &sp, ms(10_000)));
    }
}
