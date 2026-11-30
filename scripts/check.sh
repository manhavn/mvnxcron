#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
cargo fmt --all
cargo check --all-targets
cargo test --all-targets
cargo clippy --all-targets
printf 'All local checks passed.\n'
