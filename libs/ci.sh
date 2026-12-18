#!/bin/bash

set -eo pipefail

export RUSTFLAGS=-Dwarnings
export DEFMT_LOG=trace
if [[ -z "${CARGO_TARGET_DIR}" ]]; then
    export CARGO_TARGET_DIR=target_ci
fi

TARGET="thumbv8m.main-none-eabihf"

FEATURE_COMBINATIONS=(
  "mcxa5xx,mimxrt633s,defmt"
  "mcxa5xx,mimxrt633s,log"
  "mcxa5xx,mimxrt633s,defmt,non-secure"
  "mcxa5xx,mimxrt685s,defmt"
  "mcxa5xx,mimxrt685s,log"
  "mcxa5xx,mimxrt685s,defmt,non-secure"
)
for features in "${FEATURE_COMBINATIONS[@]}"; do
    DEFMT_LOG="off" cargo build --locked --manifest-path Cargo.toml \
        --target "$TARGET" --features "$features" --no-default-features
done

cargo test --locked --workspace --manifest-path Cargo.toml --target x86_64-unknown-linux-gnu --features "mimxrt633s" --exclude ec-slimloader-mcxa --exclude mcxa-security-provisioning --no-default-features
cargo test --locked --workspace --manifest-path Cargo.toml --target x86_64-unknown-linux-gnu --features "mimxrt685s" --exclude ec-slimloader-mcxa --exclude mcxa-security-provisioning --no-default-features
