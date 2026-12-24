//! The `shell` module (`shell.run` / `shell.spawn` — async child processes) and the
//! `prova.containerized` scaffolding recipe it loads alongside.

use std::sync::Arc;
use std::time::Instant;

use mlua::{Lua, Table, UserData, UserDataFields, UserDataMethods, Value};

use crate::progress::{self, Kind, Progress};

mod cpu;
use cpu::{cpu_advanced, group_cpu};
mod narrate;
pub(crate) mod sampler;
mod unset;
use unset::opt_unset;

/// `prova.containerized(spec)` — build a grammar-conformant namespace (`{ client?, container }`) from
/// a compact spec, so first-party recipes and third-party plugins are authored the same way and come
/// out the same shape (the tier-agnostic interface — see docs/design/ecosystem.md).
///
/// The generated `container(ctx, opts?)` provisions via `docker.run`, waits for readiness, ties
/// teardown to the scope with `ctx:manage`, and returns `{ url, container }` — attaching a managed
/// `client` (via `prova.retry`) only when the spec provides a `client` factory, so provisioning works
/// even where the native client is absent (§ black-box). `opts` overrides `image`/`tag`/`timeout`/`env`
/// at call time (a tag applies to `opts.image` too, unless that image already names one or a digest); `env`/`url`/
/// `client` may read `opts`.
///
/// The same recipe expresses the **system under test**: give it `build` instead of `image` and its
/// image is built from the project's own Dockerfile rather than pulled. Nothing else changes — a SUT
/// is not a separate concept, it is a resource whose image happens to be local, so it inherits the
/// topology auto-join, the network vantage, readiness and teardown unchanged. That is what lets a
/// suite drop `requires = { "dotnet" }` for `requires = { "docker" }` and still test the real
/// production artifact (see docs/design/topologies.md).
///
/// Spec fields: `name` (for messages), `image` (base repo, pulled) **or** `build` (built — a
/// `{ context, dockerfile?, tag?, buildargs?, secrets?, target?, pull?, nocache? }` table, or a bare string as
/// shorthand for `{ context = … }`), `tag` (default tag; pulled images only), `port`/`ports`
/// (published; `port` is the primary for readiness + url; a `ports` entry may be a number for a
/// random host port or `{ container, host }` for a fixed one), `command?`, `env?` (table or
/// `function(opts)->table`), `wait?` (`{ port|log }`, default `{ port = primary }`), `timeout?`,
/// `url` (`function(host_port, opts)->string`, required), `client?`
/// (`function(url, opts, container)->handle` — the `container` is passed so a docker-exec client can
/// `exec` into it; a native client just uses `url`), `extra?` (`function(url, opts, container)->table`
/// of additional resource fields beyond the trio, e.g. s3 credentials).
pub(crate) const CONTAINERIZED_LUA: &str = r#"
-- A reference and a tag given beside it, as one reference docker reads. The tag is applied only where the
-- reference names none: `redis` with `6-alpine` is `redis:6-alpine`. A reference pinned by digest
-- (`name@sha256:…` or `name:tag@sha256:…`) is used exactly as written, since a tag appended after a digest
-- is no reference at all. A tag beside a reference that already names a different tag or a digest is
-- refused by name, never silently dropped. A registry's port (`host:5000/redis`) is not a tag: only the
-- last path segment is read.
local function image_ref(image, tag, who)
  local last = image:match("[^/]*$")
  local pinned = last:find("@", 1, true) ~= nil
  local named = last:match("^[^@]*:([^:@]+)")
  if tag == nil or tag == named then return image end
  local whose = (who and (who .. ": ") or "prova.containerized: ")
  if pinned then
    error(whose .. "image " .. image .. " is pinned by digest, so tag " .. tostring(tag)
      .. " beside it can't apply: give the tag inside the reference (name:tag@sha256:...) or drop it", 0)
  end
  if named then
    error(whose .. "image " .. image .. " already names tag " .. named .. ", and tag " .. tostring(tag)
      .. " is given beside it: name one", 0)
  end
  return image .. ":" .. tag
end

