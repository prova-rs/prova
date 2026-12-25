use super::*;

fn proc(pid: i32, parent: u64, group: i32) -> Proc {
    Proc {
        pid,
        id: 1000 + u64::from(pid.unsigned_abs()),
        parent: Some(parent),
        group,
        command: format!("c{pid}"),
        marks: None,
    }
}

fn known() -> Known {
    let mut known = Known::new("aa".into());
    known.commands = vec!["first".into(), "second".into()];
    known
}

fn pids(known: &Known, procs: &[Proc], leaves: &Leaves) -> Vec<(i32, Option<String>)> {
    known.survivors(procs, leaves).into_iter().map(|s| (s.pid, s.from)).collect()
}

#[test]
fn a_marked_process_is_this_runs_wherever_it_moved_and_another_runs_isnt() {
    let marked = |pid, marks: &str| Proc { marks: Some(marks.into()), ..proc(pid, 1, pid) };
    let procs = [
        marked(1, "aa:1"),
        marked(2, "outer:4,aa:0"),
        marked(3, "aa:0,inner:7"),
        marked(4, "aab:0"),
        marked(5, "bb:0"),
    ];
    let said = |s: &str| Some(s.to_string());
    assert_eq!(
        pids(&known(), &procs, &Leaves::default()),
        [(1, said("second")), (2, said("first")), (3, said("first"))]
    );
}

#[test]
fn an_unmarked_one_is_found_by_the_group_held_or_by_the_identity_left_in_it() {
    let mut known = known();
    known.groups.insert(70, Some(1));
    known.left.insert(1005, None);
    let procs = [proc(70, 1, 70), proc(71, 1, 70), proc(5, 1, 60), proc(6, 1, 60)];
    let second = Some("second".to_string());
    assert_eq!(pids(&known, &procs, &Leaves::default()), [(70, second.clone()), (71, second), (5, None)]);
}

#[test]
fn a_group_whose_number_was_given_again_is_a_strangers() {
    let ours = still_ours(40, Some(1), &[(40, 1), (41, 2)]);
    assert_eq!(ours, [1, 2], "its leader still there, or not yet reaped");
    assert_eq!(still_ours(40, Some(1), &[(41, 2)]), [2], "its leader gone, and one it started still in it");
    assert_eq!(still_ours(40, Some(1), &[(40, 9), (41, 10)]), [0u64; 0], "another leads that number now");
    assert_eq!(still_ours(40, None, &[(40, 9)]), [0u64; 0], "ours had ended before it was read, so this is another");
}

/// A reaper holds each leased group by who was still in it, never by its number (leaves.rs's header): a group a
/// stranger leads now is the stranger's, with all it forked, and one still ours is held with its line. Red with the
/// reaper holding the number.
#[test]
fn a_reaper_holds_a_leased_group_by_identity_never_by_its_number() {
    // 70 was ours, led by 1070: a stranger, 1900, leads that number now and has forked 1901. 80 is ours still.
    let stranger = Proc { id: 1900, ..proc(70, 1, 70) };
    let forked = Proc { id: 1901, ..proc(72, 1900, 70) };
    let procs = [stranger, forked, proc(80, 1, 80), proc(81, 1080, 90)];
    let leased = [(70, Some(1070), vec![(70, 1900), (72, 1901)]), (80, Some(1080), vec![(80, 1080)])];
    let known = Known::reaped("aa", leased);
    assert_eq!(pids(&known, &procs, &Leaves::default()), [(80, None), (81, None)], "ours and its line, alone");
}

#[test]
fn what_descends_from_a_survivor_is_one_however_deep_and_however_listed() {
    let mut known = known();
    known.left.insert(1001, Some(0));
    let procs = [proc(3, 1002, 3), proc(2, 1001, 2), proc(1, 1, 1), proc(9, 1, 9)];
    let first = Some("first".to_string());
    assert_eq!(pids(&known, &procs, &Leaves::default()), [(3, first.clone()), (2, first.clone()), (1, first)]);
}

#[test]
fn one_excepted_by_its_words_is_not_said_and_what_it_started_still_is() {
    let mut known = known();
    known.left.insert(1001, None);
    let mut daemon = proc(1, 1, 1);
    daemon.command = "java -cp x org.GradleDaemon 8".into();
    let leaves = Leaves { may_outlive: [("GradleDaemon".to_string(), "shared".to_string())].into() };
    assert_eq!(pids(&known, &[daemon, proc(2, 1001, 2)], &leaves), [(2, None)]);
}

#[test]
fn the_shared_compile_server_and_all_it_forked_are_never_the_runs_and_a_client_is() {
    let mut known = known();
    known.groups.insert(70, None);
    let named = |pid, parent, command: &str| Proc { command: command.into(), ..proc(pid, parent, 70) };
    // The server, born in the run's group; its compile for another build, and that compile's own child.
    let (server, compile, deeper) =
        (named(71, 1070, "/opt/bin/sccache"), named(72, 1071, "rustc --crate-name tonic"), named(73, 1072, "cc"));
    // The run's own client, which names the compiler after it, and a compiler it started.
    let (client, its_rustc) = (named(74, 1070, "sccache rustc --crate-name mine"), named(75, 1074, "rustc"));
    let procs = [proc(70, 1, 70), server, compile, deeper, client, its_rustc];
    let pids: Vec<i32> = pids(&known, &procs, &Leaves::default()).into_iter().map(|(pid, _)| pid).collect();
    assert_eq!(pids, [70, 74, 75]);
}

#[test]
fn a_look_waits_for_the_bound_and_unread_is_never_nothing() {
    let start = Instant::now();
    let (settling, late) = (Settling::new(start), start + SETTLES_WITHIN);
    let left = vec![Survivor { pid: 1, id: 1, command: "c".into(), from: None }];
    assert_eq!(settling.look(Ok(Vec::new()), start), Then::Nothing);
    assert_eq!(settling.look(Ok(left.clone()), start), Then::Look);
    assert_eq!(settling.look(Ok(left.clone()), late), Then::Left(left));
    assert_eq!(settling.look(Err("no".into()), start), Then::Look);
    assert_eq!(settling.look(Err("no".into()), late), Then::Unread("no".into()));
}

#[cfg(target_os = "macos")]
#[test]
fn a_kernels_argument_block_reads_as_the_command_and_the_marks() {
    let mut block = 2i32.to_ne_bytes().to_vec();
    block.extend(b"/bin/x\0\0\0\0x\0PROVA_RUN_MARKS=an:argument\0A=1\0PROVA_RUN_MARKS=aa:1\0\0");
    let read = host::read_args(&block).expect("read");
    assert_eq!(read, ("x PROVA_RUN_MARKS=an:argument".to_string(), Some("aa:1".to_string())));
    assert_eq!(host::read_args(&block[..3]), None);
}

#[cfg(target_os = "linux")]
#[test]
fn a_stat_line_reads_past_a_name_that_holds_brackets() {
    let stat = "7 (a) b) S 1 70 70 0 -1 4194560 1 2 3 4 5 6 7 8 20 0 1 0 900 1 2";
    assert_eq!(host::read_stat(stat), Some(('S', 70, 900)));
}

#[test]
fn this_process_is_read_with_its_group_and_command() {
    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        return;
    }
    let me = i32::try_from(std::process::id()).expect("a pid");
    let procs = host::processes().expect("read");
    let mine = procs.iter().find(|p| p.pid == me).expect("this process is listed");
    assert!(mine.command.contains("prova_core"), "{mine:?}");
    assert!(host::in_group(mine.group).contains(&(mine.pid, mine.id)), "its group lists it");
}
