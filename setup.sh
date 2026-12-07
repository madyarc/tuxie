#!/usr/bin/env bash
# Downloads the Vosk speech library (into ./vosk-lib), the small Vosk model
# that listens for the wake word (into ~/.local/share/tuxie/model), and the
# Whisper model that transcribes commands (into ~/.local/share/tuxie/whisper),
# and the Qwen 3 language model that understands free-form commands (into
# ~/.local/share/tuxie/brain), and a Piper voice for speech (into
# ~/.local/share/tuxie/voice). Run once before `cargo build`.
#
# To use a different Whisper model, set WHISPER_REPO to any Hugging Face
# Whisper repo with model.safetensors, e.g.:
#   rm -rf ~/.local/share/tuxie/whisper
#   WHISPER_REPO=openai/whisper-small.en ./setup.sh
set -euo pipefail

VOSK_VERSION=0.3.45
MODEL=vosk-model-small-en-us-0.15
HERE="$(cd "$(dirname "$0")" && pwd)"
MODEL_DIR="$HOME/.local/share/tuxie/model"
WHISPER_REPO="${WHISPER_REPO:-distil-whisper/distil-small.en}"
WHISPER_DIR="$HOME/.local/share/tuxie/whisper"
BRAIN_REPO="${BRAIN_REPO:-unsloth/Qwen3-1.7B-GGUF}"
BRAIN_FILE="${BRAIN_FILE:-Qwen3-1.7B-Q4_K_M.gguf}"
BRAIN_DIR="$HOME/.local/share/tuxie/brain"
# Piper voice for speech; browse others at https://huggingface.co/rhasspy/piper-voices
VOICE_PATH="${VOICE_PATH:-en/en_US/lessac/medium/en_US-lessac-medium}"
VOICE_DIR="$HOME/.local/share/tuxie/voice"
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

if [[ -f "$WHISPER_DIR/model.safetensors" ]]; then
  echo "Whisper model already present in $WHISPER_DIR"
else
  echo "Downloading Whisper model $WHISPER_REPO..."
  mkdir -p "$TMP/whisper"
  for f in config.json tokenizer.json model.safetensors; do
    curl -fL --progress-bar -o "$TMP/whisper/$f" "https://huggingface.co/$WHISPER_REPO/resolve/main/$f"
  done
  mkdir -p "$(dirname "$WHISPER_DIR")"
  mv "$TMP/whisper" "$WHISPER_DIR"
  echo "$WHISPER_REPO" > "$WHISPER_DIR/SOURCE"
fi

if [[ -f "$BRAIN_DIR/model.gguf" ]]; then
  echo "Language model already present in $BRAIN_DIR"
else
  echo "Downloading language model $BRAIN_REPO/$BRAIN_FILE (~1.1 GB)..."
  mkdir -p "$TMP/brain"
  curl -fL --progress-bar -o "$TMP/brain/model.gguf" "https://huggingface.co/$BRAIN_REPO/resolve/main/$BRAIN_FILE"
  mkdir -p "$(dirname "$BRAIN_DIR")"
  mv "$TMP/brain" "$BRAIN_DIR"
  echo "$BRAIN_REPO $BRAIN_FILE" > "$BRAIN_DIR/SOURCE"
fi

if [[ -f "$VOICE_DIR/voice.onnx" ]]; then
  echo "Voice already present in $VOICE_DIR"
else
  echo "Downloading Piper voice $VOICE_PATH (~60 MB)..."
  mkdir -p "$TMP/voice"
  curl -fL --progress-bar -o "$TMP/voice/voice.onnx" "https://huggingface.co/rhasspy/piper-voices/resolve/main/$VOICE_PATH.onnx"
  curl -fL --progress-bar -o "$TMP/voice/voice.onnx.json" "https://huggingface.co/rhasspy/piper-voices/resolve/main/$VOICE_PATH.onnx.json"
  mkdir -p "$(dirname "$VOICE_DIR")"
  mv "$TMP/voice" "$VOICE_DIR"
  echo "rhasspy/piper-voices $VOICE_PATH" > "$VOICE_DIR/SOURCE"
fi

missing=()
# llama.cpp is compiled from source: it needs CMake, a C++ compiler, and
# clang (bindgen uses libclang and clang's built-in headers).
command -v cmake >/dev/null || missing+=("cmake")
command -v g++ >/dev/null || command -v clang++ >/dev/null || missing+=("gcc-c++")
ls /usr/lib*/clang/*/include/stdbool.h >/dev/null 2>&1 || missing+=("clang")
command -v arecord >/dev/null || command -v pw-record >/dev/null || missing+=("alsa-utils (arecord)")
command -v espeak-ng >/dev/null || command -v espeak >/dev/null || command -v spd-say >/dev/null || missing+=("espeak-ng")
command -v cargo >/dev/null || [[ -x "$HOME/.cargo/bin/cargo" ]] || missing+=("Rust (https://rustup.rs)")
if (( ${#missing[@]} )); then
  echo
  echo "Still needed: ${missing[*]}"
  echo "On Fedora:  sudo dnf install alsa-utils espeak-ng cmake gcc-c++ clang"
fi

echo
echo "Done. Build and run with:  cargo run --release"
