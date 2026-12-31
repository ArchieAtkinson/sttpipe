#!/usr/bin/env bash
# Check that a release tag matches the workspace package version.
# Usage: scripts/check-release-version.sh vX.Y.Z
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: $0 vX.Y.Z" >&2
  exit 2
fi

tag=$1
if [[ ! "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$ ]]; then
  echo "release tag must look like vX.Y.Z: $tag" >&2
  exit 1
fi

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
versions=$(cargo metadata --locked --manifest-path "$root/native/Cargo.toml" --format-version 1 \
  | jq -r '.packages[] | select(.source == null) | .version' | sort -u)
count=$(printf '%s\n' "$versions" | sed '/^$/d' | wc -l | tr -d ' ')
expected=${tag#v}
if [ "$count" -ne 1 ]; then
  echo "workspace packages disagree on version: $versions" >&2
  exit 1
fi
if [ "$versions" != "$expected" ]; then
  echo "tag $tag does not match workspace version $versions" >&2
  exit 1
fi
echo "$expected"