function prova.containerized(spec)
  assert(type(spec) == "table", "prova.containerized: pass a spec table")
  assert((spec.image or spec.build) and spec.url,
         "prova.containerized: spec needs `image` (pulled) or `build` (built), and `url`")
  assert(not (spec.image and spec.build),
         "prova.containerized: spec has both `image` and `build` — an image is pulled or built, not both")
  local name = spec.name or "resource"
  local ports = spec.ports
  if type(ports) == "number" then ports = { ports } end
  ports = ports or { spec.port }
  -- The primary container port (for readiness + url). A `ports` entry may be a plain number (random
  -- host port) or a `{ container = N, host = M }` table (fixed host port, e.g. Kafka's advertised
  -- listener), which is passed through to docker.run verbatim.
  local primary = spec.port
  if not primary and ports[1] then
    primary = type(ports[1]) == "table" and ports[1].container or ports[1]
  end
  assert(primary, "prova.containerized: spec needs a `port` (or `ports`)")

  -- Port mode (set by the verb): tests and `prova up` default to random host ports (parallel-safe,
  -- collision-free). `prova up --fixed` sets `prova.ports == "fixed"`, which pins each *random* entry
  -- to its canonical container port so external tools connect on a predictable address. Entries the
  -- author already fixed (`{ container, host }`) are left exactly as written.
  if prova.ports == "fixed" then
    local pinned = {}
    for i, p in ipairs(ports) do
      if type(p) == "number" then
        pinned[i] = { container = p, host = p }
      else
        pinned[i] = p
      end
    end
    ports = pinned
  end

  local ns = { client = spec.client }

  function ns.container(ctx, opts)
    assert(ctx and ctx.manage, name .. ".container(ctx, opts?): pass the fixture/test context first")
    opts = opts or {}

    -- The image is either PULLED (`spec.image`, a published resource) or BUILT (`spec.build`, the
    -- system under test from its own Dockerfile). A built image is the ONLY difference between a SUT
    -- and any other resource: everything downstream — ports, env, the network auto-join, the vantage
    -- swap, readiness, teardown — is identical, which is the point. `opts.image` still overrides
    -- either, so a caller can pin a prebuilt artifact (e.g. an image CI already published).
    local image = opts.image
    if image then
      image = image_ref(image, opts.tag, name)
    else
      if spec.build then
        local b = spec.build
        if type(b) == "string" then b = { context = b } end   -- `build = "."` shorthand
        image = docker.build{
          context = b.context, dockerfile = b.dockerfile, tag = b.tag,
          buildargs = b.buildargs, target = b.target, pull = b.pull, nocache = b.nocache,
        }
      else
        image = image_ref(spec.image, opts.tag or spec.tag, name)
      end
    end
    local timeout = opts.timeout or spec.timeout or "60s"

    local env = opts.env
    if env == nil then
      env = spec.env
      if type(env) == "function" then env = env(opts) end
    end

    local w = spec.wait or { port = primary }
    local wait = { port = w.port, log = w.log, timeout = timeout }

    -- `network`/`alias` (from a topology) join the container to a user-defined network so an
    -- in-network consumer — a containerized SUT — can reach it by DNS. Host publishing is unchanged,
    -- so the resource is dual-homed.
    --
    -- The topology convenience: a `prova.topology` factory exposes an ambient managed network on
    -- `ctx.network`. When the author wrote no explicit `network`, a resource provisioned there
    -- auto-joins that network, aliased by its recipe `name`. Explicit `opts.network` still wins, and
    -- `ctx.network` is nil in ordinary fixtures (and test bodies), so those resources are entirely
    -- unaffected — no network is created and no `.network` field is added.
    local network = opts.network
    local alias = opts.alias
    if network == nil and ctx.network ~= nil then
      network = ctx.network
      alias = alias or name
    end

    -- `host.docker.internal` reaches the host from inside the container: on native Linux via the
    -- `host-gateway` mapping, on Docker Desktop it is provided already (so this is a no-op there).
    -- Passed unconditionally so a containerized SUT can reach a host-bound `http.mock`/`grpc.mock`
    -- (its `.network.url`) without the author threading anything through — one code path, both
    -- platforms. An author-supplied `extra_hosts` is preserved and this is appended.
    local extra_hosts = { "host.docker.internal:host-gateway" }
    if opts.extra_hosts then
      for _, h in ipairs(opts.extra_hosts) do table.insert(extra_hosts, h) end
    end

    -- `files` carries configuration IN rather than baking it into an image
    -- (agent-ergonomics.md#containerized-mounts). A caller's entries win over the recipe's by
    -- path, so a topology can override one config file without forking the recipe.
    local files = spec.files
    if type(files) == "function" then files = files(opts) end
    if opts.files then
      local merged = {}
      for k, v in pairs(files or {}) do merged[k] = v end
      for k, v in pairs(opts.files) do merged[k] = v end
      files = merged
    end

    local container = ctx:manage(docker.run{
      image = image, ports = ports, env = env, command = spec.command, wait = wait,
      network = network, alias = alias, extra_hosts = extra_hosts, files = files,
    })

    local hp = container:host_port(primary)
    local url = spec.url(hp, opts)
    -- The standard resource shape: client/url/container, plus the primary endpoint split out as
    -- host/port so env wiring is `DbHost = res.host, DbPort = res.port` — no host_port() ceremony.
    local res = { url = url, container = container, host = "127.0.0.1", port = hp }

    -- The network vantage: when joined with an alias, expose the address an in-network consumer
    -- uses — the alias + the CONTAINER port (not the mapped host port), and the url rewritten from
    -- the host authority to the network authority. `resource.network = { url, host, port, alias }`.
    if alias then
      local host_authority = "127.0.0.1:" .. hp
      local net_authority = alias .. ":" .. primary
      local at = url:find(host_authority, 1, true)   -- plain find (no Lua-pattern surprises)
      local net_url = at and (url:sub(1, at - 1) .. net_authority .. url:sub(at + #host_authority)) or url
      res.network = { url = net_url, host = alias, port = primary, alias = alias }
    end
    -- Extra resource fields beyond the trio (e.g. s3 credentials): `spec.extra(url, opts, container)`
    -- returns a table merged into the result. The reserved names are `client`/`url`/`container`/`host`/`port`.
    if type(spec.extra) == "function" then
      for k, v in pairs(spec.extra(url, opts, container)) do
        if k ~= "client" and k ~= "url" and k ~= "container" and k ~= "host" and k ~= "port" then res[k] = v end
      end
    end
    if spec.client then
      -- The factory gets the container too, so a docker-exec client (no native driver) can `exec`
      -- into it; a native client just uses `url` and ignores the extra arg.
      res.client = ctx:manage(prova.retry(function() return spec.client(url, opts, container) end,
        { timeout = timeout, message = name .. " did not become ready in time" }))
    end

    -- The tap (docs/design/mocks-proxies-drivers.md): interpose a `socket.proxy` between the SUT
    -- and the REAL container, so any resource gets transcripts and the fault vocabulary with zero
    -- protocol knowledge — the payoff the L4 wiretap was built for. Readiness already probed the
    -- real container port above; the tap is added after, so it never makes a dead resource look
    -- alive. `tap = true` uses the recipe's declared `framing` (turn-level transcripts); a table
    -- overrides it (`tap = { framing = … }`); no framing = raw chunk-level.
    if opts.tap then
      local framing = spec.framing
      if type(opts.tap) == "table" and opts.tap.framing ~= nil then framing = opts.tap.framing end
      local tap = socket.proxy(ctx, {
        upstream = "tcp://127.0.0.1:" .. hp,
        framing = framing,
      })
      -- Route the SUT through the proxy: swap the real host:port authority for the tap's. Works
      -- for a tcp:// url and for a scheme'd one (redis://, amqp://) alike — it is authority
      -- substitution, not a scheme rewrite.
      local tap_hp = tap.addr:match("tcp://127%.0%.0%.1:(%d+)")
      res.url = res.url:gsub("127%.0%.0%.1:" .. hp, "127.0.0.1:" .. tap_hp)
      res.host, res.port = "127.0.0.1", tonumber(tap_hp)
      res.tap = tap
    end
    return res
  end

  return ns
end
"#;

// ---------------------------------------------------------------------------------------------
// shell
// ---------------------------------------------------------------------------------------------

/// Result of `shell.run` — field access (`r.code`, `r.stdout`) plus `r:ok()`.
struct ShellResult {
    code: i32,
    stdout: String,
    stderr: String,
    duration: f64,
}

impl UserData for ShellResult {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("code", |_, this| Ok(this.code));
        fields.add_field_method_get("stdout", |_, this| Ok(this.stdout.clone()));
        fields.add_field_method_get("stderr", |_, this| Ok(this.stderr.clone()));
        fields.add_field_method_get("duration", |_, this| Ok(this.duration));
    }
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("ok", |_, this, ()| Ok(this.code == 0));
    }
}

/// A long-running process started by `shell.spawn` — the primitive for "boot the app, test it, stop
/// it". `proc.pid`, `proc:running()`, `proc:stop()` (async), `proc:wait()` (async). `kill_on_drop`
/// is a backstop, but the blessed pattern is `ctx:defer(function() proc:stop() end)` so the process
/// is reaped during (async) teardown while the runtime is still alive.
struct Process {
    child: Option<tokio::process::Child>,
    pid: Option<u32>,
    // Combined stdout+stderr, captured by reader tasks into a bounded buffer (oldest dropped),
    // so a failed boot is never blind: `proc:output()` returns what the app said.
    output: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    // The tasks filling `output`, until `wait` or `stop` has let them finish.
    readers: OutputReaders,
    // Held while the process runs; dropped when it is stopped or reaped, so prova's own death
    // sweeps a still-live spawn (docs/design/verifiers.md#conduct-lease-survives-prova-death).
    lease: Option<crate::lease::Lease>,
    // The exit code once the process ended on its own, however that was learned: `running()` reaps
    // it too, and a later `wait()` still answers it. None while it runs, or when a signal ended it.
    exited: Option<i32>,
}

/// Cap for a spawned process's captured output. Old bytes drop first.
pub(super) const SPAWN_OUTPUT_CAP: usize = 64 * 1024;

/// How long an ended process's output readers may take to reach its end. A process's own last words are in the pipe when
/// it exits and are read at once; only a descendant still holding the pipe open keeps a reader past this, and what it
/// says later still lands in the buffer.
// timer: ceiling: a reader whose pipe a surviving descendant holds open
const READERS_WITHIN: std::time::Duration = std::time::Duration::from_secs(1);

/// The tasks reading a spawned process's output. An exit and the last output arrive together, in either order, so an
/// output read as soon as the process ended can be missing its end: `settle` first.
#[derive(Default)]
pub(super) struct OutputReaders(Vec<tokio::task::JoinHandle<()>>);

impl OutputReaders {
    /// Read `stream` into `buf` until it ends.
    pub(super) fn read(
        &mut self,
        stream: impl tokio::io::AsyncRead + Unpin + Send + 'static,
        buf: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    ) {
        self.0.push(spawn_output_reader(stream, buf));
    }

    /// Once the process has ended: wait until everything it wrote is in the buffer, at most [`READERS_WITHIN`].
    /// Past that it says so, since the process's output may then be missing its end. Asked again, it answers at once.
    pub(super) async fn settle(&mut self, pid: Option<u32>) {
        let ended = async {
            for reader in self.0.drain(..) {
                let _ = reader.await;
            }
        };
        if tokio::time::timeout(READERS_WITHIN, ended).await.is_err() {
            let pid = pid.map_or_else(String::new, |pid| format!(" (pid {pid})"));
            crate::errln!(
                "prova: a spawned process{pid} has ended, but something it started still holds its output open: what was \
                 read of it may be missing its end"
            );
        }
    }
}

fn spawn_output_reader(
    stream: impl tokio::io::AsyncRead + Unpin + Send + 'static,
    buf: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut stream = stream;
        let mut chunk = [0u8; 8192];
        loop {
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut b = buf.lock().unwrap_or_else(|p| p.into_inner());
                    b.extend_from_slice(&chunk[..n]);
                    if b.len() > SPAWN_OUTPUT_CAP {
                        let overflow = b.len() - SPAWN_OUTPUT_CAP;
                        b.drain(..overflow);
                    }
                }
            }
        }
    })
}

