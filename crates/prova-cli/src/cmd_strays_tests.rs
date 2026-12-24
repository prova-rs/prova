use super::*;

/// A dump as lsregister writes it: the path padded after its key, the entry's id after it.
const DUMP: &str = "\
bundle id:                  1234
path:                       /private/tmp/d1jEKEBaI/instances/consensus-probed/351f34c9/bin/consensus-probed.app (0xe91c)
name:                       consensus-probed
path:                       /private/tmp/d1jEKEBaI/instances/consensus-probed/351f34c9/bin/consensus-probed.app (0xe91d)
path:                       /private/tmp/kept/bin/kept.app (0xe920)
path:                       /Applications/Gone Person App.app (0x57c)
path:                       /private/var/folders/52/x/T/d/probe with space.app (0x600)
path:                       /private/tmp/d1j/instances/p/1/bin/p (0x601)
path:
";

#[test]
fn a_gone_bundle_under_a_temp_root_is_a_stray_once() {
    let held = strays(DUMP, |p| p == "/private/tmp/kept/bin/kept.app");
    assert_eq!(
        held,
        [
            "/private/tmp/d1jEKEBaI/instances/consensus-probed/351f34c9/bin/consensus-probed.app",
            "/private/var/folders/52/x/T/d/probe with space.app",
        ]
    );
}

#[test]
fn the_persons_apps_are_never_strays_gone_or_not() {
    let held = strays(DUMP, |_| false);
    assert!(held.iter().all(|p| !p.starts_with("/Applications/")), "{held:?}");
}

#[test]
fn a_bundle_that_is_still_there_is_kept() {
    assert!(strays(DUMP, |_| true).is_empty());
}

#[test]
fn a_path_line_reads_with_or_without_its_id() {
    assert_eq!(registered_path("path:   /private/tmp/a.app (0x1)"), Some("/private/tmp/a.app"));
    assert_eq!(registered_path("path:   /private/tmp/a (b).app"), Some("/private/tmp/a (b).app"));
    assert_eq!(registered_path("path:"), None);
    assert_eq!(registered_path("name:   x"), None);
}
