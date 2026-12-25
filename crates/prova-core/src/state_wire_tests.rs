//! Rows for the wire's host: a fake `prova.state.v1` server in-process on a localhost port, and the
//! [`ServiceStore`] driven against it (round trips, rule 5's read back, the outage outbox, reuse kept
//! off the service), plus the unconfigured store being the file store byte for byte.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::proto::state_server::{State, StateServer};
use super::proto::{
    self, AppendReply, AppendRequest, FollowRequest, GetReply, GetRequest, KeyVerdicts, ListReply, ListRequest,
    PutReply, PutRequest, Record, VerdictsReply, VerdictsRequest,
};
use super::*;

/// The fake's records and switches.
#[derive(Default)]
struct Data {
    logs: BTreeMap<i32, Vec<(String, Vec<u8>)>>,
    keyed: BTreeMap<(i32, String), Vec<u8>>,
    /// Answer every call `UNAVAILABLE` without doing it: the service is down.
    down: bool,
    /// Do appends and puts, then answer `UNAVAILABLE`: the write landed and its answer was lost.
    lose_replies: bool,
    /// Answer appends and puts `UNAVAILABLE` without doing them, while reads answer: a write outage.
    writes_down: bool,
    /// Hold every call unanswered (a service that accepted the connection and went quiet).
    hang: bool,
    /// Answer every call only after this long (a slow service that does answer).
    slow: Duration,
    /// Told each call as it arrives, before it is held or answered.
    arrived: Option<std::sync::mpsc::Sender<String>>,
    /// Every call, in order (`append flakes <key>`, `get runs <key>`, …).
    calls: Vec<String>,
    /// Keys past retention: a get answers no record and `past_retention`.
    past: std::collections::BTreeSet<String>,
    /// The most keys one List page answers (0: every key in one page).
    page: usize,
    /// The retention cutoff List answers.
    retained_from_ms: u64,
    /// The largest record a write may carry (0: no cap): a larger one is refused `record-over-cap`.
    cap: usize,
    /// Answer Verdicts `UNIMPLEMENTED`: a service that predates the call.
    no_verdicts: bool,
    /// Answer Verdicts past what was asked: every record under a key, and a key never asked (`k9`).
    overanswer: bool,
    /// The keys each Verdicts call asked, in order.
    asked: Vec<Vec<String>>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Data>>);

impl Fake {
    fn with<T>(&self, f: impl FnOnce(&mut Data) -> T) -> T {
        f(&mut self.0.lock().unwrap())
    }

    async fn call(&self, what: String) -> Result<(), tonic::Status> {
        let (hang, slow) = self.with(|d| {
            if let Some(tx) = &d.arrived {
                let _ = tx.send(what.clone());
            }
            (d.hang, d.slow)
        });
        if hang {
            // The fake's stand-in for a service that never answers; the client's bound ends the wait.
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        tokio::time::sleep(slow).await;
        self.with(|d| {
            let write = what.starts_with("append") || what.starts_with("put");
            d.calls.push(what);
            if d.down || (write && d.writes_down) {
                Err(tonic::Status::unavailable("down"))
            } else {
                Ok(())
            }
        })
    }

    /// Refuse a record over the cap, as the proto says: RESOURCE_EXHAUSTED, `record-over-cap`.
    fn check_cap(&self, size: usize) -> Result<(), tonic::Status> {
        match self.with(|d| d.cap) {
            cap if cap > 0 && size > cap => {
                Err(tonic::Status::resource_exhausted(format!("record-over-cap: {size} bytes, cap {cap} bytes")))
            }
            _ => Ok(()),
        }
    }

    /// Each call's name as it arrives at the fake.
    fn arrivals(&self) -> std::sync::mpsc::Receiver<String> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.with(|d| d.arrived = Some(tx));
        rx
    }

    fn reply<T>(&self, v: T) -> Result<tonic::Response<T>, tonic::Status> {
        if self.with(|d| d.lose_replies) {
            return Err(tonic::Status::unavailable("the reply was lost"));
        }
        Ok(tonic::Response::new(v))
    }
}

fn kind_name(k: i32) -> &'static str {
    proto::Kind::try_from(k).map(|k| k.as_str_name()).unwrap_or("KIND_?")
}

#[tonic::async_trait]
impl State for Fake {
    async fn append(&self, r: tonic::Request<AppendRequest>) -> Result<tonic::Response<AppendReply>, tonic::Status> {
        let r = r.into_inner();
        self.call(format!("append {} {}", kind_name(r.kind), r.key)).await?;
        self.check_cap(r.bytes.len())?;
        let pos = self.with(|d| {
            let log = d.logs.entry(r.kind).or_default();
            match log.iter().position(|(k, _)| *k == r.key) {
                Some(i) if log[i].1 == r.bytes => Ok(i),
                Some(_) => Err(tonic::Status::already_exists("another record holds this key")),
                None => {
                    log.push((r.key.clone(), r.bytes.clone()));
                    Ok(log.len() - 1)
                }
            }
        })?;
        self.reply(AppendReply { position: pos as u64 })
    }

    async fn get(&self, r: tonic::Request<GetRequest>) -> Result<tonic::Response<GetReply>, tonic::Status> {
        let r = r.into_inner();
        self.call(format!("get {} {}", kind_name(r.kind), r.key)).await?;
        let reply = self.with(|d| {
            if d.past.contains(&r.key) {
                return GetReply { bytes: None, past_retention: true };
            }
            let logged = d.logs.get(&r.kind).and_then(|l| l.iter().find(|(k, _)| *k == r.key)).map(|(_, b)| b.clone());
            GetReply { bytes: logged.or_else(|| d.keyed.get(&(r.kind, r.key.clone())).cloned()), past_retention: false }
        });
        Ok(tonic::Response::new(reply))
    }