impl UserData for Process {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("pid", |_, this| Ok(this.pid));
    }
    // NOTE: output() lives in add_methods below.
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        // The process's combined stdout+stderr so far (bounded: last 64KB, oldest dropped).
        // The escape hatch for blind boots and the hook for asserting on log output.
        methods.add_method("output", |_, this, ()| {
            let buf = this.output.lock().unwrap_or_else(|p| p.into_inner());
            Ok(String::from_utf8_lossy(&buf).into_owned())
        });
        // Kill and reap. Idempotent — a second stop, or stop after exit, is a no-op.
        //
        // `proc:stop{ grace = "2s" }` asks first: SIGTERM to the group, then the group kill once the
        // grace passes (house rule 4: the grace is the bound, and passing it is handled, never a hang).
        // A process that exits on SIGTERM runs its own teardown (its atexit, a socket it removes, a
        // coverage profile it writes); one that ignores it is killed exactly as a bare stop kills it.
        methods.add_async_method_mut("stop", |_, mut this, opts: Option<Table>| async move {
            reject_shell_opts(&opts, &["grace"], "proc:stop")?;
            let grace = opt_duration(&opts, "grace", "proc:stop")?;
            if let Some(mut child) = this.child.take() {
                #[cfg(unix)]
                if let Some(grace) = grace {
                    crate::lease::term_group(this.pid);
                    let _ = tokio::time::timeout(grace, child.wait()).await;
                }
                #[cfg(not(unix))]
                let _ = grace;
                // On Windows the command runs under `cmd /C <cmd>`, which does NOT exec-replace: cmd.exe
                // stays the parent and the real program (e.g. python) is a CHILD that survives
                // TerminateProcess(cmd.exe) and keeps the inherited stdout/stderr pipe open — wedging
                // teardown forever on the never-closing pipe. Kill the whole tree so descendants die
                // and the pipes reach EOF. (On unix, `sh -c <one command>` exec-replaces, so the child
                // IS the program and `child.kill()` alone suffices.)
                #[cfg(windows)]
                if let Some(pid) = this.pid {
                    let _ =
                        std::process::Command::new("taskkill").args(["/F", "/T", "/PID", &pid.to_string()]).output();
                }
                // On unix the spawn is its own process GROUP: stop the whole tree, exactly as
                // every bounded conduct's kill does — a booted app's workers must not outlive
                // the app (docs/design/verifiers.md#conduct-process-group-reaping).
                crate::lease::kill_group(this.pid);
                let _ = child.kill().await;
                this.lease.take();
                let pid = this.pid;
                this.readers.settle(pid).await;
            }
            Ok(())
        });
        // Wait for exit; returns the exit code, as often as it is asked (nil if a signal ended it, or
        // `stop` did).
        methods.add_async_method_mut("wait", |_, mut this, ()| async move {
            if let Some(mut child) = this.child.take() {
                let status =
                    child.wait().await.map_err(|e| mlua::Error::RuntimeError(format!("process wait failed: {e}")))?;
                this.lease.take(); // exited on its own — nothing left to sweep
                this.exited = status.code();
            }
            // Its last words are read before anyone is told it ended, `running()` having reaped it or not.
            let pid = this.pid;
            this.readers.settle(pid).await;
            Ok(this.exited)
        });
        // Is the process still running? Reaps it if it has already exited, keeping its code for `wait`.
        methods.add_method_mut("running", |_, this, ()| {
            let running = match &mut this.child {
                Some(child) => match child.try_wait() {
                    Ok(None) => true,
                    Ok(Some(status)) => {
                        this.exited = status.code();
                        false
                    }
                    Err(_) => false,
                },
                None => false,
            };
            if !running {
                this.child = None;
                this.lease.take(); // reaped — nothing left to sweep
            }
            Ok(running)
        });
    }
}

/// The options `shell.run` takes, extracted up front (owned) so nothing borrows Lua across the
/// await in the conduct.
struct RunOpts {
    cwd: Option<String>,
    env: Vec<(String, String)>,
    /// Variables removed from the child's environment ([`opt_unset`]), after everything else is set.
    unset: Vec<String>,
    timeout: Option<std::time::Duration>,
    /// Liveness bound (docs/design/verifiers.md#conduct-heartbeat-not-deadline): kill the command
    /// only when NO bytes arrive on either stream for this long. Bounds silence, never work —
    /// the wall-clock `timeout` stays the optional outer bound; the two compose.
    idle_timeout: Option<std::time::Duration>,
    /// Start-up bound (docs/design/agent-ergonomics.md#buildkit-wedge-hangs-suites-silently): kill
    /// the command if NOTHING arrives on either stream within this long of spawn. The one interval
    /// a caller can bound tightly without knowing the work — a tool that has not spoken at all has
    /// not started — and the first byte disarms it for good.
    first_byte: Option<std::time::Duration>,
    check: bool,
    merge_stderr: bool,
    stdin: Option<String>,
    /// Sample a long-lived descendant before anything kills it (`sampler`): its stacks and open
    /// files, once, while it is still alive to be read.
    sample: Option<sampler::SampleOpts>,
}

/// Every option `shell.run` honors — closed by construction
/// (docs/design/agent-ergonomics.md#module-opts-silently-ignored).
const RUN_OPTS: &[&str] = crate::stub_opts::SHELL_OPTS;

/// Every option `shell.spawn` honors. Deliberately NOT `RUN_OPTS`: a spawned process is a handle
/// the caller supervises, so `timeout`/`check`/`stdin` have nothing to act on here. They were
/// silently dropped before this gate — which is the worst possible answer to
/// `shell.spawn(cmd, { timeout = "30s" })`, since the author is asking for a bound and getting
/// none.
const SPAWN_OPTS: &[&str] = crate::stub_opts::SPAWN_OPTS;

/// `args` is the option every other process API in the world takes, and prova takes none — the
/// arguments belong in the command itself, as an argv table. Field evidence, 2026-08-14:
/// `shell.spawn("kubectl", { args = {…} })` started a bare `kubectl` that printed usage into a
/// discarded stdout, and the run failed minutes later waiting for an effect nobody had asked for.
///
/// `spawn` is the worst possible host for a dropped option precisely because the process still
/// STARTS: a no-op option leaves a proof proving nothing, but a dropped `args` leaves a *different
/// command* running, so the failure arrives somewhere else wearing an unrelated diagnosis.
const ARGV_TEACHING: &[crate::opts::Teaching] = &[(
    "args",
    "is not an option — the arguments are part of the command: pass an argv table \
     (`{ \"kubectl\", \"get\", \"pods\" }`), which runs the program directly with no shell and no \
     quoting, or a single string (`\"kubectl get pods\"`), which goes through a shell",
)];

/// Both shell verbs' gate, carrying the `args` teaching — the mistake is identical on either, and
/// on `run` it is just as silent (a bare `kubectl` exits non-zero with usage on stdout, which
/// without `check = true` is a result the proof happily reads).
fn reject_shell_opts(opts: &Option<Table>, accepted: &[&str], site: &str) -> mlua::Result<()> {
    let Some(t) = opts else { return Ok(()) };
    crate::opts::Closed { accepted, hidden: &[], teachings: ARGV_TEACHING, example: None }.check(t, site)
}

/// One duration option, refused rather than dropped when it cannot be read.
fn opt_duration(opts: &Option<Table>, key: &str, site: &str) -> mlua::Result<Option<std::time::Duration>> {
    match opt_string(opts, key)? {
        Some(s) => crate::model::require_duration(site, key, &s).map(Some).map_err(mlua::Error::RuntimeError),
        None => Ok(None),
    }
}

fn parse_run_opts(opts: &Option<Table>) -> mlua::Result<RunOpts> {
    reject_shell_opts(opts, RUN_OPTS, "shell.run")?;
    Ok(RunOpts {
        cwd: opt_string(opts, "cwd")?,
        env: opt_env(opts)?,
        unset: opt_unset(opts, "shell.run")?,
        timeout: opt_duration(opts, "timeout", "shell.run")?,
        idle_timeout: opt_duration(opts, "idle_timeout", "shell.run")?,
        // `first_byte = "0s"` disables it explicitly — a zero is a choice, not a parse failure.
        first_byte: opt_duration(opts, "first_byte", "shell.run")?.filter(|d| !d.is_zero()),
        check: opts.as_ref().map(|o| o.get::<Option<bool>>("check")).transpose()?.flatten().unwrap_or(false),
        // Fold stderr into stdout in the result — the portable replacement for `2>&1`.
        merge_stderr: opts
            .as_ref()
            .map(|o| o.get::<Option<bool>>("merge_stderr"))
            .transpose()?
            .flatten()
            .unwrap_or(false),
        // Feed the program's stdin — the portable replacement for a `printf x | cmd` pipe.
        stdin: opt_string(opts, "stdin")?,
        sample: opt_sample(opts)?,
    })
}

/// `sample = { after = "<duration>", matching = "<substring of a command line>", into = "<dir>" }`:
/// every key required, none other taken.
fn opt_sample(opts: &Option<Table>) -> mlua::Result<Option<sampler::SampleOpts>> {
    let Some(t) = opts.as_ref().map(|o| o.get::<Option<Table>>("sample")).transpose()?.flatten() else {
        return Ok(None);
    };
    let sample = Some(t.clone());
    crate::opts::Closed { accepted: crate::stub_opts::SHELL_SAMPLE, hidden: &[], teachings: &[], example: None }
        .check(&t, "shell.run sample")?;
    let need = |key: &str| -> mlua::Result<String> {
        opt_string(&sample, key)?.ok_or_else(|| {
            mlua::Error::RuntimeError(format!(
                "shell.run: sample needs `{key}` (sample = {{ after = \"150s\", matching = \"/deps/\", into = dir }})"
            ))
        })
    };
    let after = crate::model::require_duration("shell.run sample", "after", &need("after")?)
        .map_err(mlua::Error::RuntimeError)?;
    Ok(Some(sampler::SampleOpts { after, matching: need("matching")?, into: std::path::PathBuf::from(need("into")?) }))
}

/// Put the child in its own process group (unix), so a kill can be a GROUP kill
/// (docs/design/verifiers.md#conduct-process-group-reaping) and the lease's sweep has one
/// address for the whole tree. Non-unix: no-op (job objects are the windows lane's business).
pub(super) fn isolate_group(command: &mut tokio::process::Command) {
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(not(unix))]
    let _ = command;
}

