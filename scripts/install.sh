#!/bin/sh
# Installs (or updates) Kommand on this Mac:
# - ~/Applications/Kommand.app, or /Applications/Kommand.app when there is one (or $KOMMAND_APP): herdr-app built from tag v0.1.18 plus app/patches (never a release build:
#   no self-update, no telemetry) as Contents/MacOS/Kommand, and kommandd in Contents/Resources/bin;
# - ~/.config/kommand, the app home: the kommand mod, layout and theme, settings.json and keys.json (kept if
#   present), kommandd/kommandd.toml (a commented template, kept if present);
# - the LaunchAgent dev.kommand.kommandd, running the bundle's kommandd with the login shell's KUBECONFIG
#   and PATH (launchd gives neither: merged kubeconfigs and exec auth plugins need them).
# Builds in ~/.cache/kommand (herdr-app sources and their own target dir) and this repo's target/.
# Run it again to update; scripts/check-bundle.sh checks the result.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
KHOME="$HOME/.config/kommand"
CACHE="$HOME/.cache/kommand"
SRC="$CACHE/herdr-app" TARGET="$CACHE/herdr-target"
TAG=v0.1.18
REPO="${HERDR_APP_REPO:-https://github.com/herdrdev/herdr-app.git}"
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
. "$here/scripts/install-lib.sh"
APP="${KOMMAND_APP:-$(app_path /Applications "$HOME/Applications")}"

die() { echo "install: $*" >&2; exit 1; }
step() { echo "==> $*"; }

[ "$(uname -s)" = Darwin ] || die "Kommand installs on macOS only."
# A herdr-app built with HERDR_APP_RELEASE updates itself from herdr's releases and sends telemetry.
[ -z "${HERDR_APP_RELEASE+x}" ] || die "HERDR_APP_RELEASE is set in the environment: Kommand can't be built as a release build. Run: unset HERDR_APP_RELEASE"

# Disk: building herdr-app takes about 2.5 GiB (sources, target, zig cache); after that, an update needs little.
built="$TARGET/release/herdr-app"
need_gib=4
[ -x "$built" ] && [ "$(git -C "$SRC" describe --tags --exact-match 2>/dev/null || true)" = "$TAG" ] && need_gib=1
mkdir -p "$CACHE"
free_kb=$(df -Pk "$CACHE" | awk 'NR == 2 { print $4 }')
if [ "$free_kb" -lt $((need_gib * 1024 * 1024)) ]; then
  die "not enough disk space: $((free_kb / 1024)) MiB free, at least ${need_gib} GiB needed. Free some space, then run it again."
fi

# Zig 0.16 builds herdr-app's terminal (ghostty-vt).
zig_ok() { "$1" version 2>/dev/null | grep -q '^0\.16\.'; }
if [ -n "${ZIG:-}" ]; then zig_ok "$ZIG" || die "ZIG=$ZIG is not Zig 0.16."
elif zig_ok zig; then ZIG=zig
elif zig_ok /opt/homebrew/opt/zig@0.16/bin/zig; then ZIG=/opt/homebrew/opt/zig@0.16/bin/zig
else die "Zig 0.16 is needed to build herdr-app: brew install zig@0.16"
fi

step "herdr-app $TAG ($SRC)"
[ -d "$SRC/.git" ] || git clone --quiet --depth 1 --branch "$TAG" "$REPO" "$SRC"
# The sources stay patched between installs: patching again would rebuild herdr-app each time.
PATCH="$here/app/patches/kommand.patch"
want=$(patch_id < "$PATCH")
have=$(src_diff "$SRC" | patch_id)
if [ "$have" != "$want" ] || [ "$(git -C "$SRC" describe --tags --exact-match 2>/dev/null || true)" != "$TAG" ]; then
  if [ -n "$have" ]; then # only what a previous install applied may be undone
    [ "$have" = "$want" ] || [ "$have" = "$(cat "$CACHE/patch-id" 2>/dev/null || true)" ] || die "$SRC has local changes: Kommand builds herdr-app $TAG with app/patches only."
    git -C "$SRC" checkout --quiet HEAD -- .
  fi
  git -C "$SRC" fetch --quiet --depth 1 origin "refs/tags/$TAG:refs/tags/$TAG"
  git -C "$SRC" checkout --quiet --detach "$TAG"
  git -C "$SRC" -c advice.detachedHead=false submodule --quiet update --init --depth 1
  git -C "$SRC" apply "$PATCH" || die "app/patches/kommand.patch does not apply to herdr-app $TAG."
