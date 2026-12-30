#!/usr/bin/env bash
# Builds `kirja-model`, which runs the language model, and copies it next to the desktop app in
# `target/debug` and `target/release`. See model-helper/README.md.
set -euo pipefail
cd "$(dirname "$0")/../model-helper"

if ! command -v cmake >/dev/null; then
  echo "CMake is missing. On Ubuntu: sudo apt install cmake clang" >&2
  exit 1
fi
# RUSTFLAGS would replace the processor features in .cargo/config.toml.
unset RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_TARGET CARGO_TARGET_DIR
cargo build --release --locked

suffix=""
[[ -f target/release/kirja-model.exe ]] && suffix=".exe"
for dir in ../target/debug ../target/release; do
  mkdir -p "$dir"
  # A running helper can't be overwritten, but it can be replaced.
  cp "target/release/kirja-model$suffix" "$dir/kirja-model$suffix.new"
  mv -f "$dir/kirja-model$suffix.new" "$dir/kirja-model$suffix"
done
echo "Built target/{debug,release}/kirja-model$suffix"
