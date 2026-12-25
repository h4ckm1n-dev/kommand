#!/bin/sh
# Checks an installed Kommand: the bundle (the one install.sh updates), its Info.plist and
# build record, the app home (~/.config/kommand) and the launchd kommandd. Prints one line per check and
# exits 1 if any fails. Changes nothing.
set -u
. "$(dirname "$0")/install-lib.sh"
APP="${KOMMAND_APP:-$(app_path /Applications "$HOME/Applications")}"
HOME_DIR="$HOME/.config/kommand"
PLIST="$APP/Contents/Info.plist"
INFO="$APP/Contents/Resources/build-info.txt"
fails=0
ok() { echo "ok    $1"; }
ko() { echo "FAIL  $1"; fails=$((fails + 1)); }
check() { label=$1; shift; if "$@" >/dev/null 2>&1; then ok "$label"; else ko "$label"; fi; }
# The value of an Info.plist key ("LSEnvironment:HC_SESSION"), empty when absent.
key() { /usr/libexec/PlistBuddy -c "Print :$1" "$PLIST" 2>/dev/null; }
is() { [ "$(key "$1")" = "$2" ]; }
# A line of build-info.txt, exactly.
has_line() { grep -qx "$1" "$INFO"; }

check "bundle at $APP" test -d "$APP"
check "Contents/MacOS/Kommand is executable" test -x "$APP/Contents/MacOS/Kommand"
check "Contents/Resources/bin/kommandd is executable" test -x "$APP/Contents/Resources/bin/kommandd"
check "Contents/Resources/Kommand.icns" test -s "$APP/Contents/Resources/Kommand.icns"
check "Info.plist CFBundleName = Kommand" is CFBundleName Kommand
check "Info.plist CFBundleIdentifier = dev.kommand.app" is CFBundleIdentifier dev.kommand.app
check "Info.plist CFBundleIconFile = Kommand" is CFBundleIconFile Kommand
check "Info.plist CFBundleExecutable = Kommand" is CFBundleExecutable Kommand
if [ -f "$PLIST" ] && ! key LSEnvironment >/dev/null; then ok "Info.plist sets no environment"; else ko "Info.plist sets no environment"; fi
check "Contents/Resources/home: what a first start copies" test -f "$APP/Contents/Resources/home/mods/kommand/mod.json"
check "Contents/Resources/licenses" test -s "$APP/Contents/Resources/licenses/kommandd-third-party.txt"
check "build-info: herdr-app tag v0.1.18" has_line "herdr_app_tag=v0.1.18"
check "herdr-app knows window_opacity" grep -q window_opacity "$APP/Contents/MacOS/Kommand"
check "build-info: built without HERDR_APP_RELEASE" has_line "HERDR_APP_RELEASE=unset"
check "codesign verifies" codesign --verify --deep --strict "$APP"

check "app home: layouts/kommand.json" test -f "$HOME_DIR/layouts/kommand.json"
check "app home: mods/kommand" test -f "$HOME_DIR/mods/kommand/mod.json"
check "app home: themes/Catppuccin Mocha.json" test -f "$HOME_DIR/themes/Catppuccin Mocha.json"
check "app home: settings.json and keys.json" test -f "$HOME_DIR/settings.json" -a -f "$HOME_DIR/keys.json"
check "app home: the shown layout is kommand" python3 -c '
import json, sys; sys.exit(json.load(open(sys.argv[1])).get("layout") != "kommand")' "$HOME_DIR/shared.json"

AGENT="$HOME/Library/LaunchAgents/dev.kommand.kommandd.plist"
check "LaunchAgent runs the bundle's kommandd" sh -c '
[ "$(/usr/libexec/PlistBuddy -c "Print :ProgramArguments:0" "$1")" = "$(cd "$2/Contents/Resources/bin" && pwd -P)/kommandd" ]' _ "$AGENT" "$APP"
if out=$("$APP/Contents/Resources/bin/kommandd" agent status 2>&1); then
  ok "kommandd agent status healthy"
else
  ko "kommandd agent status healthy"
fi
printf '%s\n' "${out:-}" | sed 's/^/      /'

if [ "$fails" -gt 0 ]; then echo "$fails check(s) failed"; exit 1; fi
echo "Kommand bundle OK"
