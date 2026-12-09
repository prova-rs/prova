#!/usr/bin/env bash
# release-notes.sh <previous-tag> <tag> [--issues]
#
# The notes for one release, from the commits between two tags: every change's subject, then the
# issues its commits close ("Fixes #N", "Closes #N", "Resolves #N", any tense or case). With
# --issues it prints only those issue numbers, one per line, for the release to comment on.
# The release workflow runs it; run it locally to preview the next release's notes:
#   scripts/release-notes.sh "$(git describe --tags --abbrev=0)" HEAD
set -euo pipefail
[[ $# -ge 2 ]] || { echo "usage: release-notes.sh <previous-tag> <tag> [--issues]" >&2; exit 2; }
range="$1..$2"

issues() {
  git log --format=%B "$range" \
    | grep -oiE '(^|[^[:alnum:]_])(fix(e[sd])?|close[sd]?|resolve[sd]?):? +#[0-9]+' \
    | grep -oE '[0-9]+$' | sort -un || true
}

if [[ ${3:-} == --issues ]]; then issues; exit 0; fi

echo "## Changes"
echo
git log --reverse --no-merges --format='- %s (%h)' "$range" | grep -vE '^- Release [0-9]' || true
fixed=$(issues)
if [[ -n $fixed ]]; then
  echo
  echo "## Issues fixed"
  echo
  for n in $fixed; do echo "- #$n"; done
fi
