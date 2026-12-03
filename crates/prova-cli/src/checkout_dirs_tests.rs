use super::*;

fn p(s: &str) -> PathBuf {
    PathBuf::from(s)
}

/// No space dir in these rows is a checkout.
fn no_checkout(_: &Path) -> bool {
    false
}

/// Every checkout named in these rows stands.
fn all_stand(_: &Path) -> bool {
    true
}

/// The home's warm space, as `horai home` exports it to the session launched there, in the space root
/// `/Volumes/AIML/build` (holding `warm/`, `unregistered/`, `release/` …).
const SPACE_TARGET: &str = "/Volumes/AIML/build/warm/home-substrate--C/target";
const SPACE_BUILD: &str = "/Volumes/AIML/build/warm/home-substrate--C/build";
/// That root's catch-all class, where a replacement lands.
const UNREGISTERED_DIR: &str = "/Volumes/AIML/build/unregistered";

/// The one dir in these rows holding `unregistered/`: the space root.
fn in_root(d: &Path) -> bool {
    d == Path::new("/Volumes/AIML/build")
}

/// Row (a), C's report: a worktree nested inside the home inherited the home's pair and built on it. Seen from the
/// worktree the pair is the home's (claimed by the home, or unclaimed and presumed the enclosing checkout's), so both
/// are replaced by the worktree's own, and the home keeps its pair: two checkouts, two targets, two build dirs. Red
/// before the fix: the run kept whatever cargo resolved, so both checkouts named the one space.
#[test]
fn a_worktree_nested_in_another_checkout_never_shares_its_target_or_build_dir() {
    let (home, wt) = (p("/homes/substrate--C"), p("/homes/substrate--C/scratchpad/wt-pr"));
    let (target, build) = (p(SPACE_TARGET), p(SPACE_BUILD));
    for record in [None, Some(home.as_path())] {
        let seen = owner(&wt, None, record, &all_stand);
        let got = decide(&wt, Some(&home), (&target, &seen), (&build, &seen), &no_checkout, &in_root);
        let Settled::Replace { own, foreign } = got else { panic!("the worktree kept the home's pair: {got:?}") };
        let space = p(UNREGISTERED_DIR).join(space_name(&wt));
        assert_eq!(own.space, Some(space.clone()), "in the home space's root, under unregistered/");
        assert_eq!((own.target, own.build), (space.join("target"), space.join("build")), "the worktree's own pair");
        assert_eq!(foreign, vec![(target.clone(), home.clone()), (build.clone(), home.clone())], "both, by name");
        let home_seen = owner(&home, None, record, &all_stand);
        let home_got = decide(&home, None, (&target, &home_seen), (&build, &home_seen), &no_checkout, &in_root);
        assert!(matches!(home_got, Settled::Keep { .. }), "the home keeps its own pair: {home_got:?}");
    }
}

/// Row (a), not nested: a worktree elsewhere (a scratchpad outside the home) inherits the home's pair too. Once the
/// home has claimed it, the worktree's view is another checkout's, and it is replaced; a claim whose checkout is gone
/// is nobody's.
#[test]
fn a_pair_claimed_by_another_standing_checkout_is_replaced_and_a_gone_claim_is_nobodys() {
    let (home, wt) = (p("/homes/substrate--C"), p("/tmp/scratchpad/wt-pr"));
    let (target, build) = (p(SPACE_TARGET), p(SPACE_BUILD));
    let seen = owner(&wt, None, Some(&home), &all_stand);
    assert_eq!(seen, Owner::Other(home.clone()));
    assert!(matches!(
        decide(&wt, None, (&target, &seen), (&build, &seen), &no_checkout, &in_root),
        Settled::Replace { .. }
    ));
    let gone = owner(&wt, None, Some(&home), &|_| false);
    assert_eq!(gone, Owner::Unclaimed, "a claim whose checkout is gone");
}

