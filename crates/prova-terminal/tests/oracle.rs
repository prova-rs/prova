//! The ORACLE: the kernel measured against an external truth (docs/design/terminal-kernel.md#the-oracle).
//!
//! Each fixture is a small program run twice — once through termlens (a dev-dependency, never a
//! runtime one) and once through this kernel — and each screen is read through an ADAPTER that
//! reports every aspect the fixture targets, or `None` where the kernel cannot report it at all.
//! Every place the two disagree is a named key, `fixture/aspect`. The committed list of those keys,
//! `tests/oracle.baseline`, is the kernel's burn-down list, and its length is the disagreement
//! count: a lower-is-better RATCHET. A key that appears and is not listed fails (a regression, or a
//! new fixture whose gaps have not been admitted deliberately). A listed key that no longer
//! disagrees ALSO fails, because the list only ever shrinks: remove it, and the gain is locked in.
//!
//! The pattern is the vim oracle's in anemnez/substrate (crates/cos-input-core/corpus/vim_oracle.vim):
//! never expect from memory — expect what the reference does.

#![cfg(unix)]

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use prova_terminal::{Session, SpawnSpec};

const COLS: u16 = 80;
const ROWS: u16 = 24;
/// The marker every fixture prints LAST (see [`harnessed`]). A side's screen is settled when the
/// marker stands on the bottom row and the cursor is back off it — an event in the byte stream,
/// never a window of silence. Settling on QUIET (250 ms with no new bytes) read a fixture early
/// whenever a sweep's load stalled its shell mid-output longer than the window, and the two sides
/// then compared screens captured at different points (ergon:E/flake-terminal-oracle-quiet).
const DONE: &str = "prova-oracle-done";
/// Only a ceiling on how long either side may take to show [`DONE`] — generous, because a loaded
/// host can be slow to start a shell; reaching it FAILS, naming the side that never settled.
const SETTLE_CEILING: Duration = Duration::from_secs(30);
const BASELINE: &str = include_str!("oracle.baseline");

/// A cell attribute a fixture can target.
#[derive(Clone, Copy, Debug)]
enum Attr {
    Fg,
    Bg,
    Bold,
    Dim,
    Italic,
    Underline,
    Blink,
    Reverse,
    Conceal,
    Strikethrough,
}

/// One aspect of a screen a fixture targets.
#[derive(Clone, Copy, Debug)]
enum Probe {
    /// Every row's text above the bottom one (which holds [`DONE`]), trailing blanks trimmed,
    /// trailing empty rows dropped.
    Text,
    Cell(u16, u16, Attr),
    /// `(row, col)`.
    Cursor,
    CursorVisible,
    /// `default` / `block` / `underline` / `bar`.
    CursorShape,
    Title,
    AlternateScreen,
    BracketedPaste,
    ApplicationCursor,
    /// Whether any mouse reporting is enabled.
    MouseReporting,
}

impl Probe {
    fn key(self) -> String {
        match self {
            Probe::Text => "text".into(),
            Probe::Cell(r, c, a) => format!("cell({r},{c}).{}", format!("{a:?}").to_lowercase()),
            Probe::Cursor => "cursor".into(),
            Probe::CursorVisible => "cursor_visible".into(),
            Probe::CursorShape => "cursor_shape".into(),
            Probe::Title => "title".into(),
            Probe::AlternateScreen => "alternate_screen".into(),
            Probe::BracketedPaste => "bracketed_paste".into(),
            Probe::ApplicationCursor => "application_cursor".into(),
            Probe::MouseReporting => "mouse_reporting".into(),
        }
    }
}

struct Fixture {
    name: &'static str,
    /// The shell for `script`: `sh`, or `bash` where the script needs `read -t`/`-d`.
    shell: &'static str,
    /// What the fixture draws. The harness appends the [`DONE`] marker and a sleep
    /// ([`harnessed`]), so the program stays alive until the harness has looked — never read at a
    /// child exit that could race the reader. A query fixture's own `read -t` bounds its wait for
    /// an answer, so a terminal that never answers still reaches the marker and the comparison
    /// stays honest.
    script: &'static str,
    probes: &'static [Probe],
}

/// The script a side runs: the fixture's, then the [`DONE`] marker on the bottom row (no fixture
/// draws there) between DECSC and DECRC — `ESC 7` / `ESC 8`, spelled `\033\067` / `\033\070` so no
/// printf reads a four-digit octal — so the cursor and attributes every probe reads are the
/// fixture's own.
fn harnessed(f: &Fixture) -> String {
    format!(r"{}; printf '\033\067\033[{ROWS};1H{DONE}\033\070'; sleep 5", f.script)
}

use Attr::*;
use Probe::*;

