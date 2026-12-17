#!/usr/bin/env bash
# Writes <version> over each "next" row of library/since.toml: prepare-release runs it in the release
# commit, so an API added since the last release is stamped with the release that ships it. A table
# with no "next" row is left as it is, so a rerun changes nothing.
#
# usage: scripts/since-release.sh <version> [<since.toml>]
set -euo pipefail
version="${1:?usage: since-release.sh <version> [<since.toml>]}"
table="${2:-library/since.toml}"
stamped="$(mktemp)"
sed -E "s/^(\"[^\"]+\"[[:space:]]*=[[:space:]]*)\"next\"([[:space:]]*)\$/\\1\"${version}\"\\2/" "$table" > "$stamped"
cmp -s "$stamped" "$table" || cat "$stamped" > "$table"
rm -f "$stamped"
