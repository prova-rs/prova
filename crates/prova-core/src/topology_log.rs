//! What a run has up (docs/design/topologies.md#ps-shows-a-runs-topologies): each topology instance
//! the run's own factories provision, reported to the embedder as it starts, comes up and goes down.
//! Only the run path installs a log; the inhabited verbs keep their own record.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// One topology instance's step, keyed by an id unique within the process: a suite's topology and
/// a file's topology of the same name are two instances.
#[derive(Debug, Clone, PartialEq)]
pub enum TopologyEvent {
    /// The factory is running.
    Starting { id: u64, name: String },
    /// The factory returned; `value` is its JSON projection, as a holder records it.
    Up { id: u64, name: String, value: serde_json::Value },
    /// The instance's scope tore down, or its factory failed.
    Down { id: u64 },
}

/// Where a run's topology events go. Called from whichever worker provisions, so it is shared.
pub trait TopologyLog: Send + Sync {
    fn event(&self, event: TopologyEvent);
}

/// The log a [`crate::RunConfig`] carries.
pub type SharedTopologyLog = Arc<dyn TopologyLog>;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// One instance in flight. Dropping it says the instance is down, so a scope that tears down, a
/// factory that fails and a state that is dropped all end it the same way.
pub(crate) struct TopologyInstance {
    id: u64,
    name: String,
    log: SharedTopologyLog,
    down_on_drop: bool,
}

impl TopologyInstance {
    /// Says `name` is starting and returns its instance.
    pub(crate) fn start(log: &SharedTopologyLog, name: &str) -> TopologyInstance {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        log.event(TopologyEvent::Starting { id, name: name.to_string() });
        TopologyInstance { id, name: name.to_string(), log: Arc::clone(log), down_on_drop: true }
    }

    pub(crate) fn up(&self, value: serde_json::Value) {
        self.log.event(TopologyEvent::Up { id: self.id, name: self.name.clone(), value });
    }

    /// A `Scope.Run` instance has no scope to tear down in: it is up until the run ends, and the
    /// run's end clears its log.
    pub(crate) fn lasts_the_run(mut self) {
        self.down_on_drop = false;
    }
}

impl Drop for TopologyInstance {
    fn drop(&mut self) {
        if self.down_on_drop {
            self.log.event(TopologyEvent::Down { id: self.id });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Seen(Mutex<Vec<TopologyEvent>>);
    impl TopologyLog for Seen {
        fn event(&self, event: TopologyEvent) {
            self.0.lock().unwrap().push(event);
        }
    }

    #[test]
    fn an_instance_starts_comes_up_and_goes_down_on_drop() {
        let seen = Arc::new(Seen::default());
        let log: SharedTopologyLog = seen.clone();
        let a = TopologyInstance::start(&log, "node");
        let b = TopologyInstance::start(&log, "node");
        a.up(serde_json::json!({ "id": "i-1" }));
        drop(a);
        drop(b);
        let events = seen.0.lock().unwrap().clone();
        let ids: Vec<u64> = events
            .iter()
            .map(|e| match e {
                TopologyEvent::Starting { id, .. } | TopologyEvent::Up { id, .. } | TopologyEvent::Down { id } => *id,
            })
            .collect();
        assert_ne!(ids[0], ids[1], "two instances of one name are two ids");
        assert_eq!(ids, [ids[0], ids[1], ids[0], ids[0], ids[1]]);
        assert!(matches!(&events[2], TopologyEvent::Up { value, .. } if value["id"] == "i-1"));
        assert!(matches!(events[3], TopologyEvent::Down { .. }));
    }

    #[test]
    fn an_instance_that_lasts_the_run_is_not_said_down() {
        let seen = Arc::new(Seen::default());
        let log: SharedTopologyLog = seen.clone();
        let a = TopologyInstance::start(&log, "node");
        a.up(serde_json::json!({}));
        a.lasts_the_run();
        assert_eq!(seen.0.lock().unwrap().len(), 2, "starting and up, never down");
    }
}
