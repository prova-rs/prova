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
    let e = expand(&root, &meta).unwrap();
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
    let e = expand(&root, &meta).unwrap();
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
    let e = expand(&root, &meta).unwrap();
    assert!(e.paths.contains(&"**".to_string()), "{:?}", e.paths);
    let before = digest(&root, &e, &no_env);
    write(&root.join("docs/readme.md"), "prose, edited\n");
    assert_ne!(digest(&root, &e, &no_env), before);
}

/// A variable's value is digested, `<unset>` when unset, so setting it later moves the digest.
#[test]
fn a_declared_variable_moves_the_digest_when_it_is_set() {
    let (root, meta) = fixture("unset", "cargo:rerun-if-changed=build.rs\ncargo:rerun-if-env-changed=PROTOC\n");
    let e = expand(&root, &meta).unwrap();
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
    let why = expand(&base.join("pkg"), &meta).unwrap_err();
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
    let e = expand(&root, &meta).unwrap();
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
    let e = expand(&root, &meta).unwrap();
    assert_eq!(e.paths, vec!["crates/k/src/lib.rs", "proto", "proto/x.proto"], "{:?}", e.paths);
    assert!(e.env.contains(&"PROTOC".to_string()), "{:?}", e.env);
}
