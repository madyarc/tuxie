#!/usr/bin/env bash
# Downloads the Vosk speech library (into ./vosk-lib) and a small English
# speech model (into ~/.local/share/tuxie/model). Run once before `cargo build`.
set -euo pipefail

VOSK_VERSION=0.3.45
MODEL=vosk-model-small-en-us-0.15
HERE="$(cd "$(dirname "$0")" && pwd)"
MODEL_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/tuxie/model"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

case "$(uname -m)" in
  x86_64)  ARCH=x86_64 ;;
  aarch64) ARCH=aarch64 ;;
  *) echo "Unsupported CPU architecture: $(uname -m)" >&2; exit 1 ;;
esac

if [[ -f "$HERE/vosk-lib/libvosk.so" ]]; then
  echo "Vosk library already present in $HERE/vosk-lib"
else
  echo "Downloading Vosk library $VOSK_VERSION ($ARCH)..."
  curl -fL --progress-bar -o "$TMP/vosk.zip" \
    "https://github.com/alphacep/vosk-api/releases/download/v$VOSK_VERSION/vosk-linux-$ARCH-$VOSK_VERSION.zip"
  unzip -q "$TMP/vosk.zip" -d "$TMP"
  mkdir -p "$HERE/vosk-lib"
  cp "$TMP/vosk-linux-$ARCH-$VOSK_VERSION/"* "$HERE/vosk-lib/"
fi

if [[ -d "$MODEL_DIR" ]]; then
  echo "Speech model already present in $MODEL_DIR"
else
  echo "Downloading speech model $MODEL (~40 MB)..."
  curl -fL --progress-bar -o "$TMP/model.zip" "https://alphacephei.com/vosk/models/$MODEL.zip"
  unzip -q "$TMP/model.zip" -d "$TMP"
  mkdir -p "$(dirname "$MODEL_DIR")"
  mv "$TMP/$MODEL" "$MODEL_DIR"
fi

missing=()
command -v arecord >/dev/null || command -v pw-record >/dev/null || missing+=("alsa-utils (arecord)")
command -v espeak-ng >/dev/null || command -v espeak >/dev/null || command -v spd-say >/dev/null || missing+=("espeak-ng")
command -v cargo >/dev/null || missing+=("Rust (https://rustup.rs)")
if (( ${#missing[@]} )); then
  echo
  echo "Still needed: ${missing[*]}"
fi

echo
echo "Done. Build and run with:  cargo run --release"