/// How a supervised conduct ended: ran to completion, or was killed for silence (carrying what
/// had been captured when the idle clock ran out, so the error can show where it stalled).
pub(super) enum Supervised {
    Finished(std::process::Output),
    Idle {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        /// Where the tree was when the bound fired, read before the kill ([`sampler::at_kill`]).
        seen: sampler::Seen,
    },
    /// The wall clock fired — the unconditional outer bound, killed as a GROUP like every
    /// controlled kill (docs/design/verifiers.md#conduct-process-group-reaping).
    Wall {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
        seen: sampler::Seen,
    },
    /// The first-byte clock fired: the tool said NOTHING on either stream, so it never started.
    /// Carries no tails — there are none, and that absence is the whole finding — only where it
    /// was waiting when the bound fired.
    Mute {
        seen: sampler::Seen,
    },
}

/// How often a supervised conduct tells its activity what moved: well inside the renderer's still-line period.
const MOVE_LOOK: std::time::Duration = std::time::Duration::from_secs(60);

/// Drive a child under supervision — every bounded conduct routes here, so every bound's kill
/// is explicit code that can reap the whole GROUP (never a dropped future's child-only kill).
/// The idle clock (docs/design/verifiers.md#conduct-heartbeat-not-deadline) re-arms on any byte
/// and kills only when a window passes with no bytes AND no CPU progress; the wall clock is the
/// unconditional outer bound. Either may be absent. The exit wait after both streams close is
/// bounded by the same clocks — a child that closed its pipes and lingers doing nothing is
/// dead. `kill_on_drop` stays as the last-resort child-only kill if this future is cancelled
/// some other way; the lease covers prova's own death.
pub(super) async fn run_supervised(
    mut command: tokio::process::Command,
    input: Option<String>,
    idle: Option<std::time::Duration>,
    wall: Option<std::time::Duration>,
    first_byte: Option<std::time::Duration>,
    sample: Option<sampler::SampleOpts>,
    activity: Option<&crate::progress::Activity>,
) -> std::io::Result<Supervised> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .stdin(match &input {
            Some(_) => std::process::Stdio::piped(),
            None => std::process::Stdio::null(),
        })
        .kill_on_drop(true);
    isolate_group(&mut command);
    let mut child = command.spawn()?;
    let _lease = crate::lease::Lease::register(&command, child.id());
    if let Some(input) = input {
        if let Some(mut si) = child.stdin.take() {
            si.write_all(input.as_bytes()).await?;
            si.shutdown().await?; // close so the child sees EOF
        }
    }
    let mut out = child.stdout.take().ok_or_else(|| std::io::Error::other("child stdout was not captured"))?;
    let mut err = child.stderr.take().ok_or_else(|| std::io::Error::other("child stderr was not captured"))?;
    let pid = child.id();
    let mut last_cpu = pid.and_then(group_cpu);
    let deadline = wall.map(|w| tokio::time::Instant::now() + w);
    // Armed at spawn, disarmed by the first byte on either stream — a tool answers once, and after
    // that the question ("did it ever start?") is settled for the rest of the conduct.
    let mut mute_until = first_byte.map(|f| tokio::time::Instant::now() + f);
    // With no idle bound, the idle arm still ticks (as a coarse heartbeat interval) but never
    // kills — the check below requires an actual idle bound to act.
    let tick = idle.unwrap_or(std::time::Duration::from_secs(3600));
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let (mut out_done, mut err_done) = (false, false);
    let (mut buf_o, mut buf_e) = ([0u8; 8192], [0u8; 8192]);
    let mut sampling = sampler::Sampling::new(sample);
    // What moved since the last look, told to the activity (D's must still-says-progress-not-time): its own CPU sample,
    // so the idle bound's comparison above is never disturbed by the look.
    let (mut moved_bytes, mut look_cpu) = (0u64, pid.and_then(group_cpu));
    let mut look_at = tokio::time::Instant::now() + MOVE_LOOK;
    while !(out_done && err_done) {
        tokio::select! {
            r = out.read(&mut buf_o), if !out_done => match r? {
                0 => out_done = true,
                n => {
                    mute_until = None;
                    moved_bytes += n as u64;
                    stdout.extend_from_slice(&buf_o[..n]);
                }
            },
            r = err.read(&mut buf_e), if !err_done => match r? {
                0 => err_done = true,
                n => {
                    mute_until = None;
                    moved_bytes += n as u64;
                    stderr.extend_from_slice(&buf_e[..n]);
                    if let Some(on) = activity.and_then(|_| named_wait(&stderr, n)) {
                        activity.into_iter().for_each(|a| a.waits(&on));
                    }
                }
            },
            // Recreated each iteration, so every chunk read above re-arms the clock. Silence on
            // the pipes is only HALF the evidence when it fires: a big compile says nothing for
            // minutes while working flat-out, so a quiet window with CPU progress is life —
            // kill only when both are absent (bytes OR work is the heartbeat).
            () = tokio::time::sleep(tick) => {
                if idle.is_some() && !cpu_advanced(pid, &mut last_cpu) {
                    let seen = killed(pid, &mut child).await;
                    return Ok(Supervised::Idle { stdout, stderr, seen });
                }
            }
            // The wall clock: fires regardless of how healthy the heartbeat is — the two bounds
            // answer different questions (is it dead? / may it keep going?).
            () = tokio::time::sleep_until(deadline.unwrap_or_else(tokio::time::Instant::now)), if deadline.is_some() => {
                let seen = killed(pid, &mut child).await;
                return Ok(Supervised::Wall { stdout, stderr, seen });
            }
            // The first-byte clock: a third question — did it ever START? Unlike the idle clock it
            // ignores CPU entirely, because a tool wedged on a hung daemon burns none and one that
            // is merely slow to speak has still said nothing a caller can act on.
            () = tokio::time::sleep_until(mute_until.unwrap_or_else(tokio::time::Instant::now)), if mute_until.is_some() => {
                let seen = killed(pid, &mut child).await;
                return Ok(Supervised::Mute { seen });
            }
            // The sampler's look: evidence only, it never ends the conduct.
            () = tokio::time::sleep_until(sampling.at()), if sampling.armed(pid) => sampling.look(pid).await,
            // The movement look: what moved since the last, told to the activity; nothing moved says nothing.
            () = tokio::time::sleep_until(look_at), if activity.is_some() => {
                let working = cpu_advanced(pid, &mut look_cpu);
                if let Some(activity) = activity.filter(|_| moved_bytes > 0 || working) {
                    activity.moved(std::mem::take(&mut moved_bytes), working);
                }
                look_at = tokio::time::Instant::now() + MOVE_LOOK;
            }
        }
    }
    // Streams closed, exit pending: the same clocks and the same evidence bound the wait — a
    // child that closed its pipes but still computes is alive; one that lingers doing nothing
    // is dead.
    loop {
        let wait_slice =
            deadline.map(|d| d.saturating_duration_since(tokio::time::Instant::now()).min(tick)).unwrap_or(tick);
        match tokio::time::timeout(wait_slice, child.wait()).await {
            Ok(status) => return Ok(Supervised::Finished(std::process::Output { status: status?, stdout, stderr })),
            Err(_) => {
                let wall_fired = deadline.is_some_and(|d| tokio::time::Instant::now() >= d);
                if wall_fired {
                    let seen = killed(pid, &mut child).await;
                    return Ok(Supervised::Wall { stdout, stderr, seen });
                }
                if idle.is_some() && !cpu_advanced(pid, &mut last_cpu) {
                    let seen = killed(pid, &mut child).await;
                    return Ok(Supervised::Idle { stdout, stderr, seen });
                }
            }
        }
    }
}

/// What a process says when it waits on another's lock: cargo's own line, printed whatever its stderr is.
const WAIT_MARKERS: &[&str] = &["Blocking waiting for file lock"];

/// The wait the stream's newest `n` bytes name, as its line, or none: the last line holding a [`WAIT_MARKERS`]
/// marker, read from those bytes and the line they finish (a read can split a line). Pure.
fn named_wait(stream: &[u8], n: usize) -> Option<String> {
    let new_from = stream.len().saturating_sub(n);
    let line_from = stream[..new_from].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let text = String::from_utf8_lossy(&stream[line_from..]);
    text.lines().rfind(|l| WAIT_MARKERS.iter().any(|m| l.contains(m))).map(|l| l.trim().to_string())
}

/// A bound fired: read where the conduct's tree was ([`sampler::at_kill`]), then kill it as a group.
async fn killed(pid: Option<u32>, child: &mut tokio::process::Child) -> sampler::Seen {
    let seen = sampler::at_kill(pid).await;
    crate::lease::kill_group(pid);
    child.kill().await.ok();
    seen
}