/// Never one of each (C's sharper cause): overriding the target alone left the deps' units in the shared build dir. A
/// pair whose build dir alone is another checkout's has both replaced.
#[test]
fn target_and_build_dir_are_replaced_together_never_one_of_each() {
    let (home, wt) = (p("/homes/h"), p("/tmp/wt"));
    let (target, build) = (p("/tmp/wt/target"), p(SPACE_BUILD));
    let got = decide(&wt, None, (&target, &Owner::Here), (&build, &Owner::Other(home.clone())), &no_checkout, &in_root);
    let space = p(UNREGISTERED_DIR).join(space_name(&wt));
    let own = Own { target: space.join("target"), build: space.join("build"), space: Some(space) };
    assert_eq!(got, Settled::Replace { own, foreign: vec![(build, home)] });
}

/// The coordinator's placement rule, by L's must (m/62730): a replacement lands in the displaced space's ROOT, under its
/// catch-all class (`<root>/unregistered/checkout-<hash>`), never under the checkout (a scratchpad worktree builds
/// ~50 GB; off the space root it fills the internal drive, MB16 11-29) and never beside `warm/<space>`, where Horai's
/// scan reads `checkout-<hash>` as no class's build and never measures, ages or reclaims it. The root is the nearest
/// ancestor holding `unregistered/`, found by value; the space is keyed by the checkout's path, so two checkouts get
/// two. Red with the old `<checkout>/target` replacement, and with the old `<displaced's grandparent>/checkout-<hash>`.
#[test]
fn a_replacement_lands_in_the_space_roots_unregistered_class_never_under_the_checkout() {
    let (wt, other) = (p("/tmp/scratchpad/wt-pr"), p("/tmp/scratchpad/wt-other"));
    let own = own_dirs(&wt, &p(SPACE_BUILD), &no_checkout, &in_root);
    let space = p(UNREGISTERED_DIR).join(space_name(&wt));
    assert_eq!(own, Own { target: space.join("target"), build: space.join("build"), space: Some(space) });
    assert!(space_name(&wt).starts_with("checkout-") && space_name(&wt).len() == "checkout-".len() + 12);
    assert!(!own.target.starts_with(&wt) && !own.build.starts_with(&wt), "never under the checkout: {own:?}");
    assert!(!own.target.starts_with("/Volumes/AIML/build/warm"), "never beside the warm space: {own:?}");
    assert_ne!(own.space, own_dirs(&other, &p(SPACE_BUILD), &no_checkout, &in_root).space, "two checkouts, two spaces");
    assert_eq!(own, own_dirs(&wt, &p(SPACE_TARGET), &no_checkout, &in_root), "the same from either displaced dir");
    let deeper = own_dirs(&wt, &p("/Volumes/AIML/build/warm/a/b/target"), &no_checkout, &in_root);
    assert_eq!(deeper, own, "the nearest root, however deep the displaced dir");
}

/// A displaced dir with no space root above it (no ancestor holds `unregistered/`), or only above a checkout it sits
/// in (a checkout's dirs are no space's), falls back to `<checkout>/target`, said by `settle`. Red if the root were
/// taken without reading for `unregistered/`.
#[test]
fn a_displaced_dir_with_no_unregistered_ancestor_falls_back_to_the_checkout() {
    let wt = p("/tmp/scratchpad/wt-pr");
    let fallback = Own { target: wt.join("target"), build: wt.join("target"), space: None };
    assert_eq!(own_dirs(&wt, &p(SPACE_BUILD), &no_checkout, &|_| false), fallback, "no unregistered/ anywhere above");
    assert_eq!(own_dirs(&wt, &p("/cache/my-dir"), &no_checkout, &in_root), fallback, "no space root above");
    let is_home = |d: &Path| d == Path::new("/homes/h");
    assert_eq!(own_dirs(&wt, &p("/homes/h/target"), &is_home, &|_| true), fallback, "never through a checkout");
}

