#!/bin/sh
# The parts of scripts/install.sh that can run without installing anything (macOS only):
# - swap-bundle.py on throwaway bundles: first install (rename), update (atomic swap, the old bundle left at
#   the staging path), and a bundle macOS won't let go (EPERM, here from an immutable flag: what App
#   Management answers) — exit 3, both bundles untouched;
# - install-lib.sh: the prod hint's toml check, the login shell's variables, the PATH merge.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
t=$(mktemp -d "${TMPDIR:-/tmp}/kommand-swap.XXXXXX")
cleanup() { chflags -R nouchg "$t" 2>/dev/null || true; rm -rf "$t"; }
trap cleanup EXIT
fail() { echo "FAIL $*" >&2; exit 1; }
mk() { mkdir -p "$1/Contents/MacOS"; echo "$2" > "$1/Contents/MacOS/Kommand"; }
swap() { python3 "$here/swap-bundle.py" "$1" "$2"; }

APP="$t/Applications/Kommand.app" STAGE="$t/Applications/.Kommand.new/Kommand.app"
mkdir -p "$t/Applications"

mk "$STAGE" v1
swap "$STAGE" "$APP" || fail "first install"
[ "$(cat "$APP/Contents/MacOS/Kommand")" = v1 ] || fail "first install: APP is v1"
[ ! -e "$STAGE" ] || fail "first install: stage moved"
echo "ok first install renames the staged bundle"

mk "$STAGE" v2
swap "$STAGE" "$APP" || fail "update"
[ "$(cat "$APP/Contents/MacOS/Kommand")" = v2 ] || fail "update: APP is v2"
[ "$(cat "$STAGE/Contents/MacOS/Kommand")" = v1 ] || fail "update: old bundle at the stage path"
echo "ok update swaps whole bundles; the old one is left at the stage path"

rm -rf "$STAGE"; mk "$STAGE" v3
chflags uchg "$APP"
rc=0; swap "$STAGE" "$APP" 2>/dev/null || rc=$?
chflags nouchg "$APP"
[ "$rc" = 3 ] || fail "refused: exit $rc, want 3"
[ "$(cat "$APP/Contents/MacOS/Kommand")" = v2 ] || fail "refused: APP untouched"
[ "$(cat "$STAGE/Contents/MacOS/Kommand")" = v3 ] || fail "refused: stage untouched"
echo "ok a refused swap (EPERM) exits 3 and moves nothing"

. "$here/install-lib.sh"
toml="$t/k.toml"
printf '# [clusters.x]\n# prod = true\n' > "$toml"
! has_prod_cluster "$toml" || fail "commented template is not a prod cluster"
printf 'listen = "127.0.0.1:47390"\n[other]\nprod = true\n' > "$toml"
! has_prod_cluster "$toml" || fail "prod outside [clusters.*]"
printf '[clusters.dev]\nprod = false\n' > "$toml"
! has_prod_cluster "$toml" || fail "prod = false"
printf '[clusters.dev]\nmode = "normal"\n\n[clusters."my.prod"]\n  prod = true  # strict\n' > "$toml"
has_prod_cluster "$toml" || fail "[clusters.\"my.prod\"] prod = true"
! has_prod_cluster "$t/missing.toml" || fail "missing toml"
echo "ok has_prod_cluster: only prod = true inside [clusters.*]"

home="$t/home"; mkdir -p "$home"
printf 'echo noise from a profile\nexport KUBECONFIG=/a/config:/b/config\nexport PATH="/opt/mise/shims:$PATH"\n' > "$home/.profile"
[ "$(HOME="$home" SHELL=/bin/sh ENV=/dev/null login_env KUBECONFIG)" = "/a/config:/b/config" ] || fail "login_env KUBECONFIG"
case "$(HOME="$home" SHELL=/bin/sh ENV=/dev/null login_env PATH)" in /opt/mise/shims:*) ;; *) fail "login_env PATH" ;; esac
printf 'unset KUBECONFIG\n' > "$home/.profile"
[ -z "$(HOME="$home" SHELL=/bin/sh login_env KUBECONFIG)" ] || fail "login_env unset is empty"
echo "ok login_env: the login shell's value, without what its profile prints"

[ "$(merge_path /a:/b /b:/c::/a:/d)" = "/a:/b:/c:/d" ] || fail "merge_path"
[ "$(merge_path "" /x)" = "/x" ] || fail "merge_path empty first"
echo "ok merge_path keeps the order, adds what is missing"

g="$t/src"; git init -q "$g"; printf 'a\nb\n' > "$g/f"; git -C "$g" add f
git -C "$g" -c user.name=t -c user.email=t@t commit -qm x
[ -z "$(src_diff "$g" | patch_id)" ] || fail "patch_id of clean sources is empty"
printf 'a\nB\n' > "$g/f"; src_diff "$g" > "$t/p"
git -C "$g" config diff.noprefix true; git -C "$g" config diff.context 8
[ "$(src_diff "$g" | patch_id)" = "$(patch_id < "$t/p")" ] || fail "patch_id: the applied patch is recognised"
echo c >> "$g/f"
[ "$(src_diff "$g" | patch_id)" != "$(patch_id < "$t/p")" ] || fail "patch_id: an edit on top is seen"
echo "ok patch_id tells patched sources from clean or edited ones"

