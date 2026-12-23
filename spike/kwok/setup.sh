#!/usr/bin/env bash
# Installs kwok on `orbstack` ONLY, then 20 fake nodes + 5,000 pods in kommand-spike.
set -euo pipefail
cd "$(dirname "$0")"; . ./common.sh
guard
if kc get nodes -o jsonpath='{.items[*].spec.taints[*].key}' | grep -q disk-pressure; then
  echo "refus: un noeud orbstack a la taint disk-pressure (disque hote plein); liberer de la place d'abord." >&2; exit 1
fi
kc apply -f "$KWOK_BASE/kwok.yaml"
kc apply -f "$KWOK_BASE/stage-fast.yaml"
kc -n kube-system rollout status deploy/kwok-controller --timeout=120s
./pods.sh nodes | kc apply -f -
kc get ns "$NS" >/dev/null 2>&1 || kc create ns "$NS"
./pods.sh pods | kc apply -f - --server-side >/dev/null
echo "attente des pods Running..."
for _ in $(seq 1 120); do
  r=$(kc -n "$NS" get pods --field-selector=status.phase=Running --no-headers 2>/dev/null | wc -l | tr -d ' ')
  echo "running=$r"; [ "$r" -ge "$PODS" ] && break; sleep 5
done
[ "${r:-0}" -ge "$PODS" ] || { echo "echec: $r/$PODS pods Running" >&2; exit 1; }
