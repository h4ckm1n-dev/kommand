#!/bin/sh
# Makes dist/Kommand-<version>-arm64.dmg and its .sha256: Kommand.app, signed with your Developer ID, to drag
# into Applications. Installs nothing. Needs what install.sh needs, plus create-dmg (brew install create-dmg).
# KOMMAND_NOTARY_PROFILE: a profile saved by `xcrun notarytool store-credentials`. With it, the image is sent to
# Apple and stapled. Without it, macOS blocks the app on other Macs: fine to test, not to publish.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
die() { echo "make-dmg: $*" >&2; exit 1; }
[ "$(uname -m)" = arm64 ] || die "Kommand is released for Apple silicon only."
command -v create-dmg >/dev/null || die "create-dmg is needed: brew install create-dmg"
KOMMAND_SIGN_ID="${KOMMAND_SIGN_ID:-$(security find-identity -v -p codesigning | awk '/"Developer ID Application:/ { print $2; exit }')}"
[ -n "$KOMMAND_SIGN_ID" ] || die "no Developer ID Application certificate in the keychain."
export KOMMAND_SIGN_ID

# Not a check of the code: a release says which commit it is
if [ -n "$(git -C "$here" status --porcelain)" ]; then
  [ -z "${KOMMAND_NOTARY_PROFILE:-}" ] || die "changes are not committed: commit them before a release."
  echo "make-dmg: warning: built from changes that are not committed: not to publish" >&2
fi

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$here/Cargo.toml" | head -n 1)
name="Kommand-$version-arm64.dmg"
work=$(mktemp -d "${TMPDIR:-/tmp}/kommand-dmg.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/image"
"$here/scripts/bundle.sh" "$work/image/Kommand.app"
echo "==> $name"
create-dmg --volname Kommand --volicon "$here/app/Kommand.icns" --window-size 600 380 --icon-size 128 \
  --icon Kommand.app 150 170 --hide-extension Kommand.app --app-drop-link 450 170 \
  "$work/$name" "$work/image" >"$work/log" 2>&1 || { cat "$work/log" >&2; die "create-dmg failed."; }
codesign --force --timestamp --sign "$KOMMAND_SIGN_ID" "$work/$name"
if [ -n "${KOMMAND_NOTARY_PROFILE:-}" ]; then
  echo "==> Apple's notarization"
  xcrun notarytool submit "$work/$name" --keychain-profile "$KOMMAND_NOTARY_PROFILE" --wait --timeout 30m | tee "$work/notary"
  grep -q 'status: Accepted' "$work/notary" || die "Apple refused it: xcrun notarytool log <id> --keychain-profile $KOMMAND_NOTARY_PROFILE"
  xcrun stapler staple "$work/$name"
  spctl --assess --type open --context context:primary-signature "$work/$name" || die "macOS would still block it."
else
  echo "make-dmg: warning: not notarized (KOMMAND_NOTARY_PROFILE is not set): macOS blocks it on other Macs" >&2
fi
mkdir -p "$here/dist"
mv -f "$work/$name" "$here/dist/$name"
(cd "$here/dist" && shasum -a 256 "$name" | tee "$name.sha256")
echo "$here/dist/$name"
