#!/usr/bin/env bash
# Generates the fake nodes + pods manifests (YAML on stdout).
# usage: pods.sh nodes | pods [shard]
set -euo pipefail
cd "$(dirname "$0")"; . ./common.sh
case "${1:-}" in
nodes)
  for i in $(seq 1 "$NODES"); do
    n=$(printf 'kwok-node-%02d' "$i")
    cat <<Y
---
apiVersion: v1
kind: Node
metadata:
  name: $n
  annotations:
    node.alpha.kubernetes.io/ttl: "0"
    kwok.x-k8s.io/node: fake
  labels:
    type: kwok
    kubernetes.io/hostname: $n
    kubernetes.io/os: linux
    kubernetes.io/arch: arm64
    kubernetes.io/role: agent
spec:
  taints:
  - key: kwok.x-k8s.io/node
    value: fake
    effect: NoSchedule
status:
  allocatable: {cpu: "32", memory: 256Gi, pods: "1000"}
  capacity: {cpu: "32", memory: 256Gi, pods: "1000"}
  nodeInfo: {architecture: arm64, kubeletVersion: fake, operatingSystem: linux, osImage: kwok, containerRuntimeVersion: kwok://fake, kernelVersion: kwok, kubeProxyVersion: fake}
  phase: Running
Y
  done ;;
pods)
  for i in $(seq 1 "$PODS"); do
    if [ -n "${2:-}" ] && [ $(( i % 10 )) -ne "$2" ]; then continue; fi
    n=$(printf 'kwok-node-%02d' $(( (i % NODES) + 1 )))
    cat <<Y
---
apiVersion: v1
kind: Pod
metadata:
  name: $(printf 'spike-%05d' "$i")
  namespace: $NS
  labels: {app: spike, shard: "$(( i % 10 ))"}
spec:
  nodeName: $n
  nodeSelector: {type: kwok}
  tolerations:
  - {key: kwok.x-k8s.io/node, operator: Exists, effect: NoSchedule}
  containers:
  - {name: c, image: fake}
Y
  done ;;
*) echo "usage: $0 nodes|pods" >&2; exit 2 ;;
esac