echo '{"id": "root", "window_opacity": 0.8}' > "$t/ours"
opacity() { python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["window_opacity"])' "$t/theirs"; }
for c in '{"window_opacity": 0.5}=0.5' '{"window_opacity": "0.9"}=0.8' '{"window_opacity": 7}=0.8' 'null=0.8' '{broken=0.8'; do
  printf '%s' "${c%=*}" > "$t/theirs"; merge_layout "$t/ours" "$t/theirs" || fail "merge_layout ${c%=*}"
  [ "$(opacity)" = "${c##*=}" ] || fail "merge_layout ${c%=*} gives $(opacity)"
done
rm "$t/theirs"; merge_layout "$t/ours" "$t/theirs"; [ "$(opacity)" = 0.8 ] || fail "merge_layout first install"
echo "ok merge_layout keeps a valid opacity, repairs the rest"

key() { python3 -c 'import json,sys; k=json.load(open(sys.argv[1])); print(k["global"].get("cmd-l"), len(k["global"]))' "$t/keys"; }
for c in '{"global": {"cmd-k": "a"}}=kommand.sidebar 2' '{"global": {"cmd-l": "mine"}}=mine 1' '{"global": {"cmd-j": "kommand.sidebar"}}=None 1' '{"global": {}, "terminal": {"cmd-l": "x"}}=None 0' '{"global": {"cmd-j": {"command": "kommand.sidebar"}}}=None 1'; do
  printf '%s' "${c%=*}" > "$t/keys"; add_key "$t/keys" cmd-l kommand.sidebar || fail "add_key ${c%=*}"
  [ "$(key)" = "${c##*=}" ] || fail "add_key ${c%=*} gives $(key)"
done
echo '{"global": {}}' > "$t/real"; chmod 600 "$t/real"; ln -s "$t/real" "$t/link"; add_key "$t/link" cmd-l kommand.sidebar
[ -L "$t/link" ] && grep -q cmd-l "$t/real" && [ "$(ls -l "$t/real" | cut -c1-10)" = "-rw-------" ] || fail "add_key: a link and a mode are kept"
printf '{broken' > "$t/keys"; add_key "$t/keys" cmd-l kommand.sidebar 2>/dev/null && fail "add_key: a broken file is reported"
[ "$(cat "$t/keys")" = '{broken' ] || fail "add_key: a broken file is left alone"
echo "ok add_key adds a shortcut, never over the user's"

python3 - "$here/../defaults/keys.json" "$t/keys" <<'PY'
import json, sys
k = json.load(open(sys.argv[1])); k["global"].update({"cmd-n": "space.new", "cmd-,": "app.settings", "cmd-t": "kommand.logs", "f9": "space.new"}); json.dump(k, open(sys.argv[2], "w"))
PY
drop_herdr_keys "$t/keys"
add_key "$t/keys" cmd-, kommand.settings # as install.sh does next: ⌘, was herdr's settings
python3 - "$here/../defaults/keys.json" "$t/keys" <<'PY' || fail "drop_herdr_keys"
import json, sys
ours, k = (json.load(open(p)) for p in sys.argv[1:]); mine = k["global"]
assert mine.pop("cmd-t") == "kommand.logs" and mine.pop("f9") == "space.new" and k == ours, mine
PY
echo "ok drop_herdr_keys takes herdr's shortcuts out, never the user's"

echo '{"global": {"cmd-w": "tab.close", "cmd-shift-w": "app.quit", "f9": "tab.next", "cmd-U": "kommand.logs", "alt-cmd-shift-left": "tab.prev"}, "terminal": {"cmd-up": "terminal.copy"}}' > "$t/keys"
new_keys "$t/keys" "$here/../defaults/keys.json"
python3 - "$t/keys" <<'PY' || fail "new_keys"
import json, sys
k = json.load(open(sys.argv[1])); g, t = k["global"], k["terminal"]
assert g["cmd-w"] == "kommand.close" and g["cmd-shift-w"] == "app.quit" and g["f9"] == "tab.next" and g["ctrl-tab"] == "kommand.next", g
assert "cmd-shift-u" not in g and "cmd-alt-shift-left" not in g and "cmd-alt-shift-up" in g, g
assert t["cmd-up"] == "terminal.copy" and t["cmd-down"]["args"] == {"pages": 0.5}, t
PY
echo "ok new_keys gives the new keyboard, never over the user's"

python3 - "$here/.." <<'PY' || fail "kommand.patch: its copies of keys.json and kommand.json are old"
import json, sys
root = sys.argv[1]
patch = open(f"{root}/app/patches/kommand.patch").read()
def added(name): # the lines the patch leaves in a file it rewrites, enough to compare every key and value
    return {l[1:].strip() for l in patch.split(f"diff --git a/{name} ")[1].split("\ndiff --git ")[0].splitlines() if l[:1] in "+ " and not l.startswith("+++")}
for ours, theirs in (("defaults/keys.json", "defaults/keys.macos.json"), ("layouts/kommand.json", "defaults/layouts/main.json")):
    lines = {l.strip() for l in json.dumps(json.load(open(f"{root}/{ours}")), indent=2, ensure_ascii=ours.startswith("defaults")).splitlines()}
    extra = added(theirs) - lines
    assert not extra, (ours, sorted(extra)[:5])
PY
echo "ok the patch falls back to our keys and layout"

[ "$(app_path "$t/none" "$t/home")" = "$t/home/Kommand.app" ] || fail "app_path: default"
mkdir -p "$t/all/Kommand.app"
[ "$(app_path "$t/all" "$t/home")" = "$t/all/Kommand.app" ] || fail "app_path: the copy in use"
echo "ok app_path updates the copy that is opened"