/// The corpus. Every script is POSIX `printf` except the responder's, which needs bash's `read`.
const FIXTURES: &[Fixture] = &[
    Fixture { name: "plain_text", shell: "sh", script: r"printf 'hello\nworld'", probes: &[Text, Cursor] },
    Fixture { name: "wrap", shell: "sh", script: r"printf '%0100d' 0 | tr 0 x", probes: &[Text, Cursor] },
    Fixture {
        name: "clear_and_home",
        shell: "sh",
        script: r"printf 'junk\033[2J\033[Hclean'",
        probes: &[Text, Cursor],
    },
    Fixture {
        name: "sgr_colors",
        shell: "sh",
        script: r"printf '\033[31mred\033[0m \033[42mgreenbg\033[0m \033[38;5;208midx\033[0m \033[38;2;255;0;16mrgb\033[0m'",
        probes: &[Text, Cell(0, 0, Fg), Cell(0, 4, Bg), Cell(0, 12, Fg), Cell(0, 16, Fg), Cell(0, 3, Fg)],
    },
    Fixture {
        // Colon-form extended colours (ITU T.416), which vt100 does not read on its own.
        name: "sgr_colon_colors",
        shell: "sh",
        script: r"printf '\033[38:2::255:0:16mA\033[0m\033[38:5:208mB\033[0m\033[48:2::1:2:3mC\033[0m'",
        probes: &[Text, Cell(0, 0, Fg), Cell(0, 1, Fg), Cell(0, 2, Bg)],
    },
    Fixture {
        // An extended colour whose sub-parameters look like the dropped attributes: the 5 in
        // 38;5;n is palette mode, the 8 and 9 in an RGB triple are colour values — never blink,
        // conceal or strike.
        name: "sgr_attr_lookalikes",
        shell: "sh",
        script: r"printf '\033[38;5;9mA\033[0m\033[38;2;8;9;5mB\033[0m'",
        probes: &[Cell(0, 0, Blink), Cell(0, 0, Strikethrough), Cell(0, 1, Conceal), Cell(0, 1, Blink), Cell(0, 1, Fg)],
    },
    Fixture {
        name: "sgr_attrs",
        shell: "sh",
        script: r"printf '\033[1mB\033[0m\033[2mD\033[0m\033[3mI\033[0m\033[4mU\033[0m\033[5mK\033[0m\033[7mR\033[0m\033[8mC\033[0m\033[9mS\033[0m'",
        probes: &[
            Cell(0, 0, Bold),
            Cell(0, 1, Dim),
            Cell(0, 2, Italic),
            Cell(0, 3, Underline),
            Cell(0, 4, Blink),
            Cell(0, 5, Reverse),
            Cell(0, 6, Conceal),
            Cell(0, 7, Strikethrough),
            Cell(0, 8, Bold),
        ],
    },
    Fixture { name: "cursor_position", shell: "sh", script: r"printf '\033[5;10Hx'", probes: &[Text, Cursor] },
    Fixture { name: "cursor_hidden", shell: "sh", script: r"printf 'h\033[?25l'", probes: &[CursorVisible] },
    Fixture { name: "cursor_shape_bar", shell: "sh", script: r"printf 'b\033[6 q'", probes: &[CursorShape] },
    Fixture { name: "cursor_shape_block", shell: "sh", script: r"printf 'b\033[2 q'", probes: &[CursorShape] },
    Fixture { name: "title", shell: "sh", script: r"printf 't\033]0;oracle-title\007'", probes: &[Title] },
    Fixture {
        name: "alternate_screen",
        shell: "sh",
        script: r"printf 'main'; printf '\033[?1049h\033[Halt'",
        probes: &[Text, AlternateScreen],
    },
    Fixture {
        name: "input_modes",
        shell: "sh",
        script: r"printf 'm\033[?2004h\033[?1h\033[?1000h'",
        probes: &[BracketedPaste, ApplicationCursor, MouseReporting],
    },
    Fixture {
        // A capability probe: primary device attributes. A terminal that never answers leaves the
        // program waiting out its timeout — the hang termlens's responder exists to prevent.
        name: "query_device_attributes",
        shell: "bash",
        // Echo goes off BEFORE the query: with `read -s` alone the reply can arrive while the tty
        // still echoes, and the screen then shows it twice or once depending on a race.
        script: r#"stty -echo; printf '\033[c'; IFS= read -r -t 2 -d c reply; printf 'reply:%s' "${reply#?}""#,
        probes: &[Text],
    },
    Fixture {
        name: "query_secondary_da",
        shell: "bash",
        script: r#"stty -echo; printf '\033[>c'; IFS= read -r -t 2 -d c reply; printf 'reply:%s' "${reply#?}""#,
        probes: &[Text],
    },
    Fixture {
        name: "query_operating_status",
        shell: "bash",
        script: r#"stty -echo; printf '\033[5n'; IFS= read -r -t 2 -d n reply; printf 'reply:%s' "${reply#?}""#,
        probes: &[Text],
    },
    Fixture {
        // The cursor stands at row 3, column 5 when it asks; the answer is 1-based.
        name: "query_cursor_position",
        shell: "bash",
        script: r#"stty -echo; printf '\033[3;5H\033[6n'; IFS= read -r -t 2 -d R reply; printf '\033[Hreply:%s' "${reply#?}""#,
        probes: &[Text],
    },
    Fixture {
        name: "query_text_area_size",
        shell: "bash",
        script: r#"stty -echo; printf '\033[18t'; IFS= read -r -t 2 -d t reply; printf 'reply:%s' "${reply#?}""#,
        probes: &[Text],
    },
    Fixture {
        // A writer the scheduler stalls mid-output (a sweep's load, made deterministic): half a
        // second of silence between two writes, longer than any quiet window a settle could use.
        name: "stalled_writer",
        shell: "sh",
        script: r"printf 'before'; sleep 0.5; printf ' after'",
        probes: &[Text, Cursor],
    },
];

