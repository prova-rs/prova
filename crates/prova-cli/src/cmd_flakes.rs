//! `prova flakes`: the flake ledger read, and a flake named by its class once its fix shows what it was
//! (prova_core::ledger::FLAKE_CLASSES). A reader that counts flakes by class (a review node's tally) reads the same
//! rows: `kind = "flake"` for each event, `kind = "classed"` for each class named, the latest standing.

use std::process::ExitCode;

use prova_core::ledger::{FlakeLedger, FLAKE_CLASSES};

use crate::home;

const USAGE: &str = "usage: prova flakes [--class <class>] [--json]
       prova flakes class <test> <failed-run> <class> --why \"<what showed it>\"
       prova flakes classes

The flake ledger (.prova/var/flakes.jsonl, or PROVA_VAR_DIR's): every test that failed and passed on one tree and
binary, oldest first, each with the class named for it.

  flakes            lists each flake: when, its test, the run it failed in and the run it passed in, its first
                    failure, and its class when one is named. --class lists only that class (`unclassed` for
                    those with none); --json prints one object per line.
  flakes class      names a flake's class, by its test and failed run as the listing shows them, with what showed it
                    (the fix, its commit or review). Appended, never rewritten: naming it again replaces the class.
  flakes classes    the classes, each with what it means.";

pub(crate) fn flakes_subcommand(args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
    let mut it = args.into_iter().peekable();
    match it.peek().map(String::as_str) {
        Some("-h" | "--help") => {
            prova_core::outln!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("classes") => {
            for (name, says) in FLAKE_CLASSES {
                prova_core::outln!("{name:<17} {says}");
            }
            ExitCode::SUCCESS
        }
        Some("class") => {
            it.next();
            classify(it.collect(), clock)
        }
        _ => list(it.collect(), clock),
    }
}

fn ledger_of(home: &home::Home, clock: &prova_clock::Clock) -> Result<FlakeLedger, String> {
    crate::var::dir(home).map_err(|e| e.to_string())?;
    let store = crate::var::state(home, clock);
    let bytes = store.read_log(prova_core::StateKind::Flakes).map_err(|e| {
        format!("the flake ledger {} could not be read ({e})", store.location(prova_core::StateKind::Flakes))
    })?;
    Ok(FlakeLedger::read(&String::from_utf8_lossy(&bytes)))
}

fn found_home() -> Result<home::Home, ExitCode> {
    match home::find(std::path::Path::new(".")) {
        Ok(Some(h)) => Ok(h),
        Ok(None) => {
            prova_core::errln!("prova: no prova.toml found: the flake ledger belongs to a package (`prova init`)");
            Err(crate::exit::config())
        }
        Err(e) => {
            prova_core::errln!("prova: {e}");
            Err(crate::exit::config())
        }
    }
}

fn list(args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
    let (mut class, mut json) = (None, false);
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--class" => match it.next() {
                Some(c) => class = Some(c),
                None => {
                    prova_core::errln!("prova: flakes: --class needs a class (`prova flakes classes`, or `unclassed`)");
                    return crate::exit::config();
                }
            },
            other => {
                prova_core::errln!("prova: flakes: unknown argument {other:?}\n\n{USAGE}");
                return crate::exit::config();
            }
        }
    }
    let home = match found_home() {
        Ok(h) => h,
        Err(code) => return code,
    };
    let ledger = match ledger_of(&home, clock) {
        Ok(l) => l,
        Err(why) => {
            prova_core::errln!("prova: flakes: {why}");
            return crate::exit::config();
        }
    };
    let shown: Vec<_> = ledger
        .events
        .iter()
        .filter(|e| match class.as_deref() {
            None => true,
            Some("unclassed") => ledger.class_of(e).is_none(),
            Some(c) => ledger.class_of(e).is_some_and(|k| k.class == c),
        })
        .collect();
    if shown.is_empty() {
        let scope = class.map_or(String::new(), |c| format!(" of class {c}"));
        prova_core::outln!("no flakes{scope} in this package's ledger");
        return ExitCode::SUCCESS;
    }
    for e in shown {
        let named = ledger.class_of(e);
        if json {
            let line = serde_json::json!({
                "test": e.test, "failed_run": e.failed_run, "passed_run": e.passed_run, "at": e.at,
                "first_failure": e.first_failure, "source": e.source, "tree": e.tree,
                "class": named.map(|k| &k.class), "why": named.map(|k| &k.why),
            });
            prova_core::outln!("{line}");
        } else {
            let class = named.map_or("unclassed".to_owned(), |k| format!("{} ({})", k.class, k.why));
            prova_core::outln!(
                "{}  {}  failed in {}, passed in {}  [{class}]",
                e.at,
                e.test,
                e.failed_run,
                e.passed_run
            );
            if let Some(first) = &e.first_failure {
                prova_core::outln!("      {first}");
            }
        }
    }
    ExitCode::SUCCESS
}

fn classify(args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
    let mut positional = Vec::new();
    let mut why = None;
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--why" => why = it.next(),
            other if other.starts_with("--why=") => why = Some(other["--why=".len()..].to_owned()),
            _ => positional.push(arg),
        }
    }
    let [test, failed_run, class] = positional.as_slice() else {
        prova_core::errln!("prova: flakes class: needs <test> <failed-run> <class> --why \"…\"\n\n{USAGE}");
        return crate::exit::config();
    };
    let home = match found_home() {
        Ok(h) => h,
        Err(code) => return code,
    };
    let ledger = match ledger_of(&home, clock) {
        Ok(l) => l,
        Err(why) => {
            prova_core::errln!("prova: flakes class: {why}");
            return crate::exit::config();
        }
    };
    let at = crate::flakes::now();
    let classed =
        match prova_core::ledger::classify(&ledger, test, failed_run, class, why.as_deref().unwrap_or(""), &at) {
            Ok(c) => c,
            Err(refused) => {
                prova_core::errln!("prova: flakes class: refused: {refused}");
                return crate::exit::config();
            }
        };
    let store = crate::var::state(&home, clock);
    if let Err(e) = prova_core::ledger::append_classed(store.as_ref(), &classed) {
        prova_core::errln!(
            "prova: flakes class: the flake ledger {} could not be written ({e})",
            store.location(prova_core::StateKind::Flakes)
        );
        return crate::exit::config();
    }
    prova_core::outln!("{test} failed in {failed_run}: class {class}");
    ExitCode::SUCCESS
}
