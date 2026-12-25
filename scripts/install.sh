#!/bin/sh
# Installs (or updates) Kommand on this Mac, built from source:
# - ~/Applications/Kommand.app, or /Applications/Kommand.app when there is one (or $KOMMAND_APP): scripts/bundle.sh;
# - ~/.config/kommand, the app home, and the LaunchAgent dev.kommand.kommandd: `kommandd setup`, which gives the
#   daemon this shell's KUBECONFIG and PATH (launchd gives neither: merged kubeconfigs and exec auth plugins need them).
# Run it again to update; scripts/check-bundle.sh checks the result.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
KHOME="$HOME/.config/kommand"
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
. "$here/scripts/install-lib.sh"
APP="${KOMMAND_APP:-$(app_path /Applications "$HOME/Applications")}"

die() { echo "install: $*" >&2; exit 1; }
step() { echo "==> $*"; }

[ "$(uname -s)" = Darwin ] || die "Kommand installs on macOS only."
# The whole new bundle is built next to the old one, then put in place by one rename (an atomic swap when
# one is there): a failure, or macOS refusing to touch the installed app (App Management), leaves the old
# bundle as it was, never half of each. A running Kommand or kommandd keeps its old files until it restarts.
STAGE_DIR="$(dirname "$APP")/.Kommand.new"
NEW="$STAGE_DIR/$(basename "$APP")"
rm -rf "$STAGE_DIR"
trap 'rm -rf "$STAGE_DIR"' EXIT
"$here/scripts/bundle.sh" "$NEW"
rc=0
python3 "$here/scripts/swap-bundle.py" "$NEW" "$APP" || rc=$?
if [ "$rc" -eq 3 ]; then
  die "macOS refuses to replace $APP. Allow your terminal in System Settings › Privacy & Security › App Management, then run scripts/install.sh again. The installed app was not changed."
elif [ "$rc" -ne 0 ]; then
  die "could not put $APP in place. The installed app was not changed."
fi
rm -rf "$STAGE_DIR" # the old bundle, swapped out
"$LSREGISTER" -f "$APP"

step "app home $KHOME, kommandd (launchd)"
TOML="$KHOME/kommandd/kommandd.toml"
# launchd ignores the login shell: pass its KUBECONFIG (merged files) and PATH (exec auth plugins: gcloud,
# asdf/mise shims, ~/.local/bin) to kommandd. This shell's own values (it ran ~/.zshrc, a login shell
# doesn't) complete them: KUBECONFIG when the login shell has none, PATH entries it lacks. Empty → left out.
agent_kubeconfig=$(login_env KUBECONFIG)
[ -n "$agent_kubeconfig" ] || agent_kubeconfig="${KUBECONFIG:-}"
agent_path=$(merge_path "$(login_env PATH)" "${PATH:-}")
set --
[ -z "$agent_kubeconfig" ] || set -- "$@" --env "KUBECONFIG=$agent_kubeconfig"
[ -z "$agent_path" ] || set -- "$@" --env "PATH=$agent_path"
echo "kommandd: KUBECONFIG=${agent_kubeconfig:-(default: ~/.kube/config)}"
"$APP/Contents/Resources/bin/kommandd" setup "$@"
# Once: one of them put back later is a choice
[ -e "$KHOME/.herdr-keys-dropped" ] || { drop_herdr_keys "$KHOME/keys.json" && : > "$KHOME/.herdr-keys-dropped"; } || echo "install: warning: herdr's own shortcuts not taken out of $KHOME/keys.json" >&2
add_key "$KHOME/keys.json" cmd-l kommand.sidebar || echo "install: warning: ⌘L (sidebar) not added to $KHOME/keys.json" >&2
add_key "$KHOME/keys.json" cmd-, kommand.settings || echo "install: warning: ⌘, (settings) not added to $KHOME/keys.json" >&2
add_key "$KHOME/keys.json" cmd-j kommand.terminal || echo "install: warning: ⌘J (terminal) not added to $KHOME/keys.json" >&2
# Once too: ⌘W no longer closes a page, ⌃⇥ goes from shell to shell, the terminal's history has keys
[ -e "$KHOME/.keyboard" ] || { new_keys "$KHOME/keys.json" "$here/defaults/keys.json" && : > "$KHOME/.keyboard"; } || echo "install: warning: the new shortcuts not added to $KHOME/keys.json" >&2
add_key "$KHOME/keys.json" cmd-shift-j kommand.terminals || echo "install: warning: ⌘⇧J (terminals) not added to $KHOME/keys.json" >&2
i=0
until "$APP/Contents/Resources/bin/kommandd" agent status >/dev/null 2>&1; do
  i=$((i + 1))
  [ "$i" -lt 20 ] || die "kommandd is not answering: see $KHOME/kommandd/logs/"
  sleep 1
done

echo
echo "Kommand installed: $APP"
if ! has_prod_cluster "$TOML"; then
  echo "Production contexts: kommandd.toml marks none (only those whose name contains 'prod' are by default)."
  echo "To mark one, add to $TOML:"
  echo
  echo "  [clusters.<context>]"
  echo "  prod = true"
  echo
  echo "then: launchctl kickstart -k gui/\$(id -u)/dev.kommand.kommandd"
fi