fi
echo "$want" > "$CACHE/patch-id" # what the next install may undo
[ -z "$(git -C "$SRC" ls-files --others --exclude-standard)" ] || die "$SRC has extra files: delete this folder, then run it again."
(cd "$SRC" && CARGO_TARGET_DIR="$TARGET" ZIG="$ZIG" cargo build --release --locked)

step "kommandd"
# Touched: with a target folder shared by several worktrees, cargo takes another one's library for this one
(cd "$here" && touch kommandd/src/lib.rs && cargo build --release --locked -p kommandd)

step "bundle $APP"
# The whole new bundle is built next to the old one, then put in place by one rename (an atomic swap when
# one is there): a failure, or macOS refusing to touch the installed app (App Management), leaves the old
# bundle as it was, never half of each. A running Kommand or kommandd keeps its old files until it restarts.
STAGE_DIR="$(dirname "$APP")/.Kommand.new"
NEW="$STAGE_DIR/$(basename "$APP")"
rm -rf "$STAGE_DIR"
trap 'rm -rf "$STAGE_DIR"' EXIT
mkdir -p "$NEW/Contents/MacOS" "$NEW/Contents/Resources/bin"
cp "$built" "$NEW/Contents/MacOS/Kommand" && chmod 755 "$NEW/Contents/MacOS/Kommand"
cp "$here/target/release/kommandd" "$NEW/Contents/Resources/bin/kommandd" && chmod 755 "$NEW/Contents/Resources/bin/kommandd"
if [ ! -s "$here/app/Kommand.icns" ] || [ "$here/app/kommand.svg" -nt "$here/app/Kommand.icns" ]; then
  "$here/scripts/make-icon.sh"
fi
cp "$here/app/Kommand.icns" "$NEW/Contents/Resources/Kommand.icns" && chmod 644 "$NEW/Contents/Resources/Kommand.icns"
python3 - "$here/app/Info.plist" "$NEW/Contents/Info.plist" "$KHOME" <<'PY'
import plistlib, sys
info = plistlib.load(open(sys.argv[1], "rb"))
# The app home and its own herdr-core session; no HERDR_RELEASES_URL: this build never updates itself.
info["LSEnvironment"] = {"HERDR_APP_HOME": sys.argv[3], "HC_SESSION": "kommand"}
plistlib.dump(info, open(sys.argv[2], "wb"))
PY
kommand_rev=$(git -C "$here" rev-parse --short HEAD)
[ -z "$(git -C "$here" status --porcelain --untracked-files=no)" ] || kommand_rev="$kommand_rev-dirty"
cat > "$NEW/Contents/Resources/build-info.txt" <<EOF
herdr_app_tag=$TAG
herdr_app_commit=$(git -C "$SRC" rev-parse HEAD)
herdr_app_repo=$REPO
herdr_app_patches=kommand
HERDR_APP_RELEASE=unset
cargo_profile=release
kommand_commit=$kommand_rev
rustc=$(rustc --version)
zig=$("$ZIG" version)
built_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
EOF
codesign --force --sign - "$NEW"
codesign --verify --strict "$NEW"
rc=0
python3 "$here/scripts/swap-bundle.py" "$NEW" "$APP" || rc=$?
if [ "$rc" -eq 3 ]; then
  die "macOS refuses to replace $APP. Allow your terminal in System Settings › Privacy & Security › App Management, then run scripts/install.sh again. The installed app was not changed."
elif [ "$rc" -ne 0 ]; then
  die "could not put $APP in place. The installed app was not changed."
fi
rm -rf "$STAGE_DIR" # the old bundle, swapped out
"$LSREGISTER" -f "$APP"

