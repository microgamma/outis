#!/usr/bin/env bash
# The protocol core for the web app: crates/outis-web → web/src/wasm (ignored
# by git). Needs wasm-pack (`cargo install wasm-pack`).
#
# Built for size: every byte is downloaded. Through the environment so the
# relay and TUI keep the workspace's release profile.
set -euo pipefail
cd "$(dirname "$0")/.."
export CARGO_PROFILE_RELEASE_LTO=true CARGO_PROFILE_RELEASE_OPT_LEVEL=z \
  CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 CARGO_PROFILE_RELEASE_PANIC=abort
wasm-pack build crates/outis-web --target web --release --out-dir ../../web/src/wasm --out-name outis "$@"