/// The heading of a killed conduct's last section: its processes' states and stacks, read after the
/// bound fired and before the kill, so a hang no one can reproduce still says where it waited.
const WHERE_IT_WAS: &str = "--- where it was, before the kill ---\n";

/// The output of a bounded command that finished, or the bound that ended it, as an error naming its kind. A bound
/// that ended a command stalled on the host ([`host_stall`]) is said as that, and is infra by its type as well as a
/// timeout: its code never ran to be judged.
fn finished(supervised: Supervised, cmd: &CommandSpec, o: &RunOpts) -> mlua::Result<std::process::Output> {
    match supervised {
        Supervised::Finished(output) => Ok(output),
        Supervised::Idle { stdout, stderr, seen } => {
            let idle = o.idle_timeout.unwrap_or_default();
            let stall = host_stall(&stdout, &stderr, &seen);
            Err(crate::timed_out::past_stalled(
                "idle_timeout",
                format!(
                    "shell.run: no output and no CPU progress for {idle:?} (idle_timeout) — \
                     killed as dead{}: {cmd}\n\
                     --- stderr tail ---\n{}\n--- stdout tail ---\n{}\n{WHERE_IT_WAS}{}",
                    if stall { STALLED } else { "" },
                    tail(&String::from_utf8_lossy(&stderr), 4096),
                    tail(&String::from_utf8_lossy(&stdout), 4096),
                    seen.text,
                ),
                stall,
            ))
        }
        Supervised::Wall { stdout, stderr, seen } => {
            let budget = o.timeout.unwrap_or_default();
            let stall = host_stall(&stdout, &stderr, &seen);
            Err(crate::timed_out::past_stalled(
                "timeout",
                format!(
                    "shell.run timed out after {budget:?}{}: {cmd}\n\
                     --- stderr tail ---\n{}\n--- stdout tail ---\n{}\n{WHERE_IT_WAS}{}",
                    if stall { STALLED } else { "" },
                    tail(&String::from_utf8_lossy(&stderr), 4096),
                    tail(&String::from_utf8_lossy(&stdout), 4096),
                    seen.text,
                ),
                stall,
            ))
        }
        // No tails to show, and their absence IS the report: this command never spoke, so it
        // never started. Said as a different sentence from a timeout on purpose — "slow" and
        // "never answered" send an operator to different places.
        Supervised::Mute { seen } => {
            let bound = o.first_byte.unwrap_or_default();
            let stall = host_stall(&[], &[], &seen);
            Err(crate::timed_out::past_stalled(
                "first_byte",
                format!(
                    "shell.run: no output at all within {bound:?} (first_byte){} — the command never \
                     answered, so it never started: {cmd}\n{WHERE_IT_WAS}{}",
                    if stall { STALLED } else { "" },
                    seen.text,
                ),
                stall,
            ))
        }
    }
}

/// How a bound's first line says a command stalled on the host.
const STALLED: &str =
    ", stalled on the host (an uninterruptible wait, no word, no stack: its code never ran to be judged)";

/// Whether a command killed at its bound was stalled on the host, never its own: its process sat in an uninterruptible
/// wait and gave up no stack ([`sampler::stalled`]), and it said nothing on either stream. Pure. A word on stdout or
/// stderr is the command's own, so it stays a timeout the proof judges.
fn host_stall(stdout: &[u8], stderr: &[u8], seen: &sampler::Seen) -> bool {
    let silent = |b: &[u8]| b.iter().all(u8::is_ascii_whitespace);
    seen.stalled && silent(stdout) && silent(stderr)
}

/// One `shell.run` conduct: build the command, bracket the blocking region with progress, drive
/// it under the stdin/timeout policy, and fold the streams per `merge_stderr`.
async fn run_command(cmd: &CommandSpec, o: &RunOpts, progress: &Arc<dyn Progress>) -> mlua::Result<ShellResult> {
    let mut command = cmd.build();
    if let Some(dir) = &o.cwd {
        command.current_dir(dir);
    }
    for (k, v) in &o.env {
        command.env(k, v);
    }
    for k in &o.unset {
        command.env_remove(k);
    }

    // Bracket the blocking region: a captured build says nothing until it exits, which is
    // pause #2 in the inventory. The renderer decides whether this is worth a line — a 30ms
    // `echo` stays silent, a two-minute `cargo build` does not.
    let activity = progress::start(progress, Kind::Command, cmd.narrated_name());
    let start = Instant::now();
    // With `stdin`, pipe the input in and reap via wait_with_output; otherwise `output()`
    // with stdin EXPLICITLY nulled. tokio's `output()` — unlike std's — only forces
    // stdout/stderr and lets stdin INHERIT, so a child that reads stdin (a journaling
    // shim's `cat`, an interactive prompt) blocks forever whenever the harness's own
    // stdin is a non-closing pipe. That was a live 40-minute suite hang under the
    // coverage conduct. Hermetic default: a test's child sees EOF, never the harness's
    // stdin; a proof that means to feed input says `stdin = ...`.
    // Dead means dead (docs/design/verifiers.md#timeout-reaps-the-conduct): every BOUNDED run
    // routes through the supervisor, so every bound's kill is explicit code that reaps the whole
    // group (docs/design/verifiers.md#conduct-process-group-reaping). kill_on_drop stays as the
    // last-resort child-only kill for an externally-cancelled future.
    command.kill_on_drop(true);
    // Every run, bounded or not, is read by the supervisor: an unbounded one has no bound to fire, but its movement and
    // the waits it names still reach its activity, so a plain `cargo test` leg says "still running" and the lock it
    // waits on like any other.
    let supervised = run_supervised(
        command,
        o.stdin.clone(),
        o.idle_timeout,
        o.timeout,
        o.first_byte,
        o.sample.clone(),
        Some(&activity),
    )
    .await
    .map_err(|e| spawn_failed(cmd, &e, o.cwd.as_deref()))?;
    let output = finished(supervised, cmd, o)?;

    let mut stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if o.merge_stderr {
        // Post-hoc concatenation: the streams were captured on separate pipes, so exact
        // interleaving is approximate, but all output is present in `stdout` and `stderr` is
        // emptied — the `2>&1` intent (everything on one stream) without a shell.
        stdout.push_str(&stderr);
        stderr.clear();
    }
    let result = ShellResult {
        code: output.status.code().unwrap_or(-1),
        stdout,
        stderr,
        duration: start.elapsed().as_secs_f64(),
    };
    note_refusal(cmd, result.code, &output.stderr);
    if result.code == 0 {
        activity.done();
    } else {
        activity.done_with(format!("exit {}", result.code));
    }
    Ok(result)
}

pub(crate) fn make_shell(lua: &Lua, progress: &Arc<dyn Progress>) -> mlua::Result<Table> {
    let shell = lua.create_table()?;
    // The process transport's interpose posture: the journaling PATH shim (proofs/spec/process).
    shell.set("proxy", super::shellproxy::proxy_fn(lua)?)?;
    shell.set("run", {
        let progress = Arc::clone(progress);
        lua.create_async_function(move |lua, (cmd, opts): (mlua::Value, Option<Table>)| {
            let progress = Arc::clone(&progress);
            async move {
                super::runtime_only("shell.run")?;
                // A string runs through a shell (`"cargo build --release"` verbatim); an argv
                // table runs the program directly — no shell, no quoting.
                let cmd = CommandSpec::parse(cmd)?;
                let o = parse_run_opts(&opts)?;
                crate::cargo_deps::note(&lua, &cmd.launched(), &o.env, o.cwd.as_deref());
                let result = run_command(&cmd, &o, &progress).await?;
                if o.check && result.code != 0 {
                    // Builds put failure detail on either stream (msbuild/pnpm favor stdout),
                    // so the error carries the tail of both — better than a hand-rolled assert.
                    return Err(mlua::Error::RuntimeError(format!(
                        "shell.run: command exited {} (check=true): {cmd}\n--- stderr ---\n{}\n--- stdout ---\n{}",
                        result.code,
                        tail(&result.stderr, 4096),
                        tail(&result.stdout, 4096)
                    )));
                }
                lua.create_userdata(result)
            }
        })?
    })?;

    // shell.spawn(cmd, { cwd, env }) → a Process handle for a long-running command (a booted app,
    // a mock server). stdout/stderr are discarded in v1. Called inside prova's runtime, so the
    // tokio process driver is available.
    shell.set(
        "spawn",
        lua.create_function(|lua, (cmd, opts): (mlua::Value, Option<Table>)| {
            super::runtime_only("shell.spawn")?;
            let cmd = CommandSpec::parse(cmd)?;
            reject_shell_opts(&opts, SPAWN_OPTS, "shell.spawn")?;
            let cwd = opt_string(&opts, "cwd")?;
            let env = opt_env(&opts)?;
            let unset = opt_unset(&opts, "shell.spawn")?;
            crate::cargo_deps::note(lua, &cmd.launched(), &env, cwd.as_deref());
            let mut command = cmd.build();
            if let Some(dir) = &cwd {
                command.current_dir(dir);
            }
            for (k, v) in &env {
                command.env(k, v);
            }
            for k in &unset {
                command.env_remove(k);
            }
            command
                // stdin nulled for the same hermeticity as shell.run: a spawned server must
                // never sit on the HARNESS's stdin (tokio inherits it by default).
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true);
            isolate_group(&mut command);
            let mut child =
                command.spawn().map_err(|e| mlua::Error::RuntimeError(format!("shell.spawn failed: {e}")))?;
            let pid = child.id();
            let lease = Some(crate::lease::Lease::register(&command, pid));
            let output = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut readers = OutputReaders::default();
            if let Some(out) = child.stdout.take() {
                readers.read(out, output.clone());
            }
            if let Some(err) = child.stderr.take() {
                readers.read(err, output.clone());
            }
            lua.create_userdata(Process { child: Some(child), pid, output, readers, lease, exited: None })
        })?,
    )?;

    Ok(shell)
}

