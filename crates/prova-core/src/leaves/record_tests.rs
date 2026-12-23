use super::*;

fn rec() -> Record {
    Record { run: "abc".into(), boot: 1_766_000_000, runner_pid: 4242, runner_id: 99 }
}

#[test]
fn a_record_reads_back_as_written() {
    assert_eq!(Record::parse(&rec().text()), Ok(Read { record: rec(), skipped: vec![] }));
    assert!(rec().text().starts_with("schema = 1\n"), "the schema line comes first");
}

#[test]
fn an_unknown_key_is_skipped_and_said_and_no_schema_reads_as_one() {
    let text = "run = \"abc\"\nboot = 1766000000\nrunner_pid = 4242\nrunner_id = 99\nhost = \"mb16\"\n";
    assert_eq!(Record::parse(text), Ok(Read { record: rec(), skipped: vec!["host".into()] }));
}

#[test]
fn a_later_schema_is_refused_by_name() {
    let text = rec().text().replace("schema = 1", "schema = 2");
    assert_eq!(Record::parse(&text), Err("schema 2 is a later build's: this one reads up to 1".into()));
}

#[test]
fn a_record_missing_what_it_needs_is_refused() {
    let text = "schema = 1\nrun = \"abc\"\nboot = 1\nrunner_pid = 4\n";
    assert_eq!(Record::parse(text), Err("the record holds no runner_id".into()));
    assert!(Record::parse("schema = 1\nboot = x\n").is_err_and(|e| e.contains("boot = x is no number")));
}

#[test]
fn a_prior_run_is_gone_live_or_left() {
    let r = rec();
    assert_eq!(prior(&r, r.boot + 1, Some(r.runner_id)), Prior::Gone, "another boot, whatever runs now");
    assert_eq!(prior(&r, r.boot, Some(r.runner_id)), Prior::Live, "its runner still runs");
    assert_eq!(prior(&r, r.boot, Some(r.runner_id + 1)), Prior::Left, "its pid is another's now");
    assert_eq!(prior(&r, r.boot, None), Prior::Left, "its runner is gone");
}
