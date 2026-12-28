#!/bin/sh
# 네트워크 없이 형식, 린트, 테스트를 확인한다.
set -eu
cd "$(dirname "$0")"
export CARGO_NET_OFFLINE=true
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
