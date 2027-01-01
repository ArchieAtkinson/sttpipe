#!/usr/bin/env bash
# Build and package the Linux x86_64 static musl release artifacts.
# Usage: scripts/build-release.sh VERSION OUTDIR
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: $0 VERSION OUTDIR" >&2
  exit 2
fi

version=$1
outdir=$2
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
target=${STATIC_TARGET:-x86_64-unknown-linux-musl}

"$root/scripts/build-static-musl.sh"
bin_dir="$root/native/target/$target/release"
"$root/scripts/package-release.sh" "$version" "$target" "$outdir" \
  "$bin_dir/sttpipe" "$bin_dir/sttpipe-worker"