/// What to run: a **string** (routed through a shell, so `"cargo build --release"` works verbatim)
/// or an **argv table** (`{"psql", "-tAc", sql}` — no shell, no quoting), mirroring `container:run`.
///
/// The argv form is what makes passing *content* to a local CLI safe — SQL, Lua source, JSON, a
/// path with spaces. There is no quoting layer to get wrong, so there is nothing to get wrong. Its
/// absence previously forced authors to route around the API (write the payload to a temp file and
/// pass a path) for the local half of an SDK whose containerized half had argv all along. See
/// `docs/design/agent-ergonomics.md` §1.
pub(super) enum CommandSpec {
    Shell(String),
    Argv(Vec<String>),
}

impl CommandSpec {
    /// A short label for an activity line. Truncated hard: a `cargo build` invocation with twenty
    /// flags is not what someone staring at a stalled run needs — the program and a hint of its
    /// arguments is. The full command is still in the error on failure.
    pub(super) fn display_name(&self) -> String {
        const MAX: usize = 60;
        let full = match self {
            Self::Shell(s) => s.clone(),
            Self::Argv(argv) => argv.join(" "),
        };
        let flat = full.split_whitespace().collect::<Vec<_>>().join(" ");
        if flat.chars().count() <= MAX {
            return flat;
        }
        let head: String = flat.chars().take(MAX - 1).collect();
        format!("{head}…")
    }

    /// The command as a slow run narrates it: [`Self::display_name`] when it fits, else its command word and the words
    /// that say what it does, with the options between them elided. Cut at the fit alone, `aws --profile p --region r
    /// ec2 describe-instances …` said only `aws --profile p --region r …`. An option's value is the word after a
    /// `--name` with no `=`; a lone short or boolean flag is dropped alone. Never used to match anything: the leaf
    /// marks read [`Self::display_name`].
    pub(super) fn narrated_name(&self) -> String {
        let words: Vec<String> = match self {
            Self::Shell(s) => s.split_whitespace().map(str::to_string).collect(),
            // An argv's words are its elements: an option's value with spaces in it is one word, elided whole.
            Self::Argv(argv) => argv.clone(),
        };
        narrate::narrated(self.display_name(), &words)
    }

    /// The command as the run's dep-info watch reads it (crate::cargo_deps::note): a string is a
    /// shell string, never split into words (what it runs is the shell's to say), and an argv is
    /// its words as given.
    pub(super) fn launched(&self) -> crate::cargo_deps::Launched<'_> {
        match self {
            Self::Shell(s) => crate::cargo_deps::Launched::Shell(s),
            Self::Argv(argv) => crate::cargo_deps::Launched::Argv(argv),
        }
    }

    pub(super) fn parse(v: mlua::Value) -> mlua::Result<Self> {
        match v {
            mlua::Value::String(s) => Ok(Self::Shell(s.to_str()?.to_string())),
            mlua::Value::Table(t) => {
                let argv: Vec<String> = t
                    .sequence_values::<String>()
                    .collect::<mlua::Result<_>>()
                    .map_err(|e| mlua::Error::RuntimeError(format!("argv entries must all be strings: {e}")))?;
                if argv.is_empty() {
                    return Err(mlua::Error::RuntimeError(
                        r#"argv table is empty — expected { "program", "arg", … }"#.into(),
                    ));
                }
                Ok(Self::Argv(argv))
            }
            other => Err(mlua::Error::RuntimeError(format!(
                "command must be a string (run via a shell) or an argv table (no shell, no quoting), got {}",
                other.type_name()
            ))),
        }
    }

    pub(super) fn build(&self) -> tokio::process::Command {
        let mut c = match self {
            Self::Shell(s) => shell_command(s),
            Self::Argv(argv) => match horai_for(argv) {
                // A build records what it used and prunes its build dir as it ends (horai HORAI.md
                // §4.4): every conduct, deputy and gate, without one of them remembering to. With
                // sessions, every cargo build of the run is one kept build, so a prune at the end of
                // nextest never takes the units the run's later build, clippy or graph still need.
                Some((horai, sessions)) => {
                    let mut c = tokio::process::Command::new(horai);
                    c.args(["run", "--"]).args(argv);
                    if let Some(id) = session().filter(|_| sessions) {
                        c.env(HORAI_SESSION_ENV, id);
                    }
                    c
                }
                None => {
                    let mut c = tokio::process::Command::new(&argv[0]);
                    c.args(&argv[1..]);
                    c
                }
            },
        };
        // Everything launched from a suite is, by construction, INSIDE a prova run — so stamp the
        // nesting depth here, at the one place both `shell.run` and `shell.spawn` pass through,
        // rather than trying to recognize which commands are prova. That recognition is not
        // available: a string command is opaque (`sh -c "…"`), and the prova that matters is often
        // reached through a wrapper. Stamping unconditionally also makes the marker transitive —
        // `make` forwards its environment, so the prova three levels down still learns the truth.
        // On anything that is not prova it is an inert variable.
        //
        // Set BEFORE the caller's `env = { … }` overlay is applied, so a suite can override the
        // depth deliberately (proving the top-level behavior from inside a nested run needs exactly
        // that) while the default costs the author nothing.
        c.env(crate::RUN_DEPTH_ENV, (crate::run_depth() + 1).to_string());
        // A watched run's mark, by which what outlives the run is told to be its own (crate::leaves).
        if let Some(marks) = crate::leaves::mark(&self.display_name()) {
            c.env(crate::leaves::MARKS_ENV, marks);
        }
        // A state-dir override (`PROVA_VAR_DIR`) is the invoking run's, never its children's: a
        // proof that runs prova in a sandbox package expects that package's own `.prova/var`, and
        // inheriting the outer root moved every such child's record elsewhere (Herald sets it for
        // every gate; Prova's own gate went red on missing last-run.json, 2026-11-09). Empty is
        // "unset" by definition (prova-cli var.rs), and the caller's `env` overlay still wins, as
        // the proofs that pin it explicitly already do.
        c.env("PROVA_VAR_DIR", "");
        // `PROVA_REQUIRES` likewise: a gate's strict mode is its own run's, and a proof that drives a
        // nested prova to watch a requirement skip must see the skip, not inherit the gate's mode.
        c.env(crate::REQUIRES_ENV, "");
        // `[isolation]`: the run's own roots in place of the host's live services, for every child.
        // Before the caller's overlay, which still wins for a proof that names the host on purpose.
        for (name, value) in crate::isolation::applied() {
            c.env(name, value);
        }
        // nextest's double-spawn turns a case it cannot execute (its binary gone under the run) into a plain failure
        // of exit 70; spawned directly, nextest types it `<error type="execution failure">`, which junit reads as
        // infra, never a red that pairs into a flake (ergon:E/prova-infra-never-a-flake). By argv, so every conduct
        // gets it, prova.cargo's and a repo's own; a host's setting, and the caller's overlay after this, win.
        if let Self::Argv(argv) = self {
            if is_nextest_run(argv) && std::env::var_os(NEXTEST_DOUBLE_SPAWN).is_none() {
                c.env(NEXTEST_DOUBLE_SPAWN, "0");
            }
            // The run's own capacity notes, handed to every nextest conduct (ergon:E/capacity-notes-run-scoped), so a
            // row that never had the host's slot reads as infra through junit.load whoever conducts it. Always the
            // run's, never inherited; the caller's overlay after this still wins (prova.cargo's per-conduct file).
            if is_nextest_run(argv) {
                c.env(super::junit::PROVA_INFRA_FILE, super::junit::fresh_run_notes());
            }
        }
        c
    }
}

/// nextest's switch for spawning each test through itself; prova sets it to `0` on a `cargo nextest run`. It is a
/// fleet-wide change to every gate's conduct, and its off switch is the host's own: `NEXTEST_DOUBLE_SPAWN=1` in the
/// environment prova runs in leaves nextest as it was (D m/34237), as does a proof's `env` overlay.
pub const NEXTEST_DOUBLE_SPAWN: &str = "NEXTEST_DOUBLE_SPAWN";

