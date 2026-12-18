#!/bin/bash

set -eo pipefail

export RUSTFLAGS=-Dwarnings
export DEFMT_LOG=trace
if [[ -z "${CARGO_TARGET_DIR}" ]]; then
    export CARGO_TARGET_DIR=target_ci
fi

TARGET="thumbv8m.main-none-eabihf"

FEATURE_COMBINATIONS=(
  "defmt"
  "non-secure"
)
cargo build --locked --release --manifest-path Cargo.toml --target "$TARGET"
for features in "${FEATURE_COMBINATIONS[@]}"; do
    cargo build --locked --release --manifest-path Cargo.toml \
        --target "$TARGET" --features "$features"
done
