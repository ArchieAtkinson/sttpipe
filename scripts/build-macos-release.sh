#!/usr/bin/env bash
# Build and package the macOS release artifacts for one target triple.
# Usage: scripts/build-macos-release.sh VERSION TARGET OUTDIR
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

case "$target" in
  aarch64-apple-darwin|x86_64-apple-darwin) ;;
  *)
    echo "unsupported macOS target: $target" >&2
    exit 2
    ;;
esac

cargo build --release --locked --manifest-path "$manifest" --target "$target" \
  -p sttpipe -p sttpipe-worker

bin_dir="$root/native/target/$target/release"
bridge="$bin_dir/sttpipe"
typer="$bin_dir/sttpipe-type"
worker="$bin_dir/sttpipe-worker"

for bin in "$bridge" "$typer" "$worker"; do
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
cp "$typer" "$main/bin/sttpipe-type"
cp "$worker" "$main/bin/sttpipe-worker"
cp "$root/README.md" "$root/LICENSE-MIT" "$root/LICENSE-APACHE" "$main/"
cp "$root/docs/api.md" "$root/docs/architecture.md" "$root/docs/design.md" \
  "$root/docs/protocol.md" "$main/docs/"
cp -R "$root/plugins" "$main/plugins"

tar -C "$work" -czf "$outdir/$main_name.tar.gz" "$main_name"
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$outdir" && sha256sum "$main_name.tar.gz" > SHA256SUMS)
else
  (cd "$outdir" && shasum -a 256 "$main_name.tar.gz" > SHA256SUMS)
fi

echo "wrote $outdir/$main_name.tar.gz"
echo "wrote $outdir/SHA256SUMS"
