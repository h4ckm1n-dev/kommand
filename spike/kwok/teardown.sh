#!/usr/bin/env bash
# Removes kommand-spike, the fake nodes and the kwok controller (orbstack only).
set -euo pipefail
cd "$(dirname "$0")"; . ./common.sh
guard
kc delete ns "$NS" --ignore-not-found --timeout=600s
kc delete node -l type=kwok --ignore-not-found
kc delete -f "$KWOK_BASE/stage-fast.yaml" --ignore-not-found
kc delete -f "$KWOK_BASE/kwok.yaml" --ignore-not-found
