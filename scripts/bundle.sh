#!/bin/sh
# Builds Kommand.app at $1, which must not exist: herdr-app from tag v0.1.18 plus app/patches (never a release
# build: no self-update, no telemetry) as Contents/MacOS/Kommand, kommandd in Contents/Resources/bin, and in
# Contents/Resources/home what `kommandd setup` puts in ~/.config/kommand. Used by install.sh and make-dmg.sh.
# Builds in ~/.cache/kommand (herdr-app sources and their own target dir) and this repo's target/.
# KOMMAND_SIGN_ID: the Developer ID to sign with; none, signed ad hoc for this Mac.
set -eu
NEW=${1:?usage: bundle.sh path/to/Kommand.app}
here=$(cd "$(dirname "$0")/.." && pwd)
CACHE="$HOME/.cache/kommand"
SRC="$CACHE/herdr-app" TARGET="$CACHE/herdr-target"
TAG=v0.1.18
REPO="${HERDR_APP_REPO:-https://github.com/herdrdev/herdr-app.git}"
. "$here/scripts/install-lib.sh"

die() { echo "bundle: $*" >&2; exit 1; }
step() { echo "==> $*"; }

[ "$(uname -s)" = Darwin ] || die "Kommand is built on macOS only."
[ ! -e "$NEW" ] || die "$NEW is already there."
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

step "bundle $NEW"
mkdir -p "$NEW/Contents/MacOS" "$NEW/Contents/Resources/bin"
cp "$built" "$NEW/Contents/MacOS/Kommand" && chmod 755 "$NEW/Contents/MacOS/Kommand"
cp "$here/target/release/kommandd" "$NEW/Contents/Resources/bin/kommandd" && chmod 755 "$NEW/Contents/Resources/bin/kommandd"
if [ ! -s "$here/app/Kommand.icns" ] || [ "$here/app/kommand.svg" -nt "$here/app/Kommand.icns" ]; then
  "$here/scripts/make-icon.sh"
fi
cp "$here/app/Kommand.icns" "$NEW/Contents/Resources/Kommand.icns" && chmod 644 "$NEW/Contents/Resources/Kommand.icns"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$here/Cargo.toml" | head -n 1)
# No LSEnvironment: the program finds its home by itself (app/patches), so the bundle suits any Mac, any user.
sed "s/@VERSION@/$version/" "$here/app/Info.plist" > "$NEW/Contents/Info.plist"
# What `kommandd setup` copies into ~/.config/kommand
data="$NEW/Contents/Resources/home"
mkdir -p "$data/mods" "$data/layouts"
rsync -a --exclude test/ --exclude gpui-kit.d.ts --exclude jsconfig.json --exclude __pycache__/ --exclude .DS_Store "$here/mods/kommand" "$data/mods/"
cp "$here/layouts/kommand.json" "$data/layouts/"
rsync -a --exclude .DS_Store "$here/defaults/" "$data/"
# The licences of all that is inside
mkdir -p "$NEW/Contents/Resources/licenses"
cp "$here/LICENSE" "$NEW/Contents/Resources/licenses/Kommand.txt"
cp "$SRC/LICENSE" "$NEW/Contents/Resources/licenses/herdr-app.txt"
cp "$SRC/THIRD-PARTY-NOTICES" "$NEW/Contents/Resources/licenses/herdr-app-third-party.txt"
python3 "$here/scripts/notices.py" "$here" > "$NEW/Contents/Resources/licenses/kommandd-third-party.txt"
kommand_rev=$(git -C "$here" rev-parse --short HEAD)
[ -z "$(git -C "$here" status --porcelain)" ] || kommand_rev="$kommand_rev-dirty"
cat > "$NEW/Contents/Resources/build-info.txt" <<EOF
herdr_app_tag=$TAG
herdr_app_commit=$(git -C "$SRC" rev-parse HEAD)
herdr_app_repo=$REPO
herdr_app_patches=kommand
HERDR_APP_RELEASE=unset
cargo_profile=release
kommand_version=$version
kommand_commit=$kommand_rev
rustc=$(rustc --version)
zig=$("$ZIG" version)
built_at=$(date -u +%Y-%m-%dT%H:%M:%SZ)
EOF
# Ad hoc by default. For another Mac: a Developer ID, the hardened runtime and Apple's timestamp, inside first.
if [ -n "${KOMMAND_SIGN_ID:-}" ]; then
  codesign --force --options runtime --timestamp --identifier dev.kommand.kommandd --sign "$KOMMAND_SIGN_ID" "$NEW/Contents/Resources/bin/kommandd"
  codesign --force --options runtime --timestamp --entitlements "$here/app/entitlements.plist" --sign "$KOMMAND_SIGN_ID" "$NEW"
else
  codesign --force --sign - "$NEW"
fi
codesign --verify --deep --strict "$NEW"
