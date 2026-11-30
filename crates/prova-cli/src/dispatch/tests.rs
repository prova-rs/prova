//! The dispatcher's flag grammar, proven at the parse — every axis and every refusal at the door.

use super::*;

fn parse(args: &[&str]) -> Result<Cli, ExitCode> {
    parse_cli(args.iter().map(|s| s.to_string()).collect())
}

/// The run-shaping grammar in one pass: every selection axis with its `!` exclusion form,
/// comma-splitting where lists are natural, and the value flags that name what runs.
#[test]
fn parse_cli_reads_the_selection_axes_and_run_shape() {
    let cli = parse(&[
        "-k",
        "orders",
        "-k",
        "!slow-orders",
        "--tags",
        "unit, http ,!flaky",
        "--node",
        "engine › selects",
        "-j",
        "4",
        "-p",
        "quality",
        "-s",
        "ci,docker",
        "--switch",
        "soak",
        "-P",
        "pg=./packages/pg",
        "--record",
        "out.json",
        "--topology",
        "dev",
        "--heed=ops,security",
        "--heed=ops",
        "proofs/engine",
    ])
    .ok()
    .unwrap();
    assert_eq!(cli.selection.keywords, vec!["orders"]);
    assert_eq!(cli.selection.keyword_excludes, vec!["slow-orders"]);
    assert_eq!(cli.selection.tags, vec!["unit", "http"]);
    assert_eq!(cli.selection.tag_excludes, vec!["flaky"]);
    assert_eq!(cli.selection.nodes, vec!["engine › selects"]);
    assert_eq!(cli.jobs, Some(4));
    assert_eq!(cli.profile.as_deref(), Some("quality"));
    assert_eq!(cli.switches, vec!["ci", "docker", "soak"]);
    assert_eq!(cli.packages, vec!["pg=./packages/pg"]);
    assert_eq!(cli.record_to.as_deref(), Some(std::path::Path::new("out.json")));
    assert_eq!(cli.require_topology.as_deref(), Some("dev"));
    assert_eq!(
        cli.heed,
        crate::manifest::Heed::Matching(vec!["ops".into(), "security".into()]),
        "heed selectors accumulate and dedupe across flags"
    );
    assert_eq!(cli.explicit_paths, vec!["proofs/engine"], "bare paths are the selection");
}

/// Every taught refusal exits 2 at the parse, before anything loads: a non-positive job
/// count, and unknown --format/--color/--progress spellings.
#[test]
fn parse_cli_refuses_bad_values_at_the_door() {
    for bad in [
        &["--jobs", "0"][..],
        &["--jobs", "many"][..],
        &["--format", "yaml"][..],
        &["--color", "sometimes"][..],
        &["--progress", "maybe"][..],
    ] {
        assert!(parse(bad).is_err(), "{bad:?} must be refused");
    }
    let cli = parse(&["--format", "json", "--color", "never", "--progress", "always"]).ok().unwrap();
    assert!(matches!(cli.format, Some(Format::Json)));
    assert!(matches!(cli.color, Some(report::ColorMode::Never)));
}

/// `prova tests falsify --patch`: the plant's flags parse into the driver's ask, belong to falsify
/// alone, and a planted run is served no conduct from the cache.
#[test]
fn the_plants_flags_ask_the_driver_and_a_planted_run_conducts_fresh() {
    let cli = parse(&["--falsify", "--patch", "p.diff", "--runs", "3", "--case", "parses", "--case=b"]).ok().unwrap();
    let ask = cli.plant_ask().ok().flatten().unwrap();
    assert_eq!(
        (ask.patch, ask.runs, ask.cases),
        (PathBuf::from("p.diff"), 3, vec!["parses".to_string(), "b".to_string()])
    );
    assert_eq!(parse(&["--falsify", "--patch", "p.diff"]).ok().unwrap().plant_ask().ok().flatten().unwrap().runs, 1);
    assert!(parse(&["--runs", "0"]).is_err(), "--runs takes a positive count");
    let kept = record::KEPT_RUNS_MAX;
    assert!(parse(&["--runs", &kept.to_string()]).is_ok());
    assert!(parse(&["--runs", &(kept + 1).to_string()]).is_err(), "one more would prune the plant's own first run");
    let rewrites = parse(&["--falsify", "--patch", "p.diff", "-u"]).ok().unwrap();
    assert!(rewrites.plant_ask().is_err(), "a plant rewrites nothing in the tree it restores");
    assert!(parse(&["--patch", "p.diff"]).ok().unwrap().plant_ask().is_err(), "--patch is falsify's");
    assert!(parse(&["--case", "x"]).ok().unwrap().plant_ask().is_err(), "--case judges a plant");
    let mut cli = parse(&["--falsify"]).ok().unwrap();
    assert!(!journaling::conduct_fresh(&cli));
    cli.plant = Some(crate::plant::PlantRun {
        id: "plant-1-1".into(),
        tree: "git:a+plant:b".into(),
        baseline: false,
        accounts: Default::default(),
    });
    assert!(journaling::conduct_fresh(&cli), "a planted conduct is never served from the cache");
}