/// The colour vocabulary the kernel speaks (its Cell.fg/bg), for termlens's colours.
fn lens_color(c: termlens::Color) -> String {
    const NAMES: [&str; 16] = [
        "black",
        "red",
        "green",
        "yellow",
        "blue",
        "magenta",
        "cyan",
        "white",
        "bright-black",
        "bright-red",
        "bright-green",
        "bright-yellow",
        "bright-blue",
        "bright-magenta",
        "bright-cyan",
        "bright-white",
    ];
    match c {
        termlens::Color::Default => "default".into(),
        termlens::Color::Indexed(i) if usize::from(i) < NAMES.len() => NAMES[usize::from(i)].into(),
        termlens::Color::Indexed(i) => format!("idx-{i}"),
        termlens::Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
    }
}

fn rows_text(rows: impl Iterator<Item = String>) -> String {
    let lines: Vec<String> = rows.map(|l| l.trim_end().to_string()).collect();
    lines.join("\n").trim_end_matches('\n').to_string()
}

/// What termlens reports for a probe — always something: it is the reference.
fn lens_probe(s: &termlens::Screen, p: Probe) -> Option<String> {
    Some(match p {
        Text => rows_text((0..ROWS - 1).map(|r| s.row_text(r))),
        Cell(r, c, a) => {
            let st = *s.cell(r, c)?.style();
            match a {
                Fg => lens_color(st.fg),
                Bg => lens_color(st.bg),
                Bold => st.bold.to_string(),
                Dim => st.dim.to_string(),
                Italic => st.italic.to_string(),
                Underline => st.underline.to_string(),
                Blink => st.blink.to_string(),
                Reverse => st.reverse.to_string(),
                Conceal => st.conceal.to_string(),
                Strikethrough => st.strikethrough.to_string(),
            }
        }
        Cursor => {
            let (r, c, _) = s.cursor();
            format!("({r},{c})")
        }
        CursorVisible => s.cursor_visible().to_string(),
        CursorShape => format!("{:?}", s.cursor_shape()).to_lowercase(),
        Title => s.title().to_string(),
        AlternateScreen => s.alternate_screen().to_string(),
        BracketedPaste => s.bracketed_paste().to_string(),
        ApplicationCursor => s.application_cursor().to_string(),
        MouseReporting => (!s.mouse_modes().is_empty()).to_string(),
    })
}

/// What the kernel reports for a probe, or `None` where it has no way to say. Each slice-3
/// capability turns a `None` here into a value, and the oracle then says whether it is right.
fn kernel_probe(s: &prova_terminal::Screen, p: Probe) -> Option<String> {
    match p {
        Text => Some(rows_text((0..usize::from(ROWS - 1)).map(|r| s.line(r).to_string()))),
        Cell(r, c, a) => {
            let cell = s.cell(usize::from(r), usize::from(c))?;
            match a {
                Fg => Some(cell.fg.clone()),
                Bg => Some(cell.bg.clone()),
                Bold => Some(cell.bold.to_string()),
                Dim => Some(cell.dim.to_string()),
                Italic => Some(cell.italic.to_string()),
                Underline => Some(cell.underline.to_string()),
                Reverse => Some(cell.reverse.to_string()),
                Blink => Some(cell.blink.to_string()),
                Conceal => Some(cell.conceal.to_string()),
                Strikethrough => Some(cell.strikethrough.to_string()),
            }
        }
        Cursor => Some(format!("({},{})", s.cursor.0, s.cursor.1)),
        CursorVisible => Some(s.cursor_visible.to_string()),
        Title => Some(s.title.clone()),
        AlternateScreen => Some(s.alternate_screen.to_string()),
        BracketedPaste => Some(s.bracketed_paste.to_string()),
        ApplicationCursor => Some(s.application_cursor.to_string()),
        MouseReporting => Some(s.mouse_reporting.to_string()),
        CursorShape => Some(format!("{:?}", s.cursor_shape).to_lowercase()),
    }
}

