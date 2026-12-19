//! End-to-end for the detached topology supervisor: `prova start` → `prova ps` → `prova down`,
//! through the real binary, with a no-docker topology (fast, CI-safe). Proves the whole design:
//! `start` spawns a detached `prova up` that self-registers, `ps` lists it, and `down` signals it so
//! the *detached child* runs the same in-process teardown (verified by a marker file it writes).
//!
//! Unix-only: `down` tears down via SIGTERM, which the held `prova up` handles.
#![cfg(unix)]

use std::process::Command;

fn prova(root: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_prova")).current_dir(root).args(args).output().expect("run prova")
}

#[test]
fn start_ps_down_supervises_a_detached_topology() {
    let root = std::env::temp_dir().join(format!("prova-topo-life-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let marker = root.join("teardown.marker");

    // The inhabited verbs resolve topologies from `[topologies]` only — never by scanning test
    // files — so the factory lives in a plugin and the manifest registers it. That is the whole
    // supported path for `start`/`ps`/`down`.
    std::fs::write(
        root.join("prova.toml"),
        "[run]\nproofs = [\".\"]\n[luals]\nmanage = \"never\"\n\
         [dependencies]\nfixture = { path = \"./fixture\" }\n\
         [topologies]\norders = { plugin = \"fixture\", factory = \"orders\" }\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("fixture")).unwrap();
    std::fs::write(root.join("fixture/prova.toml"), "[package]\nname = \"fixture\"\n").unwrap();
    // A no-docker topology: two fake resources with `url`s, and a deferred teardown that appends to a
    // marker file — so we can prove the detached child ran teardown when `down` signalled it.
    std::fs::write(
        root.join("fixture/init.lua"),
        format!(
            "local M = {{}}\n\
             function M.orders(ctx)\n\
             \x20 ctx:defer(function()\n\
             \x20\x20  local f = io.open({marker:?}, \"a\"); if f then f:write(\"down\\n\"); f:close() end\n\
             \x20 end)\n\
             \x20 return {{ db = {{ url = \"postgres://127.0.0.1:5432/orders\" }},\n\
             \x20\x20\x20\x20\x20\x20   web = {{ url = \"http://127.0.0.1:8080\" }} }}\n\
             end\n\
             return M\n",
            marker = marker.to_string_lossy(),
        ),
    )
    .unwrap();

    // start (detached) — returns once the topology self-registers.
    let out = prova(&root, &["start", "orders"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "start failed: {}", String::from_utf8_lossy(&out.stderr));
    assert!(stdout.contains("started"), "start stdout: {stdout}");
    assert!(stdout.contains("http://127.0.0.1:8080"), "endpoints not printed: {stdout}");

    // ps — the topology is listed as running with its endpoints.
    let ps = prova(&root, &["ps"]);
    let ps_out = String::from_utf8_lossy(&ps.stdout);
    assert!(ps_out.contains("orders") && ps_out.contains("running"), "ps: {ps_out}");
    assert!(ps_out.contains("postgres://127.0.0.1:5432/orders"), "ps endpoints: {ps_out}");

    // down — signals the holder; the detached child runs teardown (marker) and the record is gone.
    let down = prova(&root, &["down", "orders"]);
    assert!(down.status.success(), "down failed: {}", String::from_utf8_lossy(&down.stderr));
    assert!(
        String::from_utf8_lossy(&down.stdout).contains("torn down"),
        "down stdout: {}",
        String::from_utf8_lossy(&down.stdout)
    );
    assert!(marker.is_file(), "teardown did not run in the detached child (no marker)");

    // ps again — nothing running.
    let ps2 = prova(&root, &["ps"]);
    assert!(
        String::from_utf8_lossy(&ps2.stdout).contains("no topologies running"),
        "ps after down: {}",
        String::from_utf8_lossy(&ps2.stdout)
    );

    std::fs::remove_dir_all(&root).ok();
}

/// E m/14575: `start` names the holder's log so a reader has the whole record once it exits. The
/// holder writes its endpoint block to that log, flushed, before it signals ready, so `start` can
/// never return ahead of it. The row holds the holder between its two ready steps
/// (`PROVA_TEST_READY_GAP_MS`, a debug build's seam): written the other way round, `start` returns
/// inside the gap and the log lacks the endpoints.
#[test]
fn start_returns_only_once_the_log_holds_the_endpoint_block() {
    let root = std::env::temp_dir().join(format!("prova-topo-logfirst-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("fixture")).unwrap();
    std::fs::write(
        root.join("prova.toml"),
        "[run]\nproofs = [\".\"]\n[luals]\nmanage = \"never\"\n\
         [dependencies]\nfixture = { path = \"./fixture\" }\n\
         [topologies]\nlogged = { package = \"fixture\", factory = \"logged\" }\n",
    )
    .unwrap();
    std::fs::write(root.join("fixture/prova.toml"), "[package]\nname = \"fixture\"\n").unwrap();
    std::fs::write(
        root.join("fixture/init.lua"),
        "local M = {}\nfunction M.logged(ctx)\n  return { web = { url = \"http://127.0.0.1:18431\" } }\nend\nreturn M\n",
    )
    .unwrap();
    /// Stops the holder and removes the tree, even when an assertion fails.
    struct Down(std::path::PathBuf);
    impl Drop for Down {
        fn drop(&mut self) {
            prova(&self.0, &["down", "logged"]);
            std::fs::remove_dir_all(&self.0).ok();
        }
    }
    let _down = Down(root.clone());

    let out = Command::new(env!("CARGO_BIN_EXE_prova"))
        .current_dir(&root)
        .args(["start", "logged"])
        .env("PROVA_TEST_READY_GAP_MS", "1500")
        .output()
        .expect("run prova");
    assert!(out.status.success(), "start failed: {}", String::from_utf8_lossy(&out.stderr));
    let log = std::fs::read_to_string(root.join(".prova/var/running/logged.log")).unwrap_or_default();
    assert!(
        log.contains("logged — up:") && log.contains("http://127.0.0.1:18431"),
        "the log a reader follows after `start` exits holds the endpoint block: {log:?}"
    );
}

/// A package whose `[topologies]` entry `name` runs `teardown` (Lua) at scope end.
fn package_with_teardown(tag: &str, name: &str, teardown: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("prova-topo-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("fixture")).unwrap();
    std::fs::write(
        root.join("prova.toml"),
        format!(
            "[run]\nproofs = [\".\"]\n[luals]\nmanage = \"never\"\n\
             [dependencies]\nfixture = {{ path = \"./fixture\" }}\n\
             [topologies]\n{name} = {{ package = \"fixture\", factory = \"{name}\" }}\n"
        ),
    )
    .unwrap();
    std::fs::write(root.join("fixture/prova.toml"), "[package]\nname = \"fixture\"\n").unwrap();
    std::fs::write(
        root.join("fixture/init.lua"),
        format!(
            "local M = {{}}\nfunction M.{name}(ctx)\n  ctx:defer(function() {teardown} end)\n  \
             return {{ web = {{ url = \"http://127.0.0.1:18432\" }} }}\nend\nreturn M\n"
        ),
    )
    .unwrap();
    root
}

/// `down` is `start`'s inverse: it names the holder's log and relays what the teardown says while
/// it runs, then reports a clean teardown as `torn down`.
#[test]
fn down_relays_the_teardown_and_names_the_log() {
    let root = package_with_teardown("down-relay", "relayed", "print(\"RELEASING-RELAYED\")");
    let start = prova(&root, &["start", "relayed"]);
    assert!(start.status.success(), "start failed: {}", String::from_utf8_lossy(&start.stderr));

    let down = prova(&root, &["down", "relayed"]);
    let err = String::from_utf8_lossy(&down.stderr);
    assert!(down.status.success(), "down failed: {err}");
    assert!(err.contains("following") && err.contains("relayed.log"), "down names the log: {err}");
    assert!(err.contains("RELEASING-RELAYED"), "the teardown's own output is relayed: {err}");
    assert!(String::from_utf8_lossy(&down.stdout).contains("torn down relayed."));
    std::fs::remove_dir_all(&root).ok();
}

/// A teardown that fails is said at the terminal and exits non-zero, instead of `torn down`.
#[test]
fn down_reports_a_failed_teardown() {
    let root = package_with_teardown("down-fail", "broken", "error(\"TEARDOWN-BROKE\")");
    let start = prova(&root, &["start", "broken"]);
    assert!(start.status.success(), "start failed: {}", String::from_utf8_lossy(&start.stderr));

    let down = prova(&root, &["down", "broken"]);
    let err = String::from_utf8_lossy(&down.stderr);
    assert!(!down.status.success(), "a failed teardown must not exit 0: {err}");
    assert!(err.contains("TEARDOWN-BROKE"), "the holder's error is relayed: {err}");
    assert!(err.contains("did not tear down cleanly"), "down says so: {err}");
    assert!(!String::from_utf8_lossy(&down.stdout).contains("torn down"), "no false all-clear");
    let ps = prova(&root, &["ps"]);
    assert!(
        String::from_utf8_lossy(&ps.stdout).contains("no topologies running"),
        "the holder exited and its record is gone"
    );
    std::fs::remove_dir_all(&root).ok();
}
