"""The licences of the crates kommandd is made of, on stdout. usage: notices.py <repo>"""
import json, pathlib, subprocess, sys

repo = sys.argv[1]
run = lambda *a: subprocess.run(["cargo", *a], cwd=repo, check=True, capture_output=True, text=True).stdout
used = set(run("tree", "--locked", "-p", "kommandd", "-e", "normal", "--prefix", "none", "--format", "{p}").replace(" (*)", "").splitlines())
used = {tuple(l.split()[:2]) for l in used if l}
texts, missing = {}, []
for p in json.loads(run("metadata", "--locked", "--format-version", "1"))["packages"]:
    if (p["name"], "v" + p["version"]) not in used or p["name"] == "kommandd":
        continue
    who = f'{p["name"]} {p["version"]} ({p["license"] or "see its text"}) {p["repository"] or ""}'.rstrip()
    folder = pathlib.Path(p["manifest_path"]).parent
    files = sorted(f for f in folder.iterdir() if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "COPYRIGHT")))
    if not files:
        missing.append(who)
    for f in files:
        texts.setdefault(f.read_text(errors="replace").strip(), []).append(who)
print("Third-party software in kommandd\n")
for text, who in sorted(texts.items(), key=lambda t: t[1]):
    print("=" * 78, *who, "-" * 78, text, "", sep="\n")
if missing:
    print("=" * 78, "Their packages hold no licence text; the licence they declare:", *missing, sep="\n")
