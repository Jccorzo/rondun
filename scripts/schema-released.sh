#!/bin/sh
# Refuses a release whose store isn't written down as released:
#
#   scripts/schema-released.sh
#
# crates/store/src/schema.rs has the store's version (VERSION) and the versions that releases have
# made (RELEASED). The commit of a release whose store has a new version adds it to RELEASED.
# Without it the released program compares the tables of its own stores as if a test build had made
# them, and every later build does the same. scripts/release-local.sh and release.yml run this. It
# builds and writes nothing.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
schema="$root/crates/store/src/schema.rs"
die() { printf 'schema-released: %s\n' "$*" >&2; exit 1; }

version=$(sed -n 's/^pub const VERSION: i64 = \([0-9][0-9]*\);$/\1/p' "$schema")
# The list may take several lines. Its last number is the newest.
released=$(tr '\n' ' ' < "$schema" |
  sed -n 's/.* pub const RELEASED: &\[i64\] = &\[\([0-9, ]*\)\];.*/\1/p' |
  tr -cs '0-9' '\n' | sed '/^$/d' | tail -n 1)
if [ -z "$version" ] || [ -z "$released" ]; then
  die "can't find VERSION or RELEASED in $schema"
fi
[ "$released" = "$version" ] || die "the store's version is $version, and the newest one in RELEASED is \
$released. Add $version to RELEASED in crates/store/src/schema.rs, in the commit of the release \
(docs/owner-steps.md, \"Releases\")"