/// Set to `0` to run every cargo build without horai.
pub const HORAI_ENV: &str = "PROVA_HORAI";

/// What `horai run` exits with when it refuses a build admission to the disk (EX_TEMPFAIL): "not now".
pub const HORAI_NOT_NOW: i32 = 75;

/// Whether a horai-wrapped build of this run was refused admission (exit [`HORAI_NOT_NOW`]).
static NOT_NOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Wrapped in horai, a build that horai refuses admission ends 75 (EX_TEMPFAIL): "not now". The
/// exit alone is ambiguous, since `horai run` passes its child's own 75 through, so it counts only
/// when horai's refusal record for this run's session says so (`horai refused <session>` exits 0;
/// D m/8928). Anything else stays an ordinary failure, said as such.
///
/// A refusal can also come from inside the conduct: a horai run under a nextest case inherits the
/// session, is refused, and the conduct then fails with its own code (typhon d570db0, 12-05: nextest
/// exited 100 and the gate bounced for the host's disk). So every failed wrapped conduct asks, once a
/// run, and a refusal recorded under its session makes the run not-now
/// (ergon:E/nested-not-now-is-not-now). Only a 75 with no refusal recorded is said.
///
/// A newer horai also says why it built nothing, as its last stderr line: `{"horai":"no-build","kind":K,...}`. A
/// `disk-floor` or `slot-wait` there, with exit 75, is the host's, so the run is not-now without asking; the kind is
/// read by value, never the `why`'s wording. Any other kind, or none, asks as before.
fn note_refusal(cmd: &CommandSpec, code: i32, stderr: &[u8]) {
    if code == 0 || admission_refused() {
        return;
    }
    let CommandSpec::Argv(argv) = cmd else { return };
    let Some((horai, true)) = horai_for(argv) else {
        return;
    };
    if host_said_no_build(code, stderr) {
        NOT_NOW.store(true, std::sync::atomic::Ordering::SeqCst);
        return;
    }
    let refused = session().is_some_and(|id| {
        std::process::Command::new(&horai)
            .args(["refused", &id])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    });
    if refused {
        NOT_NOW.store(true, std::sync::atomic::Ordering::SeqCst);
    } else if code == HORAI_NOT_NOW {
        crate::errln!("prova: exit 75 without a horai refusal: {cmd} failed");
    }
}

/// Whether a wrapped build's end is horai's own no-build for a cause that is the host's: exit 75 and, as the last
/// non-blank stderr line, horai's typed line with kind `disk-floor` or `slot-wait`. Only the last line counts, since
/// horai says it after its child's output, so a child's echo of one earlier never makes a red not-now.
fn host_said_no_build(code: i32, stderr: &[u8]) -> bool {
    code == HORAI_NOT_NOW && matches!(no_build_kind(stderr).as_deref(), Some("disk-floor" | "slot-wait"))
}

/// The kind of horai's no-build line, when it is the last non-blank line of `stderr`.
fn no_build_kind(stderr: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stderr);
    let last = text.lines().rev().find(|l| !l.trim().is_empty())?;
    let v: serde_json::Value = serde_json::from_str(last.trim()).ok()?;
    if v.get("horai")?.as_str()? != "no-build" {
        return None;
    }
    v.get("kind")?.as_str().map(str::to_owned)
}

/// Whether this run met a horai refusal: the run is then "not now", no verdict, never red (horai
/// HORAI.md §6; E, L 2026-11-11). A gate that ends this way is retried, never bounced.
pub fn admission_refused() -> bool {
    NOT_NOW.load(std::sync::atomic::Ordering::SeqCst)
}

/// The session horai counts kept builds by: every cargo build of one run is one kept build.
pub const HORAI_SESSION_ENV: &str = "HORAI_SESSION";

/// This run's identity, as the session its builds share; set once when the run is named.
static SESSION: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Name the session this process's wrapped builds share (the run's id).
pub fn set_session(id: &str) {
    *SESSION.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(id.to_owned());
}

/// The session: one inherited from the environment wins (a gate, or an outer run, is one session
/// even when prova runs nested), else this run's own id, else (a run with no journal, outside a
/// version-controlled tree) one minted for this process, so every build is in a session and a
/// refusal can always be asked about.
fn session() -> Option<String> {
    if let Some(inherited) = std::env::var(HORAI_SESSION_ENV).ok().filter(|v| !v.is_empty()) {
        return Some(inherited);
    }
    let mut own = SESSION.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    Some(
        own.get_or_insert_with(|| {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            format!("prova-{}-{nanos}", std::process::id())
        })
        .clone(),
    )
}

/// What an installed horai can do, read from `horai run`'s own usage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Horai {
    run: bool,
    sessions: bool,
}

/// Whether to wrap `argv` in a horai that can do `can`: a `cargo nextest run` whenever horai knows
/// `run`; any other cargo build (build, check, clippy, test) only when it also knows sessions, since
/// a horai counting commands would prune after each one and take what the run's next step needs.
fn wraps(argv: &[String], can: Horai) -> bool {
    can.run && (is_nextest_run(argv) || (can.sessions && is_cargo_build(argv)))
}

/// The `horai` to wrap `argv` in, and whether it knows sessions: only when `horai` is on PATH,
/// never with `PROVA_HORAI=0`, and only for what [`wraps`] says. `horai run` brackets the build,
/// records the units it used and prunes the build dir; the command's exit code and output are
/// unchanged.
fn horai_for(argv: &[String]) -> Option<(std::path::PathBuf, bool)> {
    if cargo_at(argv).is_none() || std::env::var(HORAI_ENV).is_ok_and(|v| v == "0") {
        return None;
    }
    let horai = std::env::split_paths(&std::env::var_os("PATH")?).map(|dir| dir.join("horai")).find(|p| p.is_file())?;
    let can = horai_can(&horai);
    wraps(argv, can).then_some((horai, can.sessions))
}

/// What this `horai` can do (an older one would fail every wrapped build), asked once per binary
/// path per process: `horai run` with no command answers with its own usage, which names `run`, and
/// names HORAI_SESSION once it counts kept builds by session.
fn horai_can(horai: &std::path::Path) -> Horai {
    static KNOWN: std::sync::Mutex<Vec<(std::path::PathBuf, Horai)>> = std::sync::Mutex::new(Vec::new());
    let mut known = KNOWN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, can)) = known.iter().find(|(p, _)| p == horai) {
        return *can;
    }
    let usage = std::process::Command::new(horai)
        .arg("run")
        .stdin(std::process::Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stderr).into_owned())
        .unwrap_or_default();
    let can = Horai { run: usage.contains("run: usage"), sessions: usage.contains(HORAI_SESSION_ENV) };
    known.push((horai.to_path_buf(), can));
    can
}

/// Where cargo's subcommand sits in `argv` (`cargo x` at 1, `cargo +toolchain x` at 2), or `None`
/// when `argv` is not cargo.
fn cargo_at(argv: &[String]) -> Option<usize> {
    let cargo = argv.first().is_some_and(|p| std::path::Path::new(p).file_name().is_some_and(|n| n == "cargo"));
    cargo.then(|| if argv.get(1).is_some_and(|a| a.starts_with('+')) { 2 } else { 1 })
}

/// `cargo nextest run …` or `cargo +toolchain nextest r …`, by argv.
fn is_nextest_run(argv: &[String]) -> bool {
    cargo_at(argv).is_some_and(|at| {
        argv.get(at).is_some_and(|a| a == "nextest") && argv.get(at + 1).is_some_and(|a| a == "run" || a == "r")
    })
}

/// A cargo command that builds into the target: build, check, clippy, test (and short forms).
fn is_cargo_build(argv: &[String]) -> bool {
    cargo_at(argv).is_some_and(|at| {
        argv.get(at).is_some_and(|a| matches!(a.as_str(), "build" | "b" | "check" | "c" | "clippy" | "test" | "t"))
    })
}

