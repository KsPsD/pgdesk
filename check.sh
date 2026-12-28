#!/bin/sh
# 형식, 린트, 테스트를 확인한다.
set -eu
cd "$(dirname "$0")"
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
