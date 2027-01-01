#!/usr/bin/env bash
# Build fully static x86_64 musl binaries for sttpipe and the CPU-only worker.
#
# Needs zig (provides the musl C/C++ toolchain and linker), a Rust compiler,
# and the Rust library source tree (RUST_LIB_SRC, exposed by the Nix dev shell).
# The Rust standard library is compiled for musl with `-Z build-std` using a
# temporary sysroot under native/target.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
manifest="$root/native/Cargo.toml"
target=${STATIC_TARGET:-x86_64-unknown-linux-musl}
zig_target=${target/-unknown-/-}
zig=${ZIG:-zig}
cargo=${CARGO:-$(command -v cargo)}
rustc_real=${RUSTC_REAL:-$(command -v rustc)}

if ! command -v "$zig" >/dev/null 2>&1; then
  echo "error: zig not found (set ZIG or enter the Nix dev shell)" >&2
  exit 1
fi
if [ -z "${RUST_LIB_SRC:-}" ] || [ ! -f "$RUST_LIB_SRC/Cargo.lock" ]; then
  echo "error: RUST_LIB_SRC must point at the Rust library source tree (contains Cargo.lock, core, std, ...)" >&2
  exit 1
fi
if [ ! -x "$rustc_real" ]; then
  echo "error: rustc not found at $rustc_real" >&2
  exit 1
fi

real_sysroot=$("$rustc_real" --print sysroot)
if [ ! -x "$real_sysroot/bin/rustc" ]; then
  echo "error: rustc sysroot at $real_sysroot has no bin/rustc" >&2
  exit 1
fi

work="$root/native/target"
sysroot="$work/musl-sysroot"
bin="$work/musl-bin"
rm -rf "$sysroot" "$bin"
mkdir -p "$sysroot/bin" "$sysroot/lib/rustlib/src/rust" "$bin"

for f in "$real_sysroot"/bin/*; do
  ln -s "$f" "$sysroot/bin/"
done
for f in "$real_sysroot"/lib/*; do
  [ "$(basename "$f")" = rustlib ] && continue
  ln -s "$f" "$sysroot/lib/"
done
for f in "$real_sysroot"/lib/rustlib/*; do
  [ "$(basename "$f")" = src ] && continue
  ln -s "$f" "$sysroot/lib/rustlib/"
done
ln -s "$RUST_LIB_SRC" "$sysroot/lib/rustlib/src/rust/library"

cat > "$bin/rustc-musl" <<EOF
#!/bin/sh
exec "$real_sysroot/bin/rustc" --sysroot "$sysroot" "\$@"
EOF

# cc-rs passes Rust target triples via --target; Zig wants x86_64-linux-musl.
write_zig_wrapper() {
  local path=$1 driver=$2
  cat > "$path" <<EOF
#!/usr/bin/env bash
args=()
skip=0
for a in "\$@"; do
  if [ "\$skip" = 1 ]; then skip=0; continue; fi
  case "\$a" in
    --target=*) continue ;;
    --target) skip=1; continue ;;
  esac
  args+=("\$a")
done
exec "$zig" $driver -target "$zig_target" "\${args[@]}"
EOF
}
write_zig_wrapper "$bin/zigcc" cc
write_zig_wrapper "$bin/zigcxx" c++
chmod +x "$bin/rustc-musl" "$bin/zigcc" "$bin/zigcxx"

target_env=$(printf '%s' "$target" | tr '[:lower:]-' '[:upper:]_')
rustflags_var="CARGO_TARGET_${target_env}_RUSTFLAGS"

build() {
  local package=$1 linker=$2
  env \
    "RUSTC=$bin/rustc-musl" \
    "RUSTC_BOOTSTRAP=1" \
    "${rustflags_var}=-C link-self-contained=no" \
    "CARGO_TARGET_${target_env}_LINKER=$linker" \
    "CC_${target//-/_}=$bin/zigcc" \
    "CXX_${target//-/_}=$bin/zigcxx" \
    "CC=$bin/zigcc" \
    "CXX=$bin/zigcxx" \
    "TRANSCRIBE_CMAKE_ARGS=-DCMAKE_C_COMPILER=$bin/zigcc -DCMAKE_CXX_COMPILER=$bin/zigcxx" \
    "$cargo" -Z build-std build --release --locked --manifest-path "$manifest" \
      --target "$target" -p "$package"
}

build sttpipe "$bin/zigcc"
build sttpipe-worker "$bin/zigcxx"

out="$work/$target/release"
for name in sttpipe sttpipe-worker; do
  binary="$out/$name"
  if ! file "$binary" | grep -q 'statically linked'; then
    echo "error: $binary is not a static binary" >&2
    exit 1
  fi
  echo "built $binary"
done
