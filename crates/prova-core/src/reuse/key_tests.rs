use std::path::{Path, PathBuf};

use super::*;

fn host() -> HostFacts {
    HostFacts {
        toolchain: "rustc 1.92.0\nhost: aarch64-apple-darwin".into(),
        xcode: "/Applications/Xcode.app/Contents/Developer\nabc".into(),
        nix: "/nix/store/a-darwin-system\n/nix/store/b-profile".into(),
        cargo_env: String::new(),
    }
}

/// One part, by name, and the edit that moves it.
type Move<T> = (&'static str, fn(&mut T));

fn base(h: &HostFacts) -> Key<'_> {
    Key {
        version: "v",
        leaf: "a.prova.lua::leaf",
        file: "proofs/a.prova.lua",
        definition: "def",
        inputs: "in",
        tools: "no-tools",
        env: "no-env",
        host: h,
        packages: "pkgs",
        prova: "0.30.39",
    }
}

/// Each part of the key, moved alone, is another key: none is dropped from the digest.
#[test]
fn every_part_moves_the_key() {
    let h = host();
    let edits: [Move<Key<'_>>; 9] = [
        ("version", |k| k.version = "v2"),
        ("leaf", |k| k.leaf = "a.prova.lua::other"),
        ("file", |k| k.file = "proofs/b.prova.lua"),
        ("definition", |k| k.definition = "def2"),
        ("inputs", |k| k.inputs = "in2"),
        ("tools", |k| k.tools = "tools2"),
        ("env", |k| k.env = "env2"),
        ("packages", |k| k.packages = "pkgs2"),
        ("prova", |k| k.prova = "0.30.40"),
    ];
    let before = base(&h).digest();
    for (part, edit) in edits {
        let mut k = base(&h);
        edit(&mut k);
        assert_ne!(before, k.digest(), "{part} moves the key");
    }
}

/// The host's parts move the key one by one: the toolchain, the Xcode, the Nix profile, cargo's env.
#[test]
fn every_host_part_moves_the_key() {
    let facts = host();
    let key = |h: &HostFacts| base(h).digest();
    let before = key(&facts);
    let edits: [Move<HostFacts>; 4] = [
        ("toolchain", |h| h.toolchain = "rustc 1.93.0\nhost: aarch64-apple-darwin".into()),
        ("xcode", |h| h.xcode = "/Applications/Xcode-26.app/Contents/Developer\ndef".into()),
        ("nix", |h| h.nix = "/nix/store/c-darwin-system\n/nix/store/b-profile".into()),
        ("cargo_env", |h| h.cargo_env = "CARGO_PROFILE_DEV_OPT_LEVEL=1".into()),
    ];
    for (part, edit) in edits {
        let mut h = facts.clone();
        edit(&mut h);
        assert_ne!(before, key(&h), "{part} moves the key");
    }
    assert_eq!(before, key(&facts.clone()), "and the same parts are the same key");
}

/// What cargo reads that changes a build is kept; where it puts the build, and how many jobs, are not.
#[test]
fn cargo_env_keeps_what_changes_a_build() {
    let vars = |extra: &[(&str, &str)]| -> Vec<(String, String)> {
        let mut v = vec![("PATH".to_string(), "/bin".to_string()), ("HOME".to_string(), "/h".to_string())];
        v.extend(extra.iter().map(|(n, x)| ((*n).to_string(), (*x).to_string())));
        v
    };
    assert_eq!(cargo_env(vars(&[])), "", "nothing of cargo's set");
    assert_eq!(
        cargo_env(vars(&[
            ("RUSTFLAGS", "-Dwarnings"),
            ("CARGO_PROFILE_RELEASE_LTO", "true"),
            ("CARGO_BUILD_TARGET", "x86_64-apple-darwin"),
            ("CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER", "cc"),
            ("RUSTC", "/opt/rustc"),
        ])),
        "CARGO_BUILD_TARGET=x86_64-apple-darwin\nCARGO_PROFILE_RELEASE_LTO=true\n\
         CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER=cc\nRUSTC=/opt/rustc\nRUSTFLAGS=-Dwarnings"
    );
    assert_eq!(
        cargo_env(vars(&[
            ("CARGO_TARGET_DIR", "/a"),
            ("CARGO_BUILD_TARGET_DIR", "/b"),
            ("CARGO_BUILD_BUILD_DIR", "/c"),
            ("CARGO_BUILD_JOBS", "4"),
        ])),
        "",
        "a checkout's target dir and a slot's jobs are no part of the key"
    );
}

