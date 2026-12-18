//! How a slow run narrates a long command: its command word and the words that say what it does.

/// `full` is the command's display name (cut at the fit); `words`, its words. When the display name was not cut, it
/// is said whole.
pub(super) fn narrated(full: String, words: &[String]) -> String {
    const MAX: usize = 60;
    if !full.ends_with('…') {
        return full;
    }
    let Some((cmd, rest)) = words.split_first() else { return full };
    let mut said = vec![cmd.clone()];
    // Options elided since the last word said: one `…` stands for each run of them.
    let mut pending = false;
    let mut kept = 0;
    let mut i = 0;
    while i < rest.len() {
        let w = &rest[i];
        if w.starts_with('-') && w.len() > 1 {
            pending = true;
            // `--name value` or `-n value`: the word after may be its value, and narration keeps no value it was
            // handed. A boolean option that takes the next word instead leaves too little, and falls back below.
            let long = w.starts_with("--") && !w.contains('=') && w.len() > 2;
            let short = w.len() == 2 && w.chars().nth(1).is_some_and(|c| c.is_ascii_alphabetic());
            let takes_value = long || short;
            if takes_value && rest.get(i + 1).is_some_and(|v| !v.starts_with('-')) {
                i += 1;
            }
        } else {
            if std::mem::take(&mut pending) {
                said.push("…".to_string());
            }
            said.push(w.clone());
            kept += 1;
        }
        i += 1;
    }
    if pending {
        said.push("…".to_string());
    }
    // Fewer than two words of what it does: a boolean flag may have taken the subcommand as its value, so the
    // line says more, with no value narration elides.
    if kept < 2 {
        return cut(&unvalued(cmd, rest), MAX);
    }
    cut(&said.join(" "), MAX)
}

/// The command's words with every value narration never keeps said as `…`: a short option's value, a `--name=value`'s,
/// and a long option's next word when a space, `:` or `=` says it is a value. A bare word after a long option stays,
/// since it may be the subcommand a boolean flag precedes.
fn unvalued(cmd: &str, rest: &[String]) -> String {
    let mut out = vec![cmd.to_string()];
    let mut i = 0;
    while i < rest.len() {
        let w = &rest[i];
        let short = w.len() == 2 && w.starts_with('-') && w.chars().nth(1).is_some_and(|c| c.is_ascii_alphabetic());
        match w.split_once('=') {
            Some((name, _)) if w.starts_with("--") => out.push(format!("{name}=…")),
            _ => out.push(w.clone()),
        }
        let long = w.starts_with("--") && w.len() > 2 && !w.contains('=');
        let next = rest.get(i + 1).filter(|v| !v.starts_with('-'));
        // A short option's next word is its value; a long option's is, when it can't be a subcommand.
        if next.is_some_and(|v| short || (long && v.contains([' ', ':', '=']))) {
            out.push("…".to_string());
            i += 1;
        }
        i += 1;
    }
    out.join(" ")
}

fn cut(line: &str, max: usize) -> String {
    if line.chars().count() <= max {
        return line.to_string();
    }
    let head: String = line.chars().take(max - 1).collect();
    format!("{head}…")
}

#[cfg(test)]
mod tests {
    use super::super::CommandSpec;

    fn said(argv: &[&str]) -> String {
        CommandSpec::Argv(argv.iter().map(|a| (*a).to_string()).collect()).narrated_name()
    }

    /// The field report (prova-ec2): leading options filled the whole line, so the narration never reached what
    /// the call does.
    #[test]
    fn a_long_command_keeps_what_it_does_and_elides_its_options() {
        let line = said(&[
            "aws",
            "--profile",
            "sandbox-admin",
            "--region",
            "us-west-2",
            "ec2",
            "describe-instances",
            "--instance-ids",
            "i-0123456789abcdef0",
        ]);
        assert_eq!(line, "aws … ec2 describe-instances …");
    }

    /// A short option's value is elided as a long one's is: narration keeps what the call does, never what it was
    /// handed (`-H` carries a header, often a credential).
    #[test]
    fn a_short_options_value_is_elided_too() {
        let line = said(&[
            "gh",
            "api",
            "-H",
            "Authorization: Bearer abcdefghijklmnopqrstuvwxyz",
            "-X",
            "POST",
            "repos/o/r/issues",
        ]);
        assert_eq!(line, "gh api … repos/o/r/issues");
    }

    /// Too little left to narrate falls back to the line, but never to a value narration elides: a short option's
    /// value and a `--name=value`'s are `…` there too, while a long option's next word stays (it may be the subcommand
    /// a boolean flag would otherwise hide).
    #[test]
    fn the_fallback_shows_no_value_narration_elides() {
        let line =
            said(&["curl", "-s", "-H", "Authorization: Bearer abcdefghijklmnopqrstuvwxyz", "https://example.test/v1"]);
        assert_eq!(line, "curl -s -H … https://example.test/v1");
        let line =
            said(&["curl", "--header=Authorization: Bearer abcdefghijklmnopqrstuvwxyz", "https://example.test/v1"]);
        assert_eq!(line, "curl --header=… https://example.test/v1");
        // A long option's next word stays when it may be a subcommand (a bare word), and is elided when it can only be
        // a value: a space, a `:` or an `=` in it (a header, a key=value).
        let line =
            said(&["curl", "--header", "Authorization: Bearer abcdefghijklmnopqrstuvwxyz", "https://example.test/v1"]);
        assert_eq!(line, "curl --header … https://example.test/v1");
        let long = "x".repeat(70);
        let line = said(&["kubectl", "--context", "a:b", &long]);
        assert!(line.starts_with("kubectl --context … xxx"), "{line}");
    }

    #[test]
    fn a_command_that_fits_is_said_whole() {
        assert_eq!(said(&["aws", "--region", "r", "s3", "ls"]), "aws --region r s3 ls");
    }

    /// A boolean flag before the subcommand reads as an option with a value, so too little is left: the cut line,
    /// as before, rather than a narration that hides the subcommand.
    #[test]
    fn too_little_left_falls_back_to_the_cut_line() {
        let long = "x".repeat(70);
        let line = said(&["git", "--no-pager", "log", &long]);
        assert!(line.starts_with("git --no-pager log"), "{line}");
    }
}
