use super::*;

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("prova-cargo-deps-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// A package `root` with a crate `k` (build script and all), and a build dir outside it holding
/// what cargo would have written: a dep-info file and the script's `output`.
fn fixture(tag: &str, script_output: &str) -> (PathBuf, Metadata) {
    let base = tmp(tag);
    let root = base.join("pkg");
    let build = base.join("build");
    write(&root.join("crates/k/src/lib.rs"), "mod a;\n");
    write(&root.join("crates/k/src/a.rs"), "pub const X: &str = include_str!(\"../../../proto/x.proto\");\n");
    write(&root.join("proto/x.proto"), "message X {}\n");
    write(&root.join("docs/readme.md"), "prose\n");
    write(
        &build.join("debug/deps/k-0123456789abcdef.d"),
        &format!(
            "{b}/debug/deps/libk.rlib: crates/k/src/lib.rs crates/k/src/a.rs proto/x.proto {reg}/serde/lib.rs\n",
            b = build.display(),
            reg = "/Users/x/.cargo/registry/src"
        ),
    );
    let run = build.join("debug/build/k-fedcba9876543210");
    write(&run.join("output"), script_output);
    write(&run.join("root-output"), &run.join("out").display().to_string());
    let meta = Metadata {
        build_dir: build,
        packages: vec![Package { name: "k".into(), dir: root.join("crates/k") }],
        pinned: vec![PathBuf::from("/Users/x/.cargo/registry")],
    };
    (root, meta)
}

/// A run that began after the fixture was written: every file's time is judged against its record.
fn later() -> std::time::SystemTime {
    std::time::SystemTime::now() + std::time::Duration::from_secs(3600)
}

fn no_env(_: &str) -> Option<String> {
    None
}

fn digest(root: &Path, e: &Expanded, env: &dyn Fn(&str) -> Option<String>) -> String {
    crate::reuse::reads_digest(&e.paths, &e.env, root, env)
}

#[test]
fn dep_info_lines_split_on_unescaped_spaces() {
    let text = "out/libk.rlib: src/lib.rs src/my\\ file.rs\n\nsrc/lib.rs:\n";
    assert_eq!(parse_dep_info(text), vec!["src/lib.rs", "src/my file.rs"], "an empty target line names nothing");
}

#[test]
fn a_build_scripts_output_says_its_reads_in_either_spelling() {
    let d = parse_build_output(
        "cargo:rerun-if-changed=../../library\ncargo::rerun-if-env-changed=PROVA_RELEASE\ncargo:rustc-env=X=1\n",
    );
    assert_eq!(d.changed, vec!["../../library"]);
    assert_eq!(d.env, vec!["PROVA_RELEASE"]);
}

/// The expansion names what rustc read under the package (sources and an include_str!'d proto), the
/// script's declared reads resolved against its own package, and the env it reads; never a registry
/// source or a doc nobody read.
#[test]
fn the_expansion_is_what_cargo_read_under_the_root() {
    let (root, meta) = fixture("expand", "cargo:rerun-if-changed=../../proto\ncargo:rerun-if-env-changed=PROTOC\n");
    let e = expand(&root, &meta, later()).unwrap();
    assert_eq!(e.paths, vec!["crates/k/src/a.rs", "crates/k/src/lib.rs", "proto", "proto/x.proto"]);
    assert!(e.env.contains(&"PROTOC".to_string()) && e.env.contains(&"RUSTFLAGS".to_string()), "{:?}", e.env);
    assert!(!e.paths.iter().any(|p| p.contains("docs") || p.contains("registry")));
}

/// A script that names no reads reruns on any change to its package, so its package is the input,
/// and the digest moves on an edit to any file under it (L m/60180 must 1, read by the digest, not
/// only the list).
#[test]
fn a_script_naming_nothing_makes_its_package_the_input() {
    let (root, meta) = fixture("silent", "cargo:rustc-env=X=1\n");
    let e = expand(&root, &meta, later()).unwrap();
    assert!(e.paths.contains(&"crates/k".to_string()), "{:?}", e.paths);
    let before = digest(&root, &e, &no_env);
    write(&root.join("crates/k/src/deep/new.rs"), "// a file the package now holds\n");
    assert_ne!(digest(&root, &e, &no_env), before, "a file under the package moves the digest");
}

/// The root package's own dir is said as "**": "." reaches no file, so it would key nothing.
#[test]
fn a_root_package_naming_nothing_keys_every_file_under_the_root() {
    let (root, mut meta) = fixture("rootpkg", "cargo:rustc-env=X=1\n");
    meta.packages[0].dir = root.clone();
    let run = meta.build_dir.join("debug/build/k-fedcba9876543210");
    assert!(run.join("output").exists());
    let e = expand(&root, &meta, later()).unwrap();
    assert!(e.paths.contains(&"**".to_string()), "{:?}", e.paths);
    let before = digest(&root, &e, &no_env);
    write(&root.join("docs/readme.md"), "prose, edited\n");
    assert_ne!(digest(&root, &e, &no_env), before);
}

/// A variable's value is digested, `<unset>` when unset, so setting it later moves the digest.
#[test]
fn a_declared_variable_moves_the_digest_when_it_is_set() {
    let (root, meta) = fixture("unset", "cargo:rerun-if-changed=build.rs\ncargo:rerun-if-env-changed=PROTOC\n");
    let e = expand(&root, &meta, later()).unwrap();
    let set = |v: &str| (v == "PROTOC").then(|| "/usr/bin/protoc".to_string());
    assert_ne!(digest(&root, &e, &no_env), digest(&root, &e, &set));
}

/// Cargo's config changes what it builds without any package file changing: a config appearing in
/// the package moves the digest. Absent everywhere, two roots agree.
#[test]
fn a_cargo_config_appearing_moves_the_config_digest() {
    let (root, _) = fixture("config", "");
    let before = config_digest(&root);
    write(&root.join(".cargo/config.toml"), "[build]\nrustflags = [\"-Cdebug-assertions\"]\n");
    assert_ne!(config_digest(&root), before);
}

/// A build dir with no dep-info has nothing to read: refused, never an empty read set.
#[test]
fn no_dep_info_yet_is_refused_by_name() {
    let base = tmp("fresh");
    let meta = Metadata { build_dir: base.join("build"), packages: vec![], pinned: vec![] };
    let why = expand(&base.join("pkg"), &meta, later()).unwrap_err();
    assert!(why.contains("no dep-info"), "{why}");
}

#[test]
fn metadata_prefers_the_build_directory() {
    let m = parse_metadata(
        r#"{"target_directory":"/t","build_directory":"/b","packages":[{"name":"k","manifest_path":"/r/crates/k/Cargo.toml"}]}"#,
    )
    .unwrap();
    assert_eq!(m.build_dir, PathBuf::from("/b"));
    assert_eq!(m.packages[0].dir, PathBuf::from("/r/crates/k"));
    assert_eq!(parse_metadata(r#"{"target_directory":"/t","packages":[]}"#).unwrap().build_dir, PathBuf::from("/t"));
    assert!(parse_metadata("not json").is_err());
}

/// A path dependency in a sibling checkout is read outside the root, and no lock pins it, so it
/// joins the key by its absolute path. A registry source (pinned) and the build dir's OUT_DIR
/// (derived) stay out (D m/60136).
#[test]
fn an_outside_read_no_lock_pins_joins_the_key_by_its_absolute_path() {
    let (root, meta) = fixture("outside", "cargo:rerun-if-changed=build.rs\n");
    let base = root.parent().unwrap().to_path_buf();
    let sibling = base.join("sibling/src/lib.rs");
    write(&sibling, "pub fn s() {}\n");
    let out_dir = meta.build_dir.join("debug/build/k-fedcba9876543210/out/gen.rs");
    write(
        &meta.build_dir.join("debug/deps/k-sibling.d"),
        &format!("x.rlib: {} {} /Users/x/.cargo/registry/src/serde/lib.rs\n", sibling.display(), out_dir.display()),
    );
    let e = expand(&root, &meta, later()).unwrap();
    assert!(e.paths.contains(&sibling.display().to_string()), "{:?}", e.paths);
    assert!(!e.paths.iter().any(|p| p.contains("registry") || p.contains("/out/")), "{:?}", e.paths);
}

/// The newer build-dir layout keeps a unit's dep-info in `build/<pkg>/<hash>/out/` and a script's
/// report in `build/<pkg>/<hash>/run/stdout` beside `root-output`. Both are read as the classic ones
/// are (cargo 1.94's layout, seen on 12-01).
#[test]
fn the_newer_build_dir_layout_is_read_too() {
    let base = tmp("newer");
    let root = base.join("pkg");
    let build = base.join("build");
    write(&root.join("crates/k/src/lib.rs"), "pub const X: &str = include_str!(\"../../../proto/x.proto\");\n");
    write(&root.join("proto/x.proto"), "message X {}\n");
    write(
        &build.join("debug/build/k/0123456789abcdef/out/k-0123456789abcdef.d"),
        &format!("{b}/out/k: crates/k/src/lib.rs proto/x.proto\n", b = build.display()),
    );
    let run = build.join("debug/build/k/fedcba9876543210/run");
    write(&run.join("stdout"), "cargo:rerun-if-changed=../../proto\ncargo:rerun-if-env-changed=PROTOC\n");
    write(&run.join("root-output"), "/somewhere/out");
    let meta = Metadata {
        build_dir: build,
        packages: vec![Package { name: "k".into(), dir: root.join("crates/k") }],
        pinned: vec![],
    };
    let e = expand(&root, &meta, later()).unwrap();
    assert_eq!(e.paths, vec!["crates/k/src/lib.rs", "proto", "proto/x.proto"], "{:?}", e.paths);
    assert!(e.env.contains(&"PROTOC".to_string()), "{:?}", e.env);
}

/// Set `p`'s mtime `secs` from now (negative: in the past).
fn touch(p: &Path, secs: i64) {
    let now = std::time::SystemTime::now();
    let d = std::time::Duration::from_secs(secs.unsigned_abs());
    let at = if secs >= 0 { now + d } else { now - d };
    std::fs::File::options().write(true).open(p).unwrap().set_modified(at).unwrap();
}

/// ergon:E/dep-info-leafs-own-build-dir (L m/60705): a build dir shared with another checkout, or
/// left by an older build, holds units this tree's cargo would rebuild. Their dep-info names another
/// tree's read set (relative paths resolve against ours), so it isn't ours: a unit naming a file this
/// tree lacks, or one newer than the unit's own dep-info, is left out, by cargo's own freshness rule.
#[test]
fn a_unit_cargo_would_rebuild_here_is_not_this_trees() {
    let (root, meta) = fixture("stale", "cargo:rerun-if-changed=../../proto\n");
    let deps = meta.build_dir.join("debug/deps");
    // Another checkout's unit: it read a file this tree doesn't have.
    write(&deps.join("k-1111111111111111.d"), "x.rlib: crates/k/src/lib.rs crates/k/src/gone.rs\n");
    // An older build's unit: a file it read has changed since, so cargo would rebuild it.
    write(&deps.join("k-2222222222222222.d"), "x.rlib: crates/k/src/lib.rs docs/readme.md\n");
    touch(&deps.join("k-2222222222222222.d"), -60);
    // A script report from an older run, declaring a file changed since.
    let old_run = meta.build_dir.join("debug/build/k-3333333333333333");
    write(&old_run.join("output"), "cargo:rerun-if-changed=../../docs/readme.md\ncargo:rerun-if-env-changed=OLD_VAR\n");
    write(&old_run.join("root-output"), "/somewhere/out");
    touch(&old_run.join("output"), -60);
    let e = expand(&root, &meta, later()).unwrap();
    assert_eq!(e.paths, vec!["crates/k/src/a.rs", "crates/k/src/lib.rs", "proto", "proto/x.proto"], "{:?}", e.paths);
    assert!(!e.env.contains(&"OLD_VAR".to_string()), "a stale report's variables aren't ours: {:?}", e.env);
}

/// When every unit in the dir would rebuild here (a leaf that built in another dir, over a dir an
/// older build left), nothing is this tree's: refused by name, never filed as an older read set.
#[test]
fn a_dir_holding_only_units_that_would_rebuild_is_refused() {
    let (root, meta) = fixture("all-stale", "cargo:rerun-if-changed=../../proto\n");
    touch(&meta.build_dir.join("debug/deps/k-0123456789abcdef.d"), -60);
    let why = expand(&root, &meta, later()).unwrap_err();
    assert!(why.contains("would rebuild") && why.contains("1 unit"), "{why}");
}

/// A warm dir where the leaf's cargo built nothing (every unit fresh) still files: freshness is
/// read against the tree, never against when this run started.
#[test]
fn a_warm_dir_with_every_unit_fresh_still_files() {
    let (root, meta) = fixture("warm", "cargo:rerun-if-changed=../../proto\n");
    for f in ["crates/k/src/lib.rs", "crates/k/src/a.rs", "proto/x.proto"] {
        touch(&root.join(f), -3600);
    }
    touch(&meta.build_dir.join("debug/deps/k-0123456789abcdef.d"), -1800);
    let e = expand(&root, &meta, later()).unwrap();
    assert_eq!(e.paths, vec!["crates/k/src/a.rs", "crates/k/src/lib.rs", "proto", "proto/x.proto"], "{:?}", e.paths);
}

/// A unit this run used, whose source another leaf touched after the run began, is still this run's:
/// its time says nothing against it, so it stays (a dropped unit would key less than the leaf read).
#[test]
fn a_file_touched_after_the_run_began_keeps_its_unit() {
    let (root, meta) = fixture("touched", "cargo:rerun-if-changed=../../proto\n");
    touch(&meta.build_dir.join("debug/deps/k-0123456789abcdef.d"), -60);
    let began = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
    let e = expand(&root, &meta, began).unwrap();
    assert!(e.paths.contains(&"crates/k/src/a.rs".to_string()), "{:?}", e.paths);
}

/// ergon:E/dep-info-leafs-own-build-dir: a command that builds in its own dir is seen where prova
/// launches it, by env overlay, flag, config or a shell assignment; one in prova's own dir, or no
/// dir at all, is not.
#[test]
fn a_command_naming_its_own_build_dir_is_seen() {
    let own = |k: &str| (k == "CARGO_TARGET_DIR").then(|| "/b/target".to_string());
    let w = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    let env = |k: &str, v: &str| vec![(k.to_string(), v.to_string())];
    assert_eq!(elsewhere(&w("cargo build"), &[], None, (None, Path::new("/")), &own), None);
    assert_eq!(
        elsewhere(&w("cargo build"), &env("CARGO_TARGET_DIR", "/b/target"), None, (None, Path::new("/")), &own),
        None,
        "prova's own dir"
    );
    assert_eq!(elsewhere(&w("cargo build"), &env("RUSTFLAGS", "-Dwarnings"), None, (None, Path::new("/")), &own), None);
    for (words, e) in [
        ("cargo build", env("CARGO_TARGET_DIR", "/elsewhere")),
        ("cargo build", env("CARGO_BUILD_BUILD_DIR", "/elsewhere")),
        ("cargo build --target-dir /elsewhere", vec![]),
        ("cargo build --target-dir=/elsewhere", vec![]),
        ("cargo --config build.build-dir=\"/x\" build", vec![]),
        ("CARGO_TARGET_DIR=/x cargo build", vec![]),
    ] {
        assert!(elsewhere(&w(words), &e, None, (None, Path::new("/")), &own).is_some(), "{words} {e:?}");
    }
}

/// D m/61396: cargo built in another workspace uses that workspace's dir, the same hole by another door: a cwd
/// outside the package, a --manifest-path outside it, or a `cd` out of it in a shell string. Cargo commands only, so a
/// `cd` into a tempdir for anything else costs nothing; inside the package, all three stay quiet.
#[test]
fn a_cargo_command_in_another_workspace_is_seen() {
    let own = |_: &str| None;
    let w = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    let at = (Some(Path::new("/r/pkg")), Path::new("/r/pkg"));
    let judge = |words: &str, cwd: Option<&str>| elsewhere(&w(words), &[], cwd, at, &own);
    assert!(judge("cargo build", Some("/r/other")).is_some(), "a cwd outside");
    assert!(judge("cargo build", Some("../other")).is_some(), "a relative cwd outside");
    assert!(judge("cargo build --manifest-path /r/other/Cargo.toml", None).is_some(), "a manifest outside");
    assert!(judge("cargo build --manifest-path=../other/Cargo.toml", None).is_some(), "a manifest outside, = form");
    assert!(judge("cd /r/other && cargo build", None).is_some(), "a cd out of the package");
    assert!(judge("cd $HOME/x && cargo build", None).is_some(), "a cd that doesn't read as inside");
    assert_eq!(judge("cargo build", Some("crates/k")), None, "a cwd inside");
    assert_eq!(judge("cd crates/k && cargo build", None), None, "a cd inside");
    assert_eq!(judge("cargo build --manifest-path crates/k/Cargo.toml", None), None, "a manifest inside");
    assert_eq!(judge("cd /tmp && ls", None), None, "no cargo, no judgment");
    assert_eq!(elsewhere(&w("cargo build"), &[], Some("/elsewhere"), (None, Path::new("/")), &own), None, "no root");
}

/// L m/61395, D m/61396: a process may serve many runs, even at once (prova's MCP face). Each run's reason is its own
/// Lua state's: one run's command naming its own dir never reaches another run's filing.
#[test]
fn each_run_watches_its_own_commands() {
    let (one, two) = (mlua::Lua::new(), mlua::Lua::new());
    watch(&one, Some(Path::new("/r/pkg")));
    watch(&two, Some(Path::new("/r/pkg")));
    let elsewhere: Vec<String> = ["cargo", "build", "--target-dir", "/elsewhere"].map(String::from).into();
    let plain: Vec<String> = ["cargo", "build"].map(String::from).into();
    let path = cargo_on_path("each-run");
    note(&one, &Launched::Argv(&elsewhere), &path, None);
    note(&two, &Launched::Argv(&plain), &path, None);
    assert!(watched(&one).is_some(), "the first run saw it");
    assert_eq!(watched(&two), None, "the second run is its own");
    assert_eq!(watched(&mlua::Lua::new()), None, "a state not watched says nothing");
}

/// An env overlay whose PATH holds an executable `cargo`: the spawn resolves argv0 through the command's own PATH.
fn cargo_on_path(tag: &str) -> Vec<(String, String)> {
    let bin = tmp(tag);
    write(&bin.join("cargo"), "#!/bin/sh\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(bin.join("cargo"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    vec![("PATH".to_string(), bin.display().to_string())]
}

/// What a resolver on a PATH holding `cargo`, `sh`, `bash`, `make`, `env` and `git` would answer.
fn on_path(p: &str) -> Option<PathBuf> {
    if p.contains('/') {
        return Some(PathBuf::from(p));
    }
    ["cargo", "sh", "bash", "make", "env", "git"].contains(&p).then(|| Path::new("/usr/bin").join(p))
}

fn argv(s: &str) -> Vec<String> {
    s.split_whitespace().map(str::to_owned).collect()
}

/// E m/62443, L m/62447, D m/62449: an allow-list. Reviewers found seven ways a command runs cargo in another
/// workspace that no word-parse reads; each is a command prova can't read, refused by name, so the run files nothing.
#[test]
fn a_command_prova_cannot_read_is_refused_by_name() {
    let shell = |s: &str| unreadable(&Launched::Shell(s), &on_path);
    let run = |s: &str| unreadable(&Launched::Argv(&argv(s)), &on_path);
    for s in [
        "cd ../other && cargo build",
        "../other&&cargo build",
        "(cd ../other && cargo build)",
        "pushd ../other && cargo build",
        "cargo build",
    ] {
        let why = shell(s).unwrap_or_else(|| panic!("a shell string files nothing: {s}"));
        assert!(why.starts_with("a command prova can't read ran: `") && why.ends_with("(a shell string)"), "{why}");
    }
    let mut sh_c = argv("sh -c");
    sh_c.push("cd ../other && cargo build".into());
    assert_eq!(
        unreadable(&Launched::Argv(&sh_c), &on_path).as_deref(),
        Some("a command prova can't read ran: `sh -c cd ../other && cargo build`")
    );
    for s in ["./build.sh", "make", "env -C ../other cargo build", "git status", "bash x.sh"] {
        assert_eq!(run(s), Some(format!("a command prova can't read ran: `{s}`")), "{s}");
    }
    assert_eq!(run("cargo run --bin x").as_deref(), Some("`cargo run` runs arbitrary code: `cargo run --bin x`"));
    assert_eq!(
        run("cargo xtask install").as_deref(),
        Some("`cargo xtask` is an alias or external subcommand: `cargo xtask install`")
    );
    assert_eq!(
        run("cargo +nightly xtask").as_deref(),
        Some("`cargo xtask` is an alias or external subcommand: `cargo +nightly xtask`")
    );
    assert_eq!(
        run("cargo nextest list").as_deref(),
        Some("`cargo nextest` is an alias or external subcommand: `cargo nextest list`")
    );
    assert!(run("cargo -C ../other build").is_some_and(|w| w.contains("`-C` before its subcommand")));
    assert!(run("cargo").is_some(), "no subcommand");
    assert!(run("nope build").is_some_and(|w| w.ends_with("(`nope` isn't on PATH)")));
}

/// The allowed verbs, as argv cargo, still file; `cargo +toolchain` is cargo with its verb after the toolchain; the
/// program is judged by the file name of the path the spawn would run, not by its spelling.
#[test]
fn an_argv_cargo_build_verb_is_read() {
    let run = |s: &str| unreadable(&Launched::Argv(&argv(s)), &on_path);
    for s in [
        "cargo build --offline -q",
        "cargo check",
        "cargo clippy -- -D warnings",
        "cargo test --offline",
        "cargo doc",
        "cargo fmt --check",
        "cargo bench",
        "cargo nextest run --profile ci",
        "cargo +nightly clippy",
        "/home/u/.cargo/bin/cargo build",
    ] {
        assert_eq!(run(s), None, "{s}");
    }
    let to = |p: &'static str| move |_: &str| Some(PathBuf::from(p));
    assert_eq!(unreadable(&Launched::Argv(&argv("cargo build")), &to("/opt/rust/bin/cargo")), None);
    assert!(
        unreadable(&Launched::Argv(&argv("cargo build")), &to("/opt/shims/wrapper")).is_some(),
        "resolved, not spelled"
    );
    let long = format!("cargo xtask {}", "x".repeat(80));
    assert!(run(&long).is_some_and(|w| w.ends_with("…`")), "a long command is cut");
}

/// The run says its refusal once, naming the first command it couldn't read; an allowed command that builds elsewhere
/// is still judged by [`elsewhere`].
#[test]
fn the_first_unreadable_command_is_the_runs_reason() {
    let path = cargo_on_path("first-unreadable");
    let lua = mlua::Lua::new();
    watch(&lua, Some(Path::new("/r/pkg")));
    let build = argv("cargo build");
    note(&lua, &Launched::Argv(&build), &path, None);
    assert_eq!(watched(&lua), None, "an argv cargo build in the package files");
    note(&lua, &Launched::Shell("make all"), &path, None);
    let xtask = argv("cargo xtask");
    note(&lua, &Launched::Argv(&xtask), &path, None);
    assert_eq!(watched(&lua).as_deref(), Some("a command prova can't read ran: `make all` (a shell string)"));

    let lua = mlua::Lua::new();
    watch(&lua, Some(Path::new("/r/pkg")));
    note(&lua, &Launched::Argv(&build), &path, Some("/r/other"));
    assert!(watched(&lua).is_some_and(|w| w.contains("outside the package")), "elsewhere still judges an allowed verb");
}
