#!/usr/bin/env bash
# Build and package the release artifacts for one target.
# Usage: scripts/build-release.sh VERSION TARGET OUTDIR
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: $0 VERSION TARGET OUTDIR" >&2
  exit 2
fi

version=$1
target=$2
outdir=$3
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
manifest="$root/native/Cargo.toml"
bin_dir="$root/native/target/$target/release"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cargo build --release --locked --target "$target" --manifest-path "$manifest" \
  -p sttpipe -p sttpipe-worker
# The Vulkan build overwrites the worker binary; keep the CPU one first.
cp "$bin_dir/sttpipe-worker" "$work/sttpipe-worker-cpu"
cargo build --release --locked --target "$target" --manifest-path "$manifest" \
  -p sttpipe-worker --features vulkan

"$root/scripts/package-release.sh" "$version" "$target" "$outdir" \
  "$bin_dir/sttpipe" "$work/sttpipe-worker-cpu" \
  "$bin_dir/sttpipe-worker"
