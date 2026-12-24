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

#[test]
fn a_path_with_a_dotdot_part_is_never_a_stray() {
    let dump = "path: /private/tmp/x/../../Applications/Gone.app (0x1)\n";
    assert!(strays(dump, |_| false).is_empty());
}

#[test]
fn a_path_there_again_by_the_clear_is_kept_registered() {
    let held = ["/private/tmp/a.app".to_owned(), "/private/tmp/b.app".to_owned(), "/private/tmp/c.app".to_owned()];
    let asked = std::cell::RefCell::new(Vec::new());
    let done = cleared(
        &held,
        |p| p == "/private/tmp/b.app",
        |p| {
            asked.borrow_mut().push(p.to_owned());
            if p == "/private/tmp/c.app" {
                Err("refused".into())
            } else {
                Ok(())
            }
        },
    );
    assert_eq!(done.gone, ["/private/tmp/a.app"]);
    assert_eq!(done.kept, ["/private/tmp/b.app"]);
    assert_eq!(done.failed, [("/private/tmp/c.app".to_owned(), "refused".to_owned())]);
    assert_eq!(
        *asked.borrow(),
        ["/private/tmp/a.app", "/private/tmp/c.app"],
        "a path there again is never unregistered"
    );
}
