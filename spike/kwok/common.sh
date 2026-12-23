# Shared guard: the spike only ever touches the `orbstack` context.
CTX=orbstack
KWOK_VERSION=v0.8.0
KWOK_BASE="https://github.com/kubernetes-sigs/kwok/releases/download/${KWOK_VERSION}"
NS=kommand-spike
NODES=20
PODS=5000

guard() {
  local cur
  cur=$(kubectl config current-context 2>/dev/null || true)
  if [ "$cur" != "$CTX" ]; then
    echo "refus: current-context est '$cur', pas '$CTX'. Aucune action." >&2
    exit 1
  fi
}
kc() { kubectl --context "$CTX" "$@"; }