#[cfg(test)]
mod horai_session_tests {
    use super::*;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| (*x).to_owned()).collect()
    }

    /// E, L 2026-11-11 (horai's used sets): with sessions, every cargo build of a run is wrapped,
    /// so a prune at the end of nextest never takes what the run's later build, clippy or graph
    /// still need; without them only nextest is, as before, since a horai counting commands would
    /// prune after each one.
    #[test]
    fn every_cargo_build_is_wrapped_only_when_horai_counts_sessions() {
        let old = Horai { run: true, sessions: false };
        let new = Horai { run: true, sessions: true };
        let none = Horai { run: false, sessions: false };
        let nextest = v(&["cargo", "nextest", "run", "--workspace"]);
        let clippy = v(&["cargo", "+nightly", "clippy", "--workspace"]);
        let build = v(&["cargo", "build", "--workspace"]);
        let fmt = v(&["cargo", "fmt", "--all", "--check"]);
        let other = v(&["git", "status"]);
        assert!(wraps(&nextest, old) && wraps(&nextest, new), "nextest, as before");
        assert!(!wraps(&clippy, old) && !wraps(&build, old), "an older horai wraps nothing new");
        assert!(wraps(&clippy, new) && wraps(&build, new), "with sessions, every build");
        assert!(!wraps(&fmt, new), "fmt builds nothing");
        assert!(!wraps(&other, new), "not cargo");
        assert!(!wraps(&nextest, none), "a horai without run wraps nothing");
    }

    /// horai run's typed no-build line: a disk floor or a slot that never came is the host's, so the run
    /// is not-now, never red; budget, another exit, a child's echo before horai's own end, or no line at all is not.
    #[test]
    fn horai_says_no_build_by_kind_and_only_on_its_last_line() {
        let line = |kind: &str| format!("{{\"horai\":\"no-build\",\"kind\":\"{kind}\",\"why\":\"x\"}}\n");
        assert!(host_said_no_build(75, line("disk-floor").as_bytes()), "disk floor");
        assert!(host_said_no_build(75, format!("compiling\n{}\n", line("slot-wait")).as_bytes()), "slot wait, last");
        assert!(!host_said_no_build(75, line("budget").as_bytes()), "budget asks as before");
        assert!(!host_said_no_build(1, line("disk-floor").as_bytes()), "only with exit 75");
        let echoed = format!("{}error: test failed\n", line("disk-floor"));
        assert!(!host_said_no_build(75, echoed.as_bytes()), "an echo before the end is the child's");
        assert!(!host_said_no_build(75, b"exit 75 from the child\n"), "no line");
        assert!(!host_said_no_build(75, br#"{"horai":"other","kind":"disk-floor"}"#), "another line of horai's");
        assert_eq!(no_build_kind(line("slot-wait").as_bytes()).as_deref(), Some("slot-wait"));
    }
}

/// How the command reads back in an error — the argv form joined for legibility (it is a display,
/// not a re-runnable quoting).
/// A spawn that never started, named.
///
/// Every other failure in this function interpolates the command — the wall timeout, the idle
/// kill — and `display_name`'s own doc promises "the full command is still in the error on
/// failure". Spawn was the one path that broke it, and it is the path that needs it most: the OS
/// says "No such file or directory", which sends the reader looking for a missing FILE when what
/// is missing is the program. `check = false` does not soften this — that option forgives a
/// non-zero EXIT, and a process that never started has no exit to forgive — so this string is all
/// the reader gets.
///
/// `NotFound` earns the extra sentence because it is overwhelmingly one thing: the tool is not
/// installed, or not on this PATH. Other kinds (a permission bit, a bad interpreter line) are left
/// to speak for themselves rather than be told they are a PATH problem.
fn spawn_failed(cmd: &CommandSpec, e: &std::io::Error, cwd: Option<&str>) -> mlua::Error {
    // The OS says NotFound for a missing working directory too: name it, not the PATH.
    if let Some(dir) = cwd.filter(|d| !std::path::Path::new(d).is_dir()) {
        return mlua::Error::RuntimeError(format!(
            "shell.run could not start `{cmd}`: its cwd `{dir}` is not a directory (does it exist yet?)"
        ));
    }
    let hint = if e.kind() == std::io::ErrorKind::NotFound { " — is it installed and on PATH?" } else { "" };
    mlua::Error::RuntimeError(format!("shell.run failed to spawn `{cmd}`: {e}{hint}"))
}

impl std::fmt::Display for CommandSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shell(s) => f.write_str(s),
            Self::Argv(argv) => f.write_str(&argv.join(" ")),
        }
    }
}

/// The shell that a *string* command is routed through. Two definitions, one per platform — so each
/// needs its own `cfg`: without one on this arm it is compiled on Windows too, and collides with the
/// Windows arm. (`CommandSpec` above must NOT be gated: it is platform-independent, and gating it was
/// what made Windows fail to compile at all.)
#[cfg(unix)]
fn shell_command(cmd: &str) -> tokio::process::Command {
    let mut c = tokio::process::Command::new("sh");
    c.arg("-c").arg(cmd);
    c
}

#[cfg(windows)]
fn shell_command(cmd: &str) -> tokio::process::Command {
    let mut c = tokio::process::Command::new("cmd");
    c.arg("/C").arg(cmd);
    c
}

fn opt_string(opts: &Option<Table>, key: &str) -> mlua::Result<Option<String>> {
    match opts {
        Some(t) => t.get::<Option<String>>(key),
        None => Ok(None),
    }
}

fn opt_env(opts: &Option<Table>) -> mlua::Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    if let Some(t) = opts {
        if let Some(env) = t.get::<Option<Table>>("env")? {
            for pair in env.pairs::<String, Value>() {
                let (k, v) = pair?;
                let value = env_value(&k, v)?;
                out.push((k, value));
            }
        }
    }
    Ok(out)
}

/// Environment values coerce from the scalars tests naturally hold — ports are numbers, flags are
/// booleans — so suites never write `tostring()` around env wiring.
pub(super) fn env_value(key: &str, v: Value) -> mlua::Result<String> {
    Ok(match v {
        Value::String(s) => s.to_str()?.to_string(),
        Value::Integer(i) => i.to_string(),
        Value::Number(n) => {
            // Render integral floats without a trailing .0 (Lua numbers are f64).
            if n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 {
                format!("{}", n as i64)
            } else {
                n.to_string()
            }
        }
        Value::Boolean(b) => b.to_string(),
        other => {
            return Err(mlua::Error::RuntimeError(format!(
                "env.{key}: expected string/number/boolean, got {}",
                other.type_name()
            )));
        }
    })
}

/// Last `max` bytes of `s`, on a char boundary, prefixed with an ellipsis marker when truncated.
fn tail(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    format!("[... truncated ...]\n{}", &s[start..])
}

#[cfg(test)]
mod horai_tests {
    use super::is_nextest_run;

    fn argv(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn only_a_cargo_nextest_run_is_wrapped_in_horai() {
        assert!(is_nextest_run(&argv("cargo nextest run --workspace --profile prova")));
        assert!(is_nextest_run(&argv("/usr/bin/cargo +nightly nextest r")));
        assert!(!is_nextest_run(&argv("cargo nextest list")));
        assert!(!is_nextest_run(&argv("cargo build")));
        assert!(!is_nextest_run(&argv("cargo llvm-cov nextest run")));
        assert!(!is_nextest_run(&argv("horai run -- cargo nextest run")));
    }
}

#[cfg(test)]
mod double_spawn_tests {
    use super::{CommandSpec, NEXTEST_DOUBLE_SPAWN};

    fn set(argv: &str) -> Option<String> {
        let spec = CommandSpec::Argv(argv.split_whitespace().map(String::from).collect());
        let c = spec.build();
        c.as_std()
            .get_envs()
            .find(|(k, _)| *k == NEXTEST_DOUBLE_SPAWN)
            .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
    }

    /// A `cargo nextest run` is spawned without nextest's double-spawn, so a case it cannot execute is typed
    /// `execution failure` (infra) rather than a plain red of exit 70; no other command is touched.
    #[test]
    fn a_nextest_run_is_spawned_without_double_spawn_and_nothing_else_is() {
        if std::env::var_os(NEXTEST_DOUBLE_SPAWN).is_some() {
            crate::errln!("skipped: this host sets {NEXTEST_DOUBLE_SPAWN}, which wins by design");
            return;
        }
        assert_eq!(set("cargo nextest run --workspace --profile prova").as_deref(), Some("0"));
        assert_eq!(set("cargo +nightly nextest r").as_deref(), Some("0"));
        assert_eq!(set("cargo build --workspace"), None);
        assert_eq!(set("cargo nextest list"), None);
    }
}

#[cfg(test)]
mod named_wait_tests {
    use super::named_wait;

    const LOCK: &str = "    Blocking waiting for file lock on package cache";

    /// The wait is read from the bytes just read and the line they finish: a lock line already said is not
    /// read again from older output, and a line split across two reads is read whole once its end arrives.
    #[test]
    fn a_wait_is_the_newest_marked_line_among_the_bytes_just_read() {
        let first = format!("   Compiling a v0.1.0\n{LOCK}\n");
        assert_eq!(named_wait(first.as_bytes(), first.len()).as_deref(), Some(LOCK.trim()));
        let more = format!("{first}   Compiling b v0.1.0\n");
        assert_eq!(named_wait(more.as_bytes(), more.len() - first.len()), None, "an old wait is not read again");
        let (head, tail) = LOCK.split_at(12);
        let split = format!("{head}{tail}\n");
        assert_eq!(
            named_wait(split.as_bytes(), tail.len() + 1).as_deref(),
            Some(LOCK.trim()),
            "a line split across reads"
        );
        assert_eq!(named_wait(b"warning: unused\n", 16), None, "an unmarked line is no wait");
    }
}
