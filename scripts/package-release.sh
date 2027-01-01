#!/usr/bin/env bash
# Package the static musl release tarball and checksums from built binaries.
# Usage: scripts/package-release.sh VERSION TARGET OUTDIR STTPIPE WORKER
set -euo pipefail

if [ "$#" -ne 5 ]; then
  echo "usage: $0 VERSION TARGET OUTDIR STTPIPE WORKER" >&2
  exit 2
fi

version=$1
target=$2
outdir=$3
bridge=$4
worker=$5
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

for bin in "$bridge" "$worker"; do
  if [ ! -x "$bin" ]; then
    echo "not an executable file: $bin" >&2
    exit 1
  fi
done

mkdir -p "$outdir"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

main_name="sttpipe-v${version}-${target}"
main="$work/$main_name"
mkdir -p "$main/bin" "$main/docs"
cp "$bridge" "$main/bin/sttpipe"
cp "$worker" "$main/bin/sttpipe-worker"
cp "$root/README.md" "$root/LICENSE-MIT" "$root/LICENSE-APACHE" "$main/"
cp "$root/docs/api.md" "$root/docs/architecture.md" "$root/docs/design.md" \
  "$root/docs/protocol.md" "$main/docs/"
cp -R "$root/plugins" "$main/plugins"

tar -C "$work" -czf "$outdir/$main_name.tar.gz" "$main_name"
(cd "$outdir" && sha256sum "$main_name.tar.gz" > SHA256SUMS)

echo "wrote $outdir/$main_name.tar.gz"
echo "wrote $outdir/SHA256SUMS"
