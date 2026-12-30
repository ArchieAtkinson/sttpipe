#!/usr/bin/env bash
set -euo pipefail

MODEL=sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8
URL="https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/${MODEL}.tar.bz2"
DEST="${XDG_DATA_HOME:-$HOME/.local/share}/voice-bridge/models"

mkdir -p "$DEST"
echo "Downloading ${MODEL}..."
curl -fsSL "$URL" | tar -xj -C "$DEST"
echo "Extracted to ${DEST}/${MODEL}"