/// What a build script's C toolchain reads changes what it builds (H m/0000000000121806 c-side-env): the
/// compilers, their flags, the SDK and deployment target, and the cc crate's target and host forms of each.
#[test]
fn cargo_env_keeps_the_c_toolchains_variables() {
    let given: Vec<(String, String)> = [
        ("CC", "clang"),
        ("CFLAGS", "-O3"),
        ("CXX", "clang++"),
        ("LDFLAGS", "-L/x"),
        ("SDKROOT", "/sdk"),
        ("MACOSX_DEPLOYMENT_TARGET", "14.0"),
        ("DEVELOPER_DIR", "/Xcode.app"),
        ("RUSTC_BOOTSTRAP", "1"),
        ("CC_aarch64-apple-darwin", "cc2"),
        ("CFLAGS_aarch64_apple_darwin", "-g"),
        ("TARGET_CC", "cc3"),
        ("HOST_CFLAGS", "-O1"),
        ("PATH", "/bin"),
        ("CCACHE_DIR", "/c"),
        ("RUSTC_WRAPPER", "sccache"),
    ]
    .iter()
    .map(|(n, v)| ((*n).to_string(), (*v).to_string()))
    .collect();
    assert_eq!(
        cargo_env(given),
        "CC=clang\nCC_aarch64-apple-darwin=cc2\nCFLAGS=-O3\nCFLAGS_aarch64_apple_darwin=-g\nCXX=clang++\n\
         DEVELOPER_DIR=/Xcode.app\nHOST_CFLAGS=-O1\nLDFLAGS=-L/x\nMACOSX_DEPLOYMENT_TARGET=14.0\nRUSTC_BOOTSTRAP=1\n\
         SDKROOT=/sdk\nTARGET_CC=cc3",
        "a wrapper, a cache and PATH change no bytes, and stay out"
    );
}

/// A named variable keys on its value, an unset one on its absence, and a leaf naming none keys as before.
#[test]
fn env_entries_key_on_their_values() {
    let inputs = vec!["src/**".to_string(), "env:B".to_string(), "env:A".to_string()];
    let set = |a: &'static str| move |n: &str| (n == "A").then(|| a.to_string());
    assert_eq!(env_digest(&["src/**".to_string()], &|_| None), "no-env");
    assert_ne!(env_digest(&inputs, &set("1")), env_digest(&inputs, &set("2")), "a value moves it");
    assert_ne!(env_digest(&inputs, &set("1")), env_digest(&inputs, &|_| None), "unset is its own value");
    let reordered = vec!["env:A".to_string(), "env:B".to_string(), "env:A".to_string()];
    assert_eq!(env_digest(&inputs, &set("1")), env_digest(&reordered, &set("1")), "order and repeats are one set");
}

#[test]
fn env_names_are_variable_names() {
    for ok in ["RUSTFLAGS", "_X", "a1_B"] {
        assert!(is_env_name(ok), "{ok}");
    }
    for bad in ["", "1A", "A-B", "A B", "A=B"] {
        assert!(!is_env_name(bad), "{bad:?}");
    }
}

struct Fake {
    rustc: Option<ToolAnswer>,
    links: Vec<(PathBuf, PathBuf)>,
    files: Vec<(PathBuf, Vec<u8>)>,
    env: Vec<(&'static str, &'static str)>,
}

