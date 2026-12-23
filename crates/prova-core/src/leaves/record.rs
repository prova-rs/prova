//! A run's record (docs/design/manifest.md#a-run-ends-what-it-started): what lets the next run on this host end what a
//! run left when nothing of it could, the reaper included. Written at the run's start, removed at its end, so a record
//! found is a run that never reached its end. The bytes and the judgement are here, pure; [`super::host`] reads the
//! host, and [`super`] writes and removes.
//!
//! - **One boot.** Nothing of a run outlives the host's boot, so a record of another boot is only removed. That is also
//!   why a record is written whole (temp, then rename) and never synced: a crash that would lose it ends the run's line
//!   with it.
//! - **A live runner's run is its own.** Its runner, by pid and identity, still running means the run is going on
//!   beside this one (two suites, a gate): never ended from here.
//! - **The line is found again, never kept.** A prior run's leftovers are those carrying its mark, and their line of
//!   descent ([`super::Known::survivors`]): a record names no pid to signal.

/// The record's schema: written first. A record of a higher one is refused by name and left in place.
pub(crate) const SCHEMA: u32 = 1;

/// A run, as its record keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Record {
    /// The run's mark ([`super::MARKS_ENV`]).
    pub run: String,
    /// The host's boot, as [`super::host::boot`] says it.
    pub boot: u64,
    /// The process that runs it, by pid and [`super::Proc::id`].
    pub runner_pid: i32,
    pub runner_id: u64,
}

/// What a record read says.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Read {
    pub record: Record,
    /// Keys this build doesn't know, skipped: a newer build's, within the same schema.
    pub skipped: Vec<String>,
}

impl Record {
    /// Its bytes, `schema` first.
    pub(crate) fn text(&self) -> String {
        format!(
            "schema = {SCHEMA}\nrun = \"{}\"\nboot = {}\nrunner_pid = {}\nrunner_id = {}\n",
            self.run, self.boot, self.runner_pid, self.runner_id
        )
    }

    /// Read `text`. A record with no schema line reads as schema 1.
    ///
    /// # Errors
    /// A higher schema, by name; a key whose value doesn't read; a key the record needs, missing.
    pub(crate) fn parse(text: &str) -> Result<Read, String> {
        let (mut run, mut boot, mut pid, mut id, mut skipped) = (None, None, None, None, Vec::new());
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let Some((key, value)) = line.split_once('=') else { return Err(format!("`{line}` is no key")) };
            let (key, value) = (key.trim(), value.trim());
            let number = || value.parse::<u64>().map_err(|_| format!("{key} = {value} is no number"));
            match key {
                "schema" => {
                    let schema = number()?;
                    if schema > u64::from(SCHEMA) {
                        return Err(format!("schema {schema} is a later build's: this one reads up to {SCHEMA}"));
                    }
                }
                "run" => run = Some(value.trim_matches('"').to_string()),
                "boot" => boot = Some(number()?),
                "runner_pid" => pid = Some(i32::try_from(number()?).map_err(|_| format!("runner_pid = {value}"))?),
                "runner_id" => id = Some(number()?),
                other => skipped.push(other.to_string()),
            }
        }
        let need = |name: &str| format!("the record holds no {name}");
        Ok(Read {
            record: Record {
                run: run.filter(|r| !r.is_empty()).ok_or_else(|| need("run"))?,
                boot: boot.ok_or_else(|| need("boot"))?,
                runner_pid: pid.ok_or_else(|| need("runner_pid"))?,
                runner_id: id.ok_or_else(|| need("runner_id"))?,
            },
            skipped,
        })
    }
}

/// What a prior run's record comes to, here and now.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Prior {
    /// Of another boot: nothing of it runs; remove the record.
    Gone,
    /// Its runner still runs: another run beside this one, never ended from here.
    Live,
    /// Its runner is gone and it never reached its end: end its line, then remove the record.
    Left,
}

/// Judge `record` on the host whose boot is `boot`, where `runner_id` is what its runner's pid is now (`None`: no such
/// process).
pub(crate) fn prior(record: &Record, boot: u64, runner_id: Option<u64>) -> Prior {
    if record.boot != boot {
        Prior::Gone
    } else if runner_id == Some(record.runner_id) {
        Prior::Live
    } else {
        Prior::Left
    }
}

#[cfg(test)]
#[path = "record_tests.rs"]
mod tests;