/// Row (b): a pair outside every checkout and unclaimed, at a checkout not nested in another (a user's own choice, a
/// Herald gate's `work/target`), is kept as given and claimed for it. Red with a fix that replaced every pair set from
/// outside the checkout.
#[test]
fn an_unclaimed_pair_outside_any_checkout_is_kept_as_given_and_claimed() {
    let gate = p("/herald/trees/prova");
    let (target, build) = (p("/herald/work/target"), p("/herald/work/build"));
    let seen = owner(&gate, None, None, &all_stand);
    assert_eq!(seen, Owner::Unclaimed);
    let got = decide(&gate, None, (&target, &seen), (&build, &seen), &no_checkout, &in_root);
    assert_eq!(got, Settled::Keep { claim: vec![target, build] });
    let mine = owner(&gate, None, Some(&gate), &all_stand);
    assert_eq!(mine, Owner::Here, "once claimed, it is the gate's own");
}

/// Row (c): a command at a checkout's own root, with cargo's own default (`<checkout>/target`, build dir the same), or
/// with its own claimed pair, resolves exactly as before: kept, nothing claimed that's already its own.
#[test]
fn a_checkout_at_its_own_root_resolves_as_before() {
    let home = p("/homes/prova--E");
    let default = home.join("target");
    let seen = owner(&home, Some(&home), None, &all_stand);
    assert_eq!(seen, Owner::Here);
    assert_eq!(
        decide(&home, None, (&default, &seen), (&default, &seen), &no_checkout, &in_root),
        Settled::Keep { claim: vec![] }
    );
    let (target, build) = (p(SPACE_TARGET), p(SPACE_BUILD));
    let claimed = owner(&home, None, Some(&home), &all_stand);
    assert_eq!(
        decide(&home, None, (&target, &claimed), (&build, &claimed), &no_checkout, &in_root),
        Settled::Keep { claim: vec![] }
    );
}