impl Fake {
    fn gather(&self) -> Result<HostFacts, String> {
        let env = |n: &str| self.env.iter().find(|(k, _)| *k == n).map(|(_, v)| (*v).to_string());
        let vars = || self.env.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect();
        let ask = |_: &str| self.rustc.clone().unwrap_or_else(|| Err("not asked".into()));
        let found = |p: &str| p == "rustc" && self.rustc.is_some();
        let resolve = |p: &Path| self.links.iter().find(|(l, _)| l == p).map(|(_, t)| t.clone());
        let read = |p: &Path| self.files.iter().find(|(f, _)| f == p).map(|(_, b)| b.clone());
        HostFacts::gather(&HostReads {
            env: &env,
            vars: &vars,
            ask: &ask,
            found: &found,
            resolve: &resolve,
            read: &read,
        })
    }
}

/// A host with nothing installed answers `absent` for each part, and still keys.
#[test]
fn a_bare_host_answers_absent() {
    let f = Fake { rustc: None, links: vec![], files: vec![], env: vec![] };
    let h = f.gather().unwrap();
    assert_eq!(h.toolchain, "absent");
    assert_eq!(h.xcode, "absent");
    assert_eq!(h.nix, "absent\nabsent");
}

/// A compiler that is there and doesn't answer leaves every leaf unkeyed: no verdict carried on it.
#[test]
fn a_compiler_that_does_not_answer_keys_nothing() {
    let f = Fake { rustc: Some(Err("did not answer within 30s".into())), links: vec![], files: vec![], env: vec![] };
    assert!(f.gather().unwrap_err().contains("did not answer"));
}

/// The parts read from the host are what it holds: the compiler's answer, the Xcode the link selects
/// and its version's bytes, the profiles' store paths.
#[test]
fn the_host_parts_are_read_from_what_the_host_holds() {
    let dev = PathBuf::from("/Applications/Xcode.app/Contents/Developer");
    let f = |plist: &[u8]| Fake {
        rustc: Some(Ok("rustc 1.92.0".into())),
        links: vec![
            (PathBuf::from("/var/db/xcode_select_link"), dev.clone()),
            (PathBuf::from("/run/current-system"), PathBuf::from("/nix/store/s")),
            (PathBuf::from("/h/.nix-profile"), PathBuf::from("/nix/store/u")),
        ],
        files: vec![(PathBuf::from("/Applications/Xcode.app/Contents/version.plist"), plist.to_vec())],
        env: vec![("HOME", "/h"), ("RUSTFLAGS", "-Dwarnings")],
    };
    let h = f(b"26.1").gather().unwrap();
    assert_eq!(h.toolchain, "rustc 1.92.0");
    assert!(h.xcode.starts_with("/Applications/Xcode.app/Contents/Developer\n"), "{}", h.xcode);
    assert_eq!(h.nix, "/nix/store/s\n/nix/store/u");
    assert_eq!(h.cargo_env, "RUSTFLAGS=-Dwarnings");
    assert_ne!(h.xcode, f(b"26.2").gather().unwrap().xcode, "an Xcode updated in place is another key");
}

/// A package whose content moves is another key, wherever it is kept.
#[test]
fn a_package_that_moves_is_another_key() {
    let dir = std::env::temp_dir().join(format!("prova-key-packages-{}", std::process::id()));
    let a = dir.join("a");
    let b = dir.join("b");
    for d in [&a, &b] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("init.lua"), "return 1").unwrap();
    }
    let pkg = |p: &Path| vec![("standards".to_string(), p.to_path_buf(), true)];
    assert_eq!(packages_digest(&pkg(&a)), packages_digest(&pkg(&b)), "the same bytes kept in two places agree");
    std::fs::write(b.join("init.lua"), "return 2").unwrap();
    assert_ne!(packages_digest(&pkg(&a)), packages_digest(&pkg(&b)), "a changed rule is another key");
    let _ = std::fs::remove_dir_all(&dir);
}
