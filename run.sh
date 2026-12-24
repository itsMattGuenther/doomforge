#!/bin/sh
# Builds DOOMFORGE when the code changed, then starts it. Your own tracks go in music/.
cd "$(dirname "$0")" || exit 1
cargo build --release --quiet && exec ./target/release/doomforge --music "$PWD/music" "$@"
