#!/usr/bin/env bash
# Latency bench against the kwok spike: needs `spike/kwok/setup.sh` done (orbstack, 5,000 pods).
# Runs kommandd (release) in the foreground with a temp home and a test token (KOMMANDD_TOKEN,
# never the Keychain), on 127.0.0.1:47391.
set -euo pipefail
cd "$(dirname "$0")/.."; . spike/kwok/common.sh; guard
cargo build --release -p kommandd --features test-token
home=$(mktemp -d)
printf 'listen = "127.0.0.1:47391"\nhome = "%s"\n' "$home" > "$home/kommandd.toml"
export KOMMANDD_TOKEN="spike-$(openssl rand -hex 8)"
OUT="${OUT:-$PWD/spike/bench-result.json}" exec python3 spike/bench.py target/release/kommandd "$home/kommandd.toml"