/// The checkout is the nearest `.git`, a dir or a FILE: a linked worktree nested in another checkout's directory is
/// its own checkout, never the one above it.
#[test]
fn the_checkout_is_the_nearest_git_dir_or_file() {
    let root = std::env::temp_dir().join(format!("prova-checkout-of-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&root));
    let (home, wt) = (root.join("home"), root.join("home/scratchpad/wt-pr"));
    std::fs::create_dir_all(home.join(".git")).unwrap_or_else(|e| panic!("{e}"));
    std::fs::create_dir_all(wt.join("crates/x")).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(wt.join(".git"), "gitdir: ../../.git/worktrees/wt-pr\n").unwrap_or_else(|e| panic!("{e}"));
    let from_crate = checkout_of(&wt.join("crates/x"));
    let from_home = checkout_of(&home.join("scratchpad"));
    let enclosing = wt.parent().and_then(checkout_of);
    drop(std::fs::remove_dir_all(&root));
    assert_eq!(from_crate, Some(wt.clone()), "the worktree is its own checkout");
    assert_eq!(from_home, Some(home.clone()));
    assert_eq!(enclosing, Some(home), "and the home is the checkout it's nested in");
}

/// End to end through the filesystem, in this process, in a space root holding `warm/` and `unregistered/`: the home
/// claims its warm space first; the nested worktree then settles on its own pair, in the root's `unregistered/` (never
/// under the checkout, never beside the warm space) and claimed for it there by value, set in the env for cargo and the
/// children; the home, settling again, keeps its own. Red with the old `<root>/warm/checkout-<hash>` placement.
#[test]
fn settle_gives_a_nested_worktree_its_own_claimed_space_in_the_roots_unregistered_class() {
    let _cwd = crate::CwdGuard::hold();
    let root = canonical(&std::env::temp_dir()).join(format!("prova-settle-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&root));
    let (home, wt, space) = (root.join("home"), root.join("home/wt"), root.join("build/warm/space"));
    std::fs::create_dir_all(home.join(".git")).unwrap_or_else(|e| panic!("{e}"));
    std::fs::create_dir_all(root.join("build").join(UNREGISTERED)).unwrap_or_else(|e| panic!("{e}"));
    std::fs::create_dir_all(&wt).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(wt.join(".git"), "gitdir: ../.git/worktrees/wt\n").unwrap_or_else(|e| panic!("{e}"));
    let (target, build) = (space.join("target"), space.join("build"));
    let (saved_t, saved_b) = (std::env::var_os("CARGO_TARGET_DIR"), std::env::var_os("CARGO_BUILD_BUILD_DIR"));
    let at_home = settle(&home, target.clone(), build.clone());
    let claimed = std::fs::read_to_string(build.join(CLAIM)).unwrap_or_default();
    let in_wt = settle(&wt, target.clone(), build.clone());
    let set = (std::env::var_os("CARGO_TARGET_DIR"), std::env::var_os("CARGO_BUILD_BUILD_DIR"));
    let again = settle(&home, target, build.clone());
    let own = root.join("build").join(UNREGISTERED).join(space_name(&wt));
    let own_claims: Vec<String> = [own.clone(), own.join("target"), own.join("build")]
        .iter()
        .map(|d| std::fs::read_to_string(d.join(CLAIM)).unwrap_or_default())
        .collect();
    for (k, v) in [("CARGO_TARGET_DIR", saved_t), ("CARGO_BUILD_BUILD_DIR", saved_b)] {
        match v {
            Some(v) => std::env::set_var(k, v),
            None => std::env::remove_var(k),
        }
    }
    drop(std::fs::remove_dir_all(&root));
    assert_eq!(at_home, build, "the home keeps its pair");
    assert_eq!(claimed, home.display().to_string(), "and claims it");
    assert_eq!(in_wt, own.join("build"), "the worktree builds in its own space, in the root's unregistered/");
    assert!(!in_wt.starts_with(&wt), "never under the checkout");
    assert_eq!(set, (Some(own.join("target").into()), Some(own.join("build").into())), "both set, for cargo");
    assert_eq!(own_claims, vec![wt.display().to_string(); 3], "the space and its dirs are the worktree's, by value");
    assert_eq!(again, build, "the home still keeps its own");
}

/// L's `horai home` writes `<space>/SOURCE` naming the home by whatever path it was handed. Both sides are compared
/// canonical (the named path, and the checkout found from the canonical cwd), so a symlinked state dir, or `/tmp` for
/// `/private/tmp`, never reads as another checkout: the home keeps its space and nothing is set. Red if the record's
/// path were compared as written.
#[cfg(unix)]
#[test]
fn a_record_naming_the_checkout_through_a_symlink_is_its_own() {
    let _cwd = crate::CwdGuard::hold();
    // Uncanonical on purpose: macOS's temp dir is under /var, a symlink to /private/var.
    let root = std::env::temp_dir().join(format!("prova-symlinked-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&root));
    let (real, space) = (root.join("real"), root.join("warm/home-x"));
    std::fs::create_dir_all(real.join("home/.git")).unwrap_or_else(|e| panic!("{e}"));
    std::fs::create_dir_all(&space).unwrap_or_else(|e| panic!("{e}"));
    std::os::unix::fs::symlink(&real, root.join("state")).unwrap_or_else(|e| panic!("{e}"));
    let named = root.join("state/home");
    std::fs::write(space.join("SOURCE"), named.display().to_string()).unwrap_or_else(|e| panic!("{e}"));
    let (target, build) = (space.join("target"), space.join("build"));
    let saved = (std::env::var_os("CARGO_TARGET_DIR"), std::env::var_os("CARGO_BUILD_BUILD_DIR"));
    let seen = owner(&canonical(&real.join("home")), None, record_of(&build).as_deref(), &all_stand);
    let got = settle(&named, target, build.clone());
    let untouched = (std::env::var_os("CARGO_TARGET_DIR"), std::env::var_os("CARGO_BUILD_BUILD_DIR")) == saved;
    drop(std::fs::remove_dir_all(&root));
    assert_eq!(seen, Owner::Here, "the record names this checkout, through the symlink");
    assert_eq!(got, build, "the home keeps its space");
    assert!(untouched, "nothing replaced, nothing set");
}
