# Helpers of scripts/install.sh, sourced (POSIX sh); scripts/test-install.sh tests them.

# Whether kommandd.toml ($1) marks a context prod: a `prod = true` line inside a [clusters.<name>] table.
# Comments and other tables don't count.
has_prod_cluster() {
  [ -f "$1" ] || return 1
  awk '
    /^[[:space:]]*\[/ { in_cluster = ($0 ~ /^[[:space:]]*\[[[:space:]]*clusters\./) ; next }
    in_cluster && /^[[:space:]]*prod[[:space:]]*=[[:space:]]*true[[:space:]]*(#.*)?$/ { found = 1; exit }
    END { exit !found }
  ' "$1"
}

# A variable ($1: PATH or KUBECONFIG) as the user's login shell sets it, without what the shell's startup
# files print: the value sits between two markers.
login_env() {
  "${SHELL:-/bin/zsh}" -lc "printf '\\n@@kommand@@%s@@kommand@@\\n' \"\$$1\"" </dev/null 2>/dev/null \
    | sed -n 's/^@@kommand@@\(.*\)@@kommand@@$/\1/p' | tail -n 1
}

# $1 then the entries of $2 missing from it, ':'-separated, empty entries dropped.
merge_path() {
  printf '%s:%s' "$1" "$2" | awk -v RS=: -v ORS= 'length($0) && !seen[$0]++ { printf "%s%s", (n++ ? ":" : ""), $0 }'
}

# What a patch changes, as an id (the user's diff settings must not alter it).
patch_id() { git patch-id --stable | cut -d' ' -f1; }
src_diff() {
  git -C "$1" -c diff.noprefix=false -c diff.mnemonicPrefix=false -c diff.algorithm=myers \
    diff --no-ext-diff --no-color -U3 --inter-hunk-context=0 HEAD
}

# Installs our layout $1 as $2, keeping the window_opacity (0 to 1) $2 has.
merge_layout() {
  python3 - "$1" "$2" <<'PY'
import json, os, sys
new = json.load(open(sys.argv[1]))
try:
    kept = json.load(open(sys.argv[2]))["window_opacity"]
    if type(kept) in (int, float) and 0 <= kept <= 1:
        new["window_opacity"] = kept
except (OSError, ValueError, TypeError, KeyError):
    pass # none, or broken: ours
tmp = sys.argv[2] + ".new"
with open(tmp, "w") as f:
    json.dump(new, f, indent=2)
os.replace(tmp, sys.argv[2])
PY
}

# Gives the global key $2 to the command $3 in $1 (keys.json), unless one or the other is already set there.
# ponytail: someone who removed it gets it back at the next install; a list of added keys if that bothers anyone
add_key() {
  python3 - "$1" "$2" "$3" <<'PY'
import json, os, shutil, sys
path, key, command = sys.argv[1:]
path = os.path.realpath(path) # a link into dotfiles stays one
keys = json.load(open(path))
if any(type(v) is dict and (key in v or any(command == (b.get("command") if type(b) is dict else b) for b in v.values())) for v in keys.values()):
    sys.exit()
keys.setdefault("global", {})[key] = command
tmp = path + ".new"
with open(tmp, "w") as f:
    json.dump(keys, f, indent=2, ensure_ascii=False)
shutil.copymode(path, tmp)
os.replace(tmp, path)
PY
}

# Gives $1 (keys.json) the keyboard of $2 (our defaults): a key that is free, or that still has the command earlier installs gave it.
new_keys() {
  python3 - "$1" "$2" <<'PY'
import json, os, shutil, sys
path = os.path.realpath(sys.argv[1])
keys, ours = json.load(open(path)), json.load(open(sys.argv[2]))
old = {"cmd-w": "tab.close", "cmd-shift-w": "pane.close", "ctrl-tab": "tab.next", "ctrl-shift-tab": "tab.prev"}
new = {"global": [*old, "cmd-shift-u", *(f"cmd-alt-shift-{d}" for d in ("left", "right", "up", "down"))],
       "terminal": ["cmd-up", "cmd-down", "cmd-shift-space", "cmd-shift-up", "cmd-shift-down"]}
def chord(k): # "cmd-U" and "shift-cmd-u" are one key
    k = k.strip()
    last = "-" if k.endswith("-") else k.rsplit("-", 1)[-1]
    mods = {{"super": "cmd", "win": "cmd", "control": "ctrl", "option": "alt"}.get(m, m) for m in k[: len(k) - len(last)].lower().split("-") if m}
    if len(last) == 1 and last.isupper():
        mods.add("shift")
    return frozenset(mods), last.lower()
taken = {chord(k) for t in keys.values() if type(t) is dict for k in t}
for table, names in new.items():
    for k in names:
        if chord(k) not in taken or (k in old and keys.get(table, {}).get(k) == old[k]):
            keys.setdefault(table, {})[k] = ours[table][k]
tmp = path + ".new"
with open(tmp, "w") as f:
    json.dump(keys, f, indent=2, ensure_ascii=False)
shutil.copymode(path, tmp)
os.replace(tmp, path)
PY
}

# Takes out of $1 (keys.json) the keys of herdr's own features that earlier installs gave, those someone changed excepted.
drop_herdr_keys() {
  python3 - "$1" <<'PY'
import json, os, shutil, sys
path = os.path.realpath(sys.argv[1])
keys = json.load(open(path))
old = {
    "cmd-t": "tab.new", "cmd-alt-]": "space.next", "cmd-alt-[": "space.prev", "cmd-]": "agent.next",
    "cmd-[": "agent.prev", "cmd-shift-l": "layout.switch", "cmd-n": "space.new", "cmd-p": "mod.open:picker",
    "cmd-shift-p": "app.palette", "cmd-,": "app.settings", "cmd-d": "pane.split:right", "cmd-shift-d": "pane.split:down",
    "cmd-alt-shift-left": "pane.swap:left", "cmd-alt-shift-right": "pane.swap:right", "cmd-alt-shift-up": "pane.swap:up", "cmd-alt-shift-down": "pane.swap:down",
    "f2": "tab.rename", "shift-f2": "space.rename", "cmd-/": "app.help", "cmd-shift-/": "app.help",
    "cmd-1": "tab.select:1", "cmd-2": "tab.select:2", "cmd-3": "tab.select:3", "cmd-4": "tab.select:4",
    "cmd-5": "tab.select:5", "cmd-6": "tab.select:6", "cmd-7": "tab.select:7", "cmd-8": "tab.select:8",
    "cmd-9": "tab.select:9", "ctrl-1": "space.select:1", "ctrl-2": "space.select:2", "ctrl-3": "space.select:3",
    "ctrl-4": "space.select:4", "ctrl-5": "space.select:5", "ctrl-6": "space.select:6", "ctrl-7": "space.select:7",
    "ctrl-8": "space.select:8", "ctrl-9": "space.select:9",
}
mine = keys.get("global", {})
gone = [k for k, v in old.items() if mine.get(k) == v]
if not gone:
    sys.exit()
for k in gone:
    del mine[k]
tmp = path + ".new"
with open(tmp, "w") as f:
    json.dump(keys, f, indent=2, ensure_ascii=False)
shutil.copymode(path, tmp)
os.replace(tmp, path)
PY
}

# Where Kommand goes: over the copy in $1 (/Applications, what Spotlight and the Dock open) if there is one,
# else in $2. Updating the other one would leave the old app in use.
app_path() { if [ -d "$1/Kommand.app" ]; then echo "$1/Kommand.app"; else echo "$2/Kommand.app"; fi; }