/// Whether a side has settled: the [`DONE`] marker stands on the bottom row and the cursor is back
/// off it. The cursor clause matters because the marker is read before DECRC lands whenever a read
/// splits the marker's bytes; only both together say the side consumed every byte of the fixture.
fn settled(bottom_row: &str, cursor_row: u16) -> bool {
    bottom_row.trim_end() == DONE && cursor_row != ROWS - 1
}

fn lens_screen(f: &Fixture) -> termlens::Screen {
    let script = harnessed(f);
    let mut t = termlens::Terminal::builder()
        .size(COLS, ROWS)
        .timeout(SETTLE_CEILING)
        .args(["-c", script.as_str()])
        .spawn(f.shell)
        .unwrap_or_else(|e| panic!("{}: termlens spawn: {e}", f.name));
    t.wait_until(|s| settled(&s.row_text(ROWS - 1), s.cursor().0)).unwrap_or_else(|e| {
        panic!("{}: termlens never showed {DONE:?} within {SETTLE_CEILING:?}: {e}\n{}", f.name, t.screen().text())
    });
    t.screen()
}

fn kernel_screen(f: &Fixture) -> prova_terminal::Screen {
    let mut spec = SpawnSpec::new(vec![f.shell.into(), "-c".into(), harnessed(f)]);
    spec.cols = COLS;
    spec.rows = ROWS;
    let mut s = Session::spawn(&spec).unwrap_or_else(|e| panic!("{}: kernel spawn: {e}", f.name));
    // wait_until orders count / check / wait itself, woken on output, never a fixed poll. A
    // hand-rolled loop that checked the screen before reading the count lost a wakeup and sat out
    // each query program's 5 s life (the oracle took 40 s instead of 16).
    let screen = s
        .wait_until(SETTLE_CEILING, |frame| settled(frame.line(usize::from(ROWS - 1)), frame.cursor.0))
        .unwrap_or_else(|| {
            panic!("{}: the kernel never showed {DONE:?} within {SETTLE_CEILING:?}\n{}", f.name, s.screen().contents)
        });
    s.stop();
    screen
}

/// Every disagreement in the corpus, keyed `fixture/aspect`, with what each side said.
fn disagreements() -> BTreeMap<String, (Option<String>, Option<String>)> {
    let mut out = BTreeMap::new();
    for f in FIXTURES {
        let lens = lens_screen(f);
        let kernel = kernel_screen(f);
        for &p in f.probes {
            let (k, l) = (kernel_probe(&kernel, p), lens_probe(&lens, p));
            if k != l {
                out.insert(format!("{}/{}", f.name, p.key()), (k, l));
            }
        }
    }
    out
}

fn baseline() -> BTreeSet<String> {
    BASELINE.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from).collect()
}

#[test]
fn the_kernel_disagrees_with_termlens_only_where_the_baseline_admits() {
    let found = disagreements();
    let admitted = baseline();
    let new: Vec<String> = found
        .iter()
        .filter(|(k, _)| !admitted.contains(*k))
        .map(|(k, (kernel, lens))| format!("  {k}: kernel {kernel:?}, termlens {lens:?}"))
        .collect();
    let gone: Vec<&String> = admitted.iter().filter(|k| !found.contains_key(*k)).collect();
    assert!(
        new.is_empty() && gone.is_empty(),
        "the oracle ratchet moved ({} disagreements now, {} admitted in tests/oracle.baseline).\n\
         NEW — the kernel disagrees with termlens and the baseline does not admit it (a \
         regression to fix, or a new fixture's gap to admit deliberately):\n{}\n\
         GONE — listed but no longer disagreeing; remove them, the list only shrinks:\n{}",
        found.len(),
        admitted.len(),
        if new.is_empty() { "  (none)".to_string() } else { new.join("\n") },
        if gone.is_empty() {
            "  (none)".to_string()
        } else {
            gone.iter().map(|k| format!("  {k}")).collect::<Vec<_>>().join("\n")
        },
    );
}

/// The red row for settling on silence: a writer stalled longer than a quiet window must still be
/// read whole, on both sides. Agreement alone cannot catch it — both sides can read the same half.
#[test]
fn a_writer_stalled_mid_output_is_read_whole_on_both_sides() {
    let f = FIXTURES.iter().find(|f| f.name == "stalled_writer").expect("the stalled_writer fixture");
    let lens = lens_probe(&lens_screen(f), Text);
    let kernel = kernel_probe(&kernel_screen(f), Text);
    assert_eq!(lens.as_deref(), Some("before after"), "termlens settled before the writer finished");
    assert_eq!(kernel.as_deref(), Some("before after"), "the kernel settled before the writer finished");
}