step "app home $KHOME"
mkdir -p "$KHOME/mods/kommand" "$KHOME/layouts" "$KHOME/themes" "$KHOME/kommandd/logs"
# herdr writes its type files into the mod (gpui-kit.d.ts, jsconfig.json): left alone
rsync -a --delete --exclude test/ --exclude gpui-kit.d.ts --exclude jsconfig.json "$here/mods/kommand/" "$KHOME/mods/kommand/"
merge_layout "$here/layouts/kommand.json" "$KHOME/layouts/kommand.json" || echo "install: warning: kommand layout not updated" >&2
rsync -a "$here/defaults/themes/" "$KHOME/themes/"
for f in settings.json keys.json; do [ -e "$KHOME/$f" ] || cp "$here/defaults/$f" "$KHOME/$f"; done
# Once: one of them put back later is a choice
[ -e "$KHOME/.herdr-keys-dropped" ] || { drop_herdr_keys "$KHOME/keys.json" && : > "$KHOME/.herdr-keys-dropped"; } || echo "install: warning: herdr's own shortcuts not taken out of $KHOME/keys.json" >&2
add_key "$KHOME/keys.json" cmd-l kommand.sidebar || echo "install: warning: ⌘L (sidebar) not added to $KHOME/keys.json" >&2
add_key "$KHOME/keys.json" cmd-, kommand.settings || echo "install: warning: ⌘, (settings) not added to $KHOME/keys.json" >&2
add_key "$KHOME/keys.json" cmd-j kommand.terminal || echo "install: warning: ⌘J (terminal) not added to $KHOME/keys.json" >&2
# Once too: ⌘W no longer closes a page, ⌃⇥ goes from shell to shell, the terminal's history has keys
[ -e "$KHOME/.keyboard" ] || { new_keys "$KHOME/keys.json" "$here/defaults/keys.json" && : > "$KHOME/.keyboard"; } || echo "install: warning: the new shortcuts not added to $KHOME/keys.json" >&2
add_key "$KHOME/keys.json" cmd-shift-j kommand.terminals || echo "install: warning: ⌘⇧J (terminals) not added to $KHOME/keys.json" >&2
# The shown layout is kommand (and no herdr welcome: it is about herdr's agents, not Kommand). A running
# Kommand owns shared.json, so ask it first; if it can't answer, write the file anyway with a warning (the
# app may write over it: then install again with Kommand closed). Never fatal: the binaries are already swapped, and
# stopping here would leave kommandd's LaunchAgent on the old ones.
write_shared() {
  python3 - "$KHOME/shared.json" <<'PY'
import json, os, sys
path = sys.argv[1]
try:
    shared = json.load(open(path))
except FileNotFoundError:
    shared = {}
except ValueError:
    sys.exit(f"{path} is not valid JSON: left as is")
shared["layout"] = "kommand"
shared.setdefault("frame.welcomed", "skipped")
tmp = path + ".new"
json.dump(shared, open(tmp, "w"), indent=2)
os.replace(tmp, path)
PY
}
if pgrep -f "$APP/Contents/MacOS/Kommand" >/dev/null 2>&1 \
  && HERDR_APP_HOME="$KHOME" "$APP/Contents/MacOS/Kommand" do layout.switch --name kommand >/dev/null 2>&1; then
  :
else
  if pgrep -f "$APP/Contents/MacOS/Kommand" >/dev/null 2>&1; then
    echo "install: warning: Kommand is running but did not switch layout; shared.json written directly (Kommand may overwrite it: then run this again with Kommand closed)" >&2
  fi
  write_shared || echo "install: warning: shared.json not changed; run scripts/install.sh again with Kommand closed" >&2
fi
# Nor herdr's "Updated to …" note on the first start: this herdr-app was not updated, it was installed.
[ -e "$KHOME/update-notes.json" ] || printf '{ "last_run": "%s", "presented": [] }\n' "${TAG#v}" > "$KHOME/update-notes.json"

step "kommandd (launchd)"
TOML="$KHOME/kommandd/kommandd.toml"
if [ ! -e "$TOML" ]; then
  cat > "$TOML" <<'EOF'
# kommandd: written once by scripts/install.sh, then yours. kommandd reads it when it starts:
#   launchctl kickstart -k gui/$(id -u)/dev.kommand.kommandd
#
# listen = "127.0.0.1:47390"   # loopback only
#
# Per kube context, by its kubeconfig name. With no section, a context is prod when its name
# contains "prod", and prod means strict confirmation.
#
# [clusters.<context>]
# mode = "normal"      # or "read-only": no write, delete, exec, attach or port-forward
# confirm = "normal"   # or "strict": type the object's name to confirm
# prod = true          # peach in the UI, strict confirmation
EOF
fi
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
# Run from the bundle: the LaunchAgent pins this binary's path.
"$APP/Contents/Resources/bin/kommandd" agent install "$@"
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
