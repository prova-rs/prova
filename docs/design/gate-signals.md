# What a gate reads without opening the log

A required check (a branch ruleset, Herald, a compliance policy) acts on a run's exit code and its
record. Two signals let it do so without reading the console: whose fault a red is, and which commit
the run was for.

## An infra-only run is the host's

<!-- claim: infra-only-exit -->
A run whose every failure is infra (`prova.infra`, typed by its cause, never inferred from text) and
in which nothing flaked exits 2, the host's code, and says `infra: rerun` with each failure's path
and cause. One failure of any other kind beside it keeps the run red, exit 1, with no rerun advice:
the host's failure never hides the change's.

## The record names its commit

<!-- claim: record-commit -->
The run record carries `commit`, so an auditor joins a record to its pull request without
recomputing the tree. On a GitHub `pull_request` or `pull_request_target` event it is the pull
request's head (`GITHUB_SHA` is the merge commit there); otherwise `GITHUB_SHA`; outside CI, the
working copy's commit, only when the working copy is clean, since a dirty one holds bytes no commit
does. Absent when none is known. The field is optional: an older reader ignores it.