    async fn put(&self, r: tonic::Request<PutRequest>) -> Result<tonic::Response<PutReply>, tonic::Status> {
        let r = r.into_inner();
        self.call(format!("put {} {}", kind_name(r.kind), r.key)).await?;
        self.check_cap(r.bytes.len())?;
        // Put-once: the same bytes are answered as done, other bytes are refused; never replaced.
        self.with(|d| match d.keyed.get(&(r.kind, r.key.clone())) {
            Some(there) if *there == r.bytes => Ok(()),
            Some(_) => Err(tonic::Status::already_exists("another record holds this key")),
            None => {
                d.keyed.insert((r.kind, r.key), r.bytes);
                Ok(())
            }
        })?;
        self.reply(PutReply {})
    }

    async fn list(&self, r: tonic::Request<ListRequest>) -> Result<tonic::Response<ListReply>, tonic::Status> {
        let r = r.into_inner();
        self.call(format!("list {} {}", kind_name(r.kind), r.page_token)).await?;
        let reply = self.with(|d| {
            let all = d.keyed.keys().filter(|(k, _)| *k == r.kind).map(|(_, key)| key.clone());
            let after: Vec<String> = all.filter(|k| r.page_token.is_empty() || *k > r.page_token).collect();
            let size = match (d.page, r.page_size as usize) {
                (0, 0) => after.len(),
                (0, n) | (n, 0) => n,
                (a, b) => a.min(b),
            };
            let keys: Vec<String> = after.iter().take(size).cloned().collect();
            let next_page_token =
                if after.len() > keys.len() { keys.last().cloned().unwrap_or_default() } else { String::new() };
            ListReply { keys, next_page_token, retained_from_ms: d.retained_from_ms }
        });
        Ok(tonic::Response::new(reply))
    }

    type FollowStream = std::pin::Pin<Box<dyn futures::Stream<Item = Result<Record, tonic::Status>> + Send>>;

    async fn follow(
        &self,
        r: tonic::Request<FollowRequest>,
    ) -> Result<tonic::Response<Self::FollowStream>, tonic::Status> {
        let r = r.into_inner();
        self.call(format!("follow {} {}", kind_name(r.kind), r.from_position)).await?;
        let records: Vec<Result<Record, tonic::Status>> = self.with(|d| {
            let log = d.logs.get(&r.kind).cloned().unwrap_or_default();
            log.into_iter()
                .enumerate()
                .skip(r.from_position as usize)
                .map(|(i, (key, bytes))| Ok(Record { position: i as u64, key, bytes }))
                .collect()
        });
        Ok(tonic::Response::new(Box::pin(futures::stream::iter(records))))
    }

    /// Served as prova-state will: from the verdicts log, each record under its own verdict key, newest
    /// first, at most `max_per_key` of them (every one, and a key never asked, under `overanswer`).
    async fn verdicts(
        &self,
        r: tonic::Request<VerdictsRequest>,
    ) -> Result<tonic::Response<VerdictsReply>, tonic::Status> {
        let r = r.into_inner();
        if self.with(|d| d.no_verdicts) {
            return Err(tonic::Status::unimplemented("Verdicts"));
        }
        self.call(format!("verdicts {}", r.keys.len())).await?;
        let keys = self.with(|d| {
            d.asked.push(r.keys.clone());
            let log = d.logs.get(&(proto::Kind::Verdicts as i32)).cloned().unwrap_or_default();
            let max = if d.overanswer { usize::MAX } else { r.max_per_key as usize };
            let mut asked = r.keys.clone();
            if d.overanswer {
                asked.push("k9".into());
            }
            asked
                .iter()
                .map(|k| KeyVerdicts {
                    key: k.clone(),
                    records: log
                        .iter()
                        .rev()
                        .filter(|(_, b)| crate::verdict::read_log(b).first().is_some_and(|v| v.key == *k))
                        .map(|(_, b)| b.clone())
                        .take(max)
                        .collect(),
                })
                .filter(|kv| !kv.records.is_empty())
                .collect()
        });
        self.reply(VerdictsReply { keys })
    }
}

/// Serve the fake on a localhost port, on its own runtime thread, for the life of the test process.
fn serve() -> (Fake, String) {
    let fake = Fake::default();
    let (tx, rx) = std::sync::mpsc::channel();
    let svc = fake.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            let incoming = tonic::transport::server::TcpIncoming::from(listener);
            tonic::transport::Server::builder().add_service(StateServer::new(svc)).serve_with_incoming(incoming).await
        })
    });
    (fake, format!("http://{}", rx.recv().unwrap()))
}

/// Serve the fake on the unix socket at `path`, on its own runtime thread.
#[cfg(unix)] // a unix socket: Windows has none to dial
fn serve_unix(path: &Path) -> Fake {
    let fake = Fake::default();
    let (tx, rx) = std::sync::mpsc::channel();
    let (svc, path) = (fake.clone(), path.to_path_buf());
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let listener = tokio::net::UnixListener::bind(&path).unwrap();
            tx.send(()).unwrap();
            let incoming = futures::stream::unfold(listener, |l| async move {
                let conn = l.accept().await.map(|(s, _)| s);
                Some((conn, l))
            });
            tonic::transport::Server::builder().add_service(StateServer::new(svc)).serve_with_incoming(incoming).await
        })
    });
    rx.recv().unwrap();
    fake
}

