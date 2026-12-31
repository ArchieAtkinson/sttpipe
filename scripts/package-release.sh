#!/usr/bin/env bash
# Package release tarballs and checksums from built binaries.
# Usage: scripts/package-release.sh VERSION TARGET OUTDIR BRIDGE CPU_WORKER VULKAN_WORKER
set -euo pipefail

if [ "$#" -ne 6 ]; then
  echo "usage: $0 VERSION TARGET OUTDIR BRIDGE CPU_WORKER VULKAN_WORKER" >&2
  exit 2
fi

version=$1
target=$2
outdir=$3
bridge=$4
cpu_worker=$5
vulkan_worker=$6
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

for bin in "$bridge" "$cpu_worker" "$vulkan_worker"; do
  if [ ! -x "$bin" ]; then
    echo "not an executable file: $bin" >&2
    exit 1
  fi
done

mkdir -p "$outdir"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

main_name="voice-bridge-v${version}-${target}"
vulkan_name="voice-bridge-stt-worker-v${version}-${target}-vulkan"

main="$work/$main_name"
mkdir -p "$main/bin" "$main/docs"
cp "$bridge" "$main/bin/voice-bridge"
cp "$cpu_worker" "$main/bin/voice-bridge-stt-worker"
cp "$root/README.md" "$root/LICENSE-MIT" "$root/LICENSE-APACHE" "$main/"
cp "$root/docs/api.md" "$root/docs/architecture.md" "$root/docs/protocol.md" "$main/docs/"
cp -R "$root/plugins" "$main/plugins"

vulkan="$work/$vulkan_name"
mkdir -p "$vulkan/bin"
cp "$vulkan_worker" "$vulkan/bin/voice-bridge-stt-worker"
cp "$root/README.md" "$root/LICENSE-MIT" "$root/LICENSE-APACHE" "$vulkan/"

tar -C "$work" -czf "$outdir/$main_name.tar.gz" "$main_name"
tar -C "$work" -czf "$outdir/$vulkan_name.tar.gz" "$vulkan_name"
(cd "$outdir" && sha256sum "$main_name.tar.gz" "$vulkan_name.tar.gz" > SHA256SUMS)

echo "wrote $outdir/$main_name.tar.gz"
echo "wrote $outdir/$vulkan_name.tar.gz"
echo "wrote $outdir/SHA256SUMS"
