//! The rows of `library/since.toml` a release has yet to stamp: shared by build.rs, which refuses a
//! release build that would ship one, and by help.rs, which reads the table. No dependencies, so the
//! build script can include it as it is.

/// Each `"<name>" = "next"` row, by name, in file order: an API added since the last release whose
/// version prepare-release has not yet written.
pub fn unreleased(table: &str) -> Vec<String> {
    table
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            let key = key.trim().strip_prefix('"')?.strip_suffix('"')?;
            (value.trim() == "\"next\"").then(|| key.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_planted_next_row_is_named_and_a_stamped_table_has_none() {
        let planted = "[since]\n\"shell.run\" = \"0.1.0\"\n\"junit.claims\" = \"next\"\n[stubbed]\n\"Context:manage\" = \"next\"\n";
        assert_eq!(unreleased(planted), vec!["junit.claims".to_string(), "Context:manage".to_string()]);
        assert!(unreleased("[since]\n\"shell.run\" = \"0.1.0\"\n").is_empty());
        // A comment that says "next" is not a row.
        assert!(unreleased("# a new API's row is \"next\"\n").is_empty());
    }
}