const FAST: Bounds = Bounds { reply: 2_000, probe: 50, probe_max: 200 };

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("prova-state-wire-ut-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// A temp dir short enough to hold a unix socket (a socket path is at most ~104 bytes on macOS, and the
/// per-user temp dir there is long).
#[cfg(unix)] // only the unix-socket rows need a path short enough for sun_path
fn short_temp(tag: &str) -> PathBuf {
    let dir = PathBuf::from("/tmp").join(format!("pv-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn files_in(dir: &Path) -> FileStore {
    FileStore::new(dir.join("var"), dir.join("reuse"))
}

fn outbox(dir: &Path) -> Vec<Envelope> {
    let store = files_in(dir);
    let keys = store.keys(Kind::Outbox).unwrap();
    keys.iter().map(|k| serde_json::from_slice(&store.get(Kind::Outbox, k).unwrap().unwrap()).unwrap()).collect()
}

/// Append, Get, Put, List and Follow each round-trip through the typed wire against the fake.
#[test]
fn the_wire_round_trips_through_a_fake_server() {
    let (_fake, address) = serve();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let wire = Wire::dial(&address, Duration::from_secs(5)).await.unwrap();
        assert_eq!(wire.append(proto::Kind::Flakes, "a", b"one\n").await.unwrap(), 0);
        assert_eq!(wire.append(proto::Kind::Flakes, "b", b"two\n").await.unwrap(), 1);
        assert_eq!(wire.append(proto::Kind::Flakes, "a", b"one\n").await.unwrap(), 0, "idempotent by key");
        assert_eq!(wire.get(proto::Kind::Flakes, "b").await.unwrap().as_deref(), Some(&b"two\n"[..]));
        assert_eq!(wire.get(proto::Kind::Flakes, "nope").await.unwrap(), None);
        wire.put(proto::Kind::Runs, "run-2-1", b"{}").await.unwrap();
        wire.put(proto::Kind::Runs, "run-1-1", b"{}").await.unwrap();
        assert_eq!(wire.list(proto::Kind::Runs).await.unwrap(), ["run-1-1", "run-2-1"]);
        let followed = wire.follow(proto::Kind::Flakes, 1, 10).await.unwrap();
        assert_eq!(followed.iter().map(|r| (r.position, r.key.as_str())).collect::<Vec<_>>(), [(1, "b")]);
    });
}

/// A configured store writes its files first, then sends the flake append and the run record; once
/// confirmed, the outbox is empty and the service holds the same bytes.
#[test]
fn a_configured_store_writes_its_files_and_sends_flakes_and_runs() {
    let (fake, address) = serve();
    let dir = temp("sends");
    let store = ServiceStore::with_bounds(files_in(&dir), &address, FAST, &prova_clock::Clock::system());
    store.append(Kind::Flakes, b"{\"n\":1}\n").unwrap();
    store.put(Kind::Runs, "run-1-1", b"{\"run\":1}").unwrap();
    store.put(Kind::Last, "run", b"{\"last\":1}").unwrap();
    store.flush(Duration::from_secs(10)).unwrap();
    assert_eq!(std::fs::read(dir.join("var/flakes.jsonl")).unwrap(), b"{\"n\":1}\n", "the file store's own copy");
    assert!(outbox(&dir).is_empty(), "nothing owed");
    fake.with(|d| {
        assert_eq!(d.logs[&(proto::Kind::Flakes as i32)].len(), 1);
        assert_eq!(d.logs[&(proto::Kind::Flakes as i32)][0].1, b"{\"n\":1}\n");
        assert_eq!(d.keyed[&(proto::Kind::Runs as i32, "run-1-1".into())], b"{\"run\":1}");
        assert!(!d.calls.iter().any(|c| c.contains("KIND_LAST")), "the last run stays local: {:?}", d.calls);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// Rule 5 through the host: an append that landed but whose answer was lost is read back by value,
/// found as its own bytes, and never sent twice.
#[test]
fn a_landed_append_whose_answer_was_lost_reads_back_as_landed() {
    let (fake, address) = serve();
    fake.with(|d| d.lose_replies = true);
    let dir = temp("lost-reply");
    let store = ServiceStore::with_bounds(files_in(&dir), &address, FAST, &prova_clock::Clock::system());
    store.append(Kind::Flakes, b"{\"n\":1}\n").unwrap();
    store.flush(Duration::from_secs(10)).unwrap();
    assert!(outbox(&dir).is_empty());
    fake.with(|d| {
        let appends = d.calls.iter().filter(|c| c.starts_with("append")).count();
        assert_eq!(appends, 1, "sent once, then read back: {:?}", d.calls);
        assert!(d.calls.last().unwrap().starts_with("get KIND_FLAKES"), "{:?}", d.calls);
        assert_eq!(d.logs[&(proto::Kind::Flakes as i32)].len(), 1);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// D's must: appends made while the service does not answer stay in the outbox marked unsent, and
/// are sent and read back when it answers again, so the service's ledger has no gap.
#[test]
fn appends_during_an_outage_are_kept_unsent_then_sent_and_read_back() {
    let (fake, address) = serve();
    fake.with(|d| d.down = true);
    let dir = temp("outage");
    let store = ServiceStore::with_bounds(files_in(&dir), &address, FAST, &prova_clock::Clock::system());
    store.append(Kind::Flakes, b"{\"n\":1}\n").unwrap();
    store.append(Kind::Flakes, b"{\"n\":2}\n").unwrap();
    assert!(matches!(store.flush(Duration::from_millis(300)), Err(StateError::Unclear(_))), "owed while down");
    let owed = outbox(&dir);
    assert_eq!(owed.len(), 2, "both owed: {owed:?}");
    assert!(owed.iter().all(|e| e.unsent && e.kind == "flakes"), "marked unsent: {owed:?}");
    assert_eq!(std::fs::read(dir.join("var/flakes.jsonl")).unwrap(), b"{\"n\":1}\n{\"n\":2}\n", "the files served");

    fake.with(|d| {
        d.down = false;
        d.calls.clear();
    });
    store.flush(Duration::from_secs(10)).unwrap();
    assert!(outbox(&dir).is_empty(), "nothing owed once the service answers");
    fake.with(|d| {
        let log: Vec<&[u8]> = d.logs[&(proto::Kind::Flakes as i32)].iter().map(|(_, b)| b.as_slice()).collect();
        assert_eq!(log, [&b"{\"n\":1}\n"[..], &b"{\"n\":2}\n"[..]], "in order, no gap");
        for key in owed.iter().map(|e| &e.key) {
            let sent = d.calls.iter().position(|c| *c == format!("append KIND_FLAKES {key}"));
            let read = d.calls.iter().rposition(|c| *c == format!("get KIND_FLAKES {key}"));
            assert!(matches!((sent, read), (Some(s), Some(r)) if r > s), "{key} sent then read back: {:?}", d.calls);
        }
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// Put-once: a run record the service already holds with the same bytes is settled as sent, said as
/// nothing, and put once only.
#[test]
fn a_put_of_a_record_already_there_with_the_same_bytes_settles() {
    let (fake, address) = serve();
    fake.with(|d| d.keyed.insert((proto::Kind::Runs as i32, "run-1-1".into()), b"{\"run\":1}".to_vec()));
    let dir = temp("put-same");
    let store = ServiceStore::with_bounds(files_in(&dir), &address, FAST, &prova_clock::Clock::system());
    store.put(Kind::Runs, "run-1-1", b"{\"run\":1}").unwrap();
    store.flush(Duration::from_secs(10)).unwrap();
    assert!(outbox(&dir).is_empty());
    assert!(store.said().is_empty(), "nothing to say: {:?}", store.said());
    fake.with(|d| assert_eq!(d.calls.iter().filter(|c| c.starts_with("put")).count(), 1, "{:?}", d.calls));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Put-once: a run record whose key holds other bytes on the service is a conflict, read back by
/// value, said once by name, its envelope dropped (the files keep it) and never sent again.
#[test]
fn a_put_under_a_key_holding_other_bytes_is_a_named_conflict_never_resent() {
    let (fake, address) = serve();
    fake.with(|d| d.keyed.insert((proto::Kind::Runs as i32, "run-1-1".into()), b"{\"theirs\":1}".to_vec()));
    let dir = temp("put-conflict");
    let store = ServiceStore::with_bounds(files_in(&dir), &address, FAST, &prova_clock::Clock::system());
    store.put(Kind::Runs, "run-1-1", b"{\"mine\":1}").unwrap();
    store.flush(Duration::from_secs(10)).unwrap();
    assert!(outbox(&dir).is_empty(), "settled, not owed");
    assert_eq!(store.files().get(Kind::Runs, "run-1-1").unwrap().as_deref(), Some(&b"{\"mine\":1}"[..]));
    let said = store.said();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("conflict") && said[0].contains("run-1-1"), "{said:?}");
    fake.with(|d| {
        assert_eq!(d.calls.iter().filter(|c| c.starts_with("put")).count(), 1, "never resent: {:?}", d.calls);
        assert!(d.calls.iter().any(|c| c == "get KIND_RUNS run-1-1"), "read back by value: {:?}", d.calls);
        assert_eq!(d.keyed[&(proto::Kind::Runs as i32, "run-1-1".into())], b"{\"theirs\":1}", "never replaced");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// Readers first: a Get answer from a service that predates `past_retention` (the field absent on
/// the wire) reads as false, so an absent record there is still absent, never past retention.
#[test]
fn a_get_reply_without_past_retention_reads_as_false() {
    use prost::Message as _;
    // The older shape: only `bytes` (field 1), and here not even that: an absent record.
    let old = GetReply::decode(&[][..]).unwrap();
    assert_eq!(old, GetReply { bytes: None, past_retention: false });
    let mut with_bytes = Vec::new();
    prost::encoding::bytes::encode(1, &b"x".to_vec(), &mut with_bytes);
    assert_eq!(
        GetReply::decode(&with_bytes[..]).unwrap(),
        GetReply { bytes: Some(b"x".to_vec()), past_retention: false }
    );
}

/// A write recovered from the outbox whose read back the service answers "past retention" is settled
/// as such: said once by name, its envelope dropped, never sent.
#[test]
fn a_recovered_write_past_retention_is_settled_said_once_never_sent() {
    let (fake, address) = serve();
    fake.with(|d| d.down = true);
    let dir = temp("past-retention");
    {
        let store = ServiceStore::with_bounds(files_in(&dir), &address, FAST, &prova_clock::Clock::system());
        store.append(Kind::Flakes, b"{\"n\":1}\n").unwrap();
        let _ = store.flush(Duration::from_millis(100));
    }
    let owed = outbox(&dir);
    assert_eq!(owed.len(), 1, "owed from the earlier store");
    fake.with(|d| {
        d.down = false;
        d.past.insert(owed[0].key.clone());
        d.calls.clear();
    });
    let store = ServiceStore::with_bounds(files_in(&dir), &address, FAST, &prova_clock::Clock::system());
    store.flush(Duration::from_secs(10)).unwrap();
    assert!(outbox(&dir).is_empty(), "settled");
    let said = store.said();
    assert_eq!(said.iter().filter(|l| l.contains("retention")).count(), 1, "{said:?}");
    assert!(said.iter().any(|l| l.contains(&owed[0].key)), "by name: {said:?}");
    fake.with(|d| {
        assert!(!d.calls.iter().any(|c| c.starts_with("append")), "never sent: {:?}", d.calls);
        assert!(d.calls.iter().any(|c| *c == format!("get KIND_FLAKES {}", owed[0].key)), "{:?}", d.calls);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// List reads every page, in order, and a page names the kind's retention cutoff.
#[test]
fn list_reads_every_page_and_the_retention_cutoff() {
    let (fake, address) = serve();
    fake.with(|d| {
        for i in 1..=5 {
            d.keyed.insert((proto::Kind::Runs as i32, format!("run-{i}-1")), b"{}".to_vec());
        }
        d.page = 2;
        d.retained_from_ms = 1_764_000_000_000;
    });
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let wire = Wire::dial(&address, Duration::from_secs(5)).await.unwrap();
        assert_eq!(
            wire.list(proto::Kind::Runs).await.unwrap(),
            ["run-1-1", "run-2-1", "run-3-1", "run-4-1", "run-5-1"]
        );
        let first = wire.list_page(proto::Kind::Runs, "", 0).await.unwrap();
        assert_eq!((first.keys.len(), first.next_page_token.as_str()), (2, "run-2-1"));
        assert_eq!(first.retained_from_ms, 1_764_000_000_000);
    });
    let pages = fake.with(|d| d.calls.iter().filter(|c| c.starts_with("list")).count());
    assert_eq!(pages, 4, "three pages for the walk, one for the row's own");
}

/// A flake append goes on the wire keyed `flake-<ms>-<uuid>`, its write time on the store's clock, so a
/// service can judge its age by its key.
#[test]
fn a_flake_append_is_keyed_by_its_write_time() {
    let (fake, address) = serve();
    let dir = temp("flake-key-time");
    let (store, _time) = manual_store(&dir, &address);
    store.append(Kind::Flakes, b"{\"n\":1}\n").unwrap();
    store.flush(Duration::from_secs(10)).unwrap();
    let key = fake.with(|d| d.logs[&(proto::Kind::Flakes as i32)][0].0.clone());
    assert_eq!(crate::run_id::flake_key_ms(&key), Some(1_764_000_000_000), "{key}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A verdict is appended to the file store's log and sent to the service as an append of its own
/// kind, and what the service holds reads back as the record that was written.
#[test]
fn a_verdict_is_appended_locally_and_sent_and_reads_back_by_value() {
    let (fake, address) = serve();
    let dir = temp("verdict-append");
    let (store, _time) = manual_store(&dir, &address);
    let v = crate::verdict::Verdict {
        schema: crate::verdict::SCHEMA,
        leaf: "widget › keyed".into(),
        key: "k1".into(),
        repo: "prova".into(),
        stage: crate::verdict::Stage::Local,
        job: "run-1-n-1".into(),
        host: "h".into(),
        tree: "t".into(),
        earned: crate::verdict::Earned::Executed,
        outcome: crate::verdict::Outcome::Passed,
        started: "2026-12-23T10:00:00Z".into(),
        duration_ms: 3,
        live: false,
        why_ran: None,
        writer: None,
        signature: None,
    };
    crate::verdict::append(&store, &v).unwrap();
    store.flush(Duration::from_secs(10)).unwrap();
    let local = std::fs::read(dir.join("var").join(crate::state_store::VERDICTS_LOG)).unwrap();
    assert_eq!(crate::verdict::read_log(&local), vec![v.clone()], "the file store's own copy");
    assert!(outbox(&dir).is_empty(), "nothing owed");
    let (key, bytes) = fake.with(|d| d.logs[&(proto::Kind::Verdicts as i32)][0].clone());
    assert!(key.starts_with("verdict-1764000000000-"), "{key}");
    assert_eq!(crate::verdict::read_log(&bytes), vec![v], "the service's copy is the record");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Readers first: an envelope an older prova left owed, keyed by a bare uuid, is read back and sent
/// under that key unchanged, beside one keyed `flake-<ms>-<uuid>`.
#[test]
fn owed_flake_keys_in_either_shape_are_sent_under_their_own_key() {
    let (fake, address) = serve();
    let dir = temp("flake-keys");
    let files = files_in(&dir);
    let uuid = "6f1c1c2e-8a8b-4b55-9f7a-2b5c3f0d9e11";
    for (id, key, n) in
        [("0000000000001-1-0", uuid.to_string(), 1), ("0000000000002-1-0", format!("flake-2-{uuid}"), 2)]
    {
        assert!(crate::run_id::is_flake_key(&key), "{key}");
        let bytes = base64::engine::general_purpose::STANDARD.encode(format!("{{\"n\":{n}}}\n"));
        let env = Envelope { kind: "flakes".into(), key, unsent: true, bytes };
        files.put(Kind::Outbox, id, &serde_json::to_vec(&env).unwrap()).unwrap();
    }
    let store = ServiceStore::with_bounds(files, &address, FAST, &prova_clock::Clock::system());
    store.flush(Duration::from_secs(10)).unwrap();
    assert!(outbox(&dir).is_empty());
    fake.with(|d| {
        let keys: Vec<&str> = d.logs[&(proto::Kind::Flakes as i32)].iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, [uuid.to_string(), format!("flake-2-{uuid}")], "{:?}", d.calls);
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// `[state] service = "<name>"`: the store dials this host's socket for that service. While the socket
/// is not there the service does not answer: the files serve, said once naming the service and its
/// socket, and the write waits in the outbox; once a service answers on the socket, it is sent there.
#[test]
#[cfg(unix)] // a unix socket: Windows has none to dial
fn a_named_service_is_dialled_on_its_socket_and_a_missing_one_is_local_said_once() {
    let dir = short_temp("named");
    let run = dir.join("run");
    std::fs::create_dir_all(&run).unwrap();
    let socket = match crate::state_store::target_of("prova-state", Some(&run)) {
        crate::state_store::ServiceTarget::Named { socket: Some(socket), .. } => socket,
        other => panic!("{other:?}"),
    };
    let store = ServiceStore::named(files_in(&dir), "prova-state", &socket, &prova_clock::Clock::system());
    store.append(Kind::Flakes, b"{\"n\":1}\n").unwrap();
    assert!(matches!(store.flush(Duration::from_millis(200)), Err(StateError::Unclear(_))), "no socket: owed");
    let _ = store.flush(Duration::from_millis(200));
    let said = store.said();
    assert_eq!(said.len(), 1, "said once: {said:?}");
    assert!(said[0].contains("prova-state") && said[0].contains(&socket.display().to_string()), "{said:?}");
    assert_eq!(outbox(&dir).len(), 1, "the outbox keeps it");

    let fake = serve_unix(&socket);
    store.flush(Duration::from_secs(10)).unwrap();
    assert!(outbox(&dir).is_empty(), "sent once the socket answers");
    fake.with(|d| assert_eq!(d.logs[&(proto::Kind::Flakes as i32)].len(), 1, "{:?}", d.calls));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An explicit socket address, `unix:<path>` or an absolute path, is dialled as written.
#[test]
#[cfg(unix)] // a unix socket: Windows has none to dial
fn an_explicit_unix_socket_address_is_dialled() {
    let dir = short_temp("unix");
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("s.sock");
    let fake = serve_unix(&socket);
    for address in [format!("unix:{}", socket.display()), socket.display().to_string()] {
        let store = ServiceStore::with_bounds(files_in(&dir), &address, FAST, &prova_clock::Clock::system());
        store.put(Kind::Runs, &format!("run-1-{}", address.len()), b"{}").unwrap();
        store.flush(Duration::from_secs(10)).unwrap();
    }
    fake.with(|d| assert_eq!(d.calls.iter().filter(|c| c.starts_with("put")).count(), 2, "{:?}", d.calls));
    assert_eq!(unix_path("127.0.0.1:7171"), None);
    assert_eq!(unix_path("http://h:1"), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A record over the service's cap is refused `record-over-cap`: the store keeps it in its files, says
/// so once by name with its size, drops its envelope and never sends it again; the next write goes on.
#[test]
fn a_record_over_the_cap_stays_local_said_once_with_its_size_never_resent() {
    let (fake, address) = serve();
    fake.with(|d| d.cap = 64);
    let dir = temp("over-cap");
    let store = ServiceStore::with_bounds(files_in(&dir), &address, FAST, &prova_clock::Clock::system());
    let big = vec![b'x'; 100];
    store.put(Kind::Runs, "run-1-big-1", &big).unwrap();
    store.put(Kind::Runs, "run-2-small-1", b"{}").unwrap();
    store.flush(Duration::from_secs(10)).unwrap();
    store.flush(Duration::from_secs(10)).unwrap();
    assert!(outbox(&dir).is_empty(), "settled, not owed");
    assert_eq!(store.files().get(Kind::Runs, "run-1-big-1").unwrap(), Some(big), "the files keep it");
    let said = store.said();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("record-over-cap") && said[0].contains("100 bytes") && said[0].contains("run-1-big-1"),
        "{said:?}"
    );
    fake.with(|d| {
        assert_eq!(
            d.calls.iter().filter(|c| *c == "put KIND_RUNS run-1-big-1").count(),
            1,
            "never resent: {:?}",
            d.calls
        );
        assert!(!d.calls.iter().any(|c| c == "get KIND_RUNS run-1-big-1"), "never read back: {:?}", d.calls);
        assert!(d.keyed.contains_key(&(proto::Kind::Runs as i32, "run-2-small-1".into())), "the next went on");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// Cross-host reuse stays off (D's ruling 2): a reuse record the service holds is never read, and a
/// reuse put never goes to it.
#[test]
fn reuse_is_never_read_from_or_sent_to_the_service() {
    let (fake, address) = serve();
    fake.with(|d| d.keyed.insert((proto::Kind::Reuse as i32, "k".into()), b"{\"carried\":true}".to_vec()));
    let dir = temp("reuse-off");
    let store = ServiceStore::with_bounds(files_in(&dir), &address, FAST, &prova_clock::Clock::system());
    assert_eq!(store.get(Kind::Reuse, "k").unwrap(), None);
    store.put(Kind::Reuse, "mine", b"{}").unwrap();
    store.put(Kind::Runs, "run-1-1", b"{}").unwrap(); // something to flush, so the worker ran
    store.flush(Duration::from_secs(10)).unwrap();
    fake.with(|d| assert!(!d.calls.iter().any(|c| c.contains("KIND_REUSE")), "{:?}", d.calls));
    // A run record this host does not hold is read from the service by id.
    fake.with(|d| d.keyed.insert((proto::Kind::Runs as i32, "run-9-9".into()), b"{\"there\":1}".to_vec()));
    assert_eq!(store.get(Kind::Runs, "run-9-9").unwrap().as_deref(), Some(&b"{\"there\":1}"[..]));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every file under `dir`, by relative path, with its bytes.
fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.insert(p.strip_prefix(dir).unwrap().display().to_string(), std::fs::read(&p).unwrap());
            }
        }
    }
    out
}

fn exercise(store: &dyn StateStore) {
    store.put(Kind::Reuse, "k", b"{\"r\":1}").unwrap();
    store.put(Kind::Runs, "run-1-1", b"{\"run\":1}").unwrap();
    store.put(Kind::Last, "run", b"{\"last\":1}").unwrap();
    store.append(Kind::Flakes, b"{\"n\":1}\n").unwrap();
    store.append(Kind::Flakes, b"{\"n\":2}\n").unwrap();
    store.remove(Kind::Runs, "absent").unwrap();
}

/// No `[state]` service: the store is the file store, and what it leaves on disk is byte for byte
/// what the file store leaves. With a service configured, everything but the outbox is too.
#[test]
fn no_state_service_is_the_file_store_byte_for_byte() {
    let (plain, unconfigured, configured) = (temp("plain"), temp("unconfigured"), temp("configured"));
    exercise(&files_in(&plain));
    exercise(open_store(&unconfigured, None).as_ref());
    assert_eq!(tree(&unconfigured), tree(&plain), "no service: identical files");
    assert!(!unconfigured.join("var").join(crate::state_store::OUTBOX_DIR).exists(), "no outbox");

    let (_fake, address) = serve();
    {
        let store = ServiceStore::with_bounds(files_in(&configured), &address, FAST, &prova_clock::Clock::system());
        exercise(&store);
        store.flush(Duration::from_secs(10)).unwrap();
    }
    let mut seen = tree(&configured);
    seen.retain(|path, _| !path.contains(crate::state_store::OUTBOX_DIR));
    assert_eq!(seen, tree(&plain), "a service changes no file the file store writes");
    for d in [plain, unconfigured, configured] {
        let _ = std::fs::remove_dir_all(d);
    }
}

fn open_store(dir: &Path, service: Option<&str>) -> Box<dyn StateStore> {
    crate::state_store::open(files_in(dir), service, &prova_clock::Clock::system())
}

/// A store at `address` on manual time: waits advance the clock, nothing sleeps.
fn manual_store(dir: &Path, address: &str) -> (ServiceStore, crate::state_time::ManualTime) {
    let time = crate::state_time::ManualTime::at(1_764_000_000_000);
    let bounds = Bounds { reply: 2_000, probe: 100, probe_max: 400 };
    (ServiceStore::with_time(files_in(dir), address, bounds, Arc::new(time.clone())), time)
}

fn probes(fake: &Fake) -> usize {
    fake.with(|d| d.calls.iter().filter(|c| *c == "get KIND_RUNS probe").count())
}

/// A flush against a service that does not answer asks once at once, then once per backoff
/// (100, 200, 400, 400 … ms of manual time), never in a hot loop: six probes in its 2 s bound.
#[test]
fn a_flush_against_a_down_service_makes_one_attempt_per_backoff() {
    use crate::state_time::StateTime as _;
    let (fake, address) = serve();
    fake.with(|d| d.down = true);
    let dir = temp("one-per-backoff");
    let (store, time) = manual_store(&dir, &address);
    store.append(Kind::Flakes, b"{\"n\":1}\n").unwrap();
    let start = time.mono_ms();
    assert!(matches!(store.flush(Duration::from_millis(2_000)), Err(StateError::Unclear(_))));
    assert_eq!(time.mono_ms() - start, 2_000, "the flush waited its bound on the handed-in clock");
    // At 0 (asked now), then 200, 600, 1000, 1400, 1800: one per backoff.
    assert_eq!(probes(&fake), 6, "{:?}", fake.with(|d| d.calls.clone()));
    assert_eq!(outbox(&dir).len(), 1, "still owed");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A short outage of writes (reads answer, appends do not) leaves the write owed in the outbox,
/// marked unsent, never refused; when writes answer again it lands once.
#[test]
fn a_flush_through_a_short_outage_leaves_the_write_owed_never_refused() {
    let (fake, address) = serve();
    fake.with(|d| d.writes_down = true);
    let dir = temp("short-outage");
    let (store, _time) = manual_store(&dir, &address);
    store.append(Kind::Flakes, b"{\"n\":1}\n").unwrap();
    assert!(matches!(store.flush(Duration::from_millis(1_000)), Err(StateError::Unclear(_))));
    let owed = outbox(&dir);
    assert_eq!(owed.len(), 1, "owed, not refused: {:?}", fake.with(|d| d.calls.clone()));
    assert!(owed[0].unsent, "marked unsent");
    fake.with(|d| d.writes_down = false);
    store.flush(Duration::from_millis(10_000)).unwrap();
    assert!(outbox(&dir).is_empty());
    fake.with(|d| assert_eq!(d.logs[&(proto::Kind::Flakes as i32)].len(), 1, "landed once"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Dropping a store whose service does not answer returns at once, even with the worker stuck on a
/// probe the service never answers: the outbox already holds what is owed.
#[test]
fn drop_from_local_returns_without_waiting() {
    let (fake, address) = serve();
    fake.with(|d| d.down = true);
    let dir = temp("drop-local");
    let (store, _time) = manual_store(&dir, &address);
    store.append(Kind::Flakes, b"{\"n\":1}\n").unwrap();
    let _ = store.flush(Duration::from_millis(100)); // the service does not answer: Local
    fake.with(|d| d.hang = true);
    let (tx, _rx) = mpsc::channel();
    // A flush the worker takes up and then holds on a probe the service never answers.
    store.worker().unwrap().tx.send(Cmd::Flush(Duration::from_millis(100), tx)).unwrap();
    let began = std::time::Instant::now();
    drop(store);
    assert!(began.elapsed() < Duration::from_millis(1_000), "drop waited {:?}", began.elapsed());
    assert_eq!(outbox(&dir).len(), 1, "the outbox keeps it");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Wait (bounded) until `what` arrives at the fake.
fn arrives(calls: &std::sync::mpsc::Receiver<String>, what: &str) {
    let bound = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let left = bound.saturating_duration_since(std::time::Instant::now());
        match calls.recv_timeout(left) {
            Ok(call) if call.starts_with(what) => return,
            Ok(_) => {}
            Err(e) => panic!("{what} never arrived: {e}"),
        }
    }
}

/// D's should (m/63135): a machine `Unclear` with nothing on the wire drops at once, though the
/// worker is held on a read the service never answers: only a send or read back in flight is waited
/// for. The machine is walked into `Unclear` through the kernel, its read back not yet issued.
#[test]
fn drop_from_unclear_with_nothing_in_flight_returns_at_once() {
    let (fake, address) = serve();
    let dir = temp("drop-unclear");
    let (store, _time) = manual_store(&dir, &address);
    let mut machine = Machine::new(0, store.bounds);
    machine.handle(0, Event::Opened);
    machine.handle(0, Event::Queued { id: "w".into(), unsent: false });
    machine.handle(0, Event::AppendUnanswered);
    assert!(matches!(machine.state(), crate::state_client::State::Unclear { .. }), "{:?}", machine.state());
    store.worker.set(store.start(machine)).unwrap();
    fake.with(|d| d.hang = true);
    let calls = fake.arrivals();
    let (tx, _rx) = mpsc::channel();
    store.worker().unwrap().tx.send(Cmd::Get(Kind::Runs, "run-9-9".into(), tx)).unwrap();
    arrives(&calls, "get KIND_RUNS run-9-9");
    let began = std::time::Instant::now();
    drop(store);
    assert!(began.elapsed() < Duration::from_millis(500), "drop waited {:?}", began.elapsed());
    let _ = std::fs::remove_dir_all(&dir);
}

/// D's should (m/63135): a send on the wire when the store drops is waited for (at most patience):
/// the service holds the record once drop returns.
#[test]
fn drop_waits_for_a_send_in_flight() {
    let (fake, address) = serve();
    fake.with(|d| d.slow = Duration::from_millis(300));
    let dir = temp("drop-in-flight");
    let (store, _time) = manual_store(&dir, &address);
    let calls = fake.arrivals();
    store.append(Kind::Flakes, b"{\"n\":1}\n").unwrap();
    arrives(&calls, "append KIND_FLAKES");
    let began = std::time::Instant::now();
    let patience = store.patience();
    drop(store);
    assert!(began.elapsed() < patience, "drop waited past patience: {:?}", began.elapsed());
    let landed = fake.with(|d| d.logs.get(&(proto::Kind::Flakes as i32)).map_or(0, Vec::len));
    assert_eq!(landed, 1, "the send was waited for: {:?}", fake.with(|d| d.calls.clone()));
    let _ = std::fs::remove_dir_all(&dir);
}

fn a_verdict(key: &str, job: &str) -> crate::verdict::Verdict {
    crate::verdict::Verdict {
        schema: crate::verdict::SCHEMA,
        leaf: "widget › keyed".into(),
        key: key.into(),
        repo: "prova".into(),
        stage: crate::verdict::Stage::Sweep,
        job: job.into(),
        host: "h".into(),
        tree: "t".into(),
        earned: crate::verdict::Earned::Executed,
        outcome: crate::verdict::Outcome::Passed,
        started: "2026-12-25T10:00:00Z".into(),
        duration_ms: 3,
        live: false,
        why_ran: None,
        writer: Some("product:prova-state".into()),
        signature: None,
    }
}

/// Hold `v` in the fake's verdicts log as another writer appended it.
fn hold(fake: &Fake, v: &crate::verdict::Verdict) {
    let mut line = serde_json::to_vec(v).unwrap();
    line.push(b'\n');
    fake.with(|d| d.logs.entry(proto::Kind::Verdicts as i32).or_default().push((format!("verdict-{}", v.job), line)));
}

/// The verdicts the service holds under each key asked come back, newest first and at most
/// [`VERDICTS_PER_KEY`] each; a key it holds nothing under is absent; the keys go in calls of at most
/// [`VERDICT_KEYS_PER_CALL`].
#[test]
fn verdicts_are_asked_by_key_in_bounded_calls() {
    let (fake, address) = serve();
    let dir = temp("verdicts-asked");
    let (store, _time) = manual_store(&dir, &address);
    let held = usize::try_from(VERDICTS_PER_KEY).unwrap() + 2;
    for n in 0..held {
        hold(&fake, &a_verdict("k1", &format!("job-{n}")));
    }
    hold(&fake, &a_verdict("k2", "job-x"));
    let mut keys: Vec<String> = (0..VERDICT_KEYS_PER_CALL + 3).map(|n| format!("unknown-{n}")).collect();
    keys.extend(["k1".to_string(), "k2".to_string()]);
    let VerdictsRead::Found(found) = store.verdicts(&keys) else { panic!("{:?}", store.verdicts(&keys)) };
    let jobs = |k: &str| found.get(k).map(|vs| vs.iter().map(|v| v.job.clone()).collect::<Vec<_>>());
    let newest: Vec<String> = (2..held).rev().map(|n| format!("job-{n}")).collect();
    assert_eq!(jobs("k1"), Some(newest), "newest first, at most the bound");
    assert_eq!(jobs("k2"), Some(vec!["job-x".to_string()]));
    assert_eq!(found.len(), 2, "an unknown key answers nothing: {found:?}");
    let asked = fake.with(|d| d.asked.clone());
    assert!(
        asked.iter().all(|a| a.len() <= VERDICT_KEYS_PER_CALL),
        "{:?}",
        asked.iter().map(Vec::len).collect::<Vec<_>>()
    );
    assert_eq!(asked.concat(), keys, "every key asked once, in order");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A service that answers more than it was asked is cut to the bound, and a key it answers that was
/// never asked is dropped: the reader holds no more than it asked for.
#[test]
fn a_reply_past_its_bound_is_cut() {
    let (fake, address) = serve();
    let dir = temp("verdicts-cut");
    let (store, _time) = manual_store(&dir, &address);
    for n in 0..usize::try_from(VERDICTS_PER_KEY).unwrap() + 2 {
        hold(&fake, &a_verdict("k1", &format!("job-{n}")));
    }
    hold(&fake, &a_verdict("k9", "job-x"));
    fake.with(|d| d.overanswer = true);
    let VerdictsRead::Found(found) = store.verdicts(&["k1".to_string()]) else { panic!() };
    assert_eq!(found["k1"].len(), usize::try_from(VERDICTS_PER_KEY).unwrap(), "cut to the bound");
    assert!(!found.contains_key("k9"), "a key never asked is dropped: {found:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A service that predates the call answers UNIMPLEMENTED, read as "read your own files"; a service
/// that doesn't answer within the bound is Unanswered, so every leaf runs; a file store has no
/// service to ask.
#[test]
fn an_older_or_silent_service_is_said_apart() {
    let (fake, address) = serve();
    let dir = temp("verdicts-older");
    let bounds = Bounds { reply: 200, probe: 100, probe_max: 400 };
    let time = crate::state_time::ManualTime::at(1_764_000_000_000);
    let store = ServiceStore::with_time(files_in(&dir), address, bounds, Arc::new(time));
    fake.with(|d| d.no_verdicts = true);
    assert!(matches!(store.verdicts(&["k1".to_string()]), VerdictsRead::Unimplemented));
    fake.with(|d| {
        d.no_verdicts = false;
        d.hang = true;
    });
    assert!(matches!(store.verdicts(&["k1".to_string()]), VerdictsRead::Unanswered));
    let files = files_in(&dir);
    assert!(matches!(files.verdicts(&["k1".to_string()]), VerdictsRead::NoService));
    let _ = std::fs::remove_dir_all(&dir);
}
