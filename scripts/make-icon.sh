#!/bin/sh
# app/kommand.svg → app/Kommand.icns. The square is drawn inside macOS's icon grid (824 of 1024 px, centered),
# so the Dock shows it at the size of other apps' icons. Renders with rsvg-convert when present, else with
# AppKit (a few lines of Swift: NSImage reads SVG) into a transparent bitmap; not Quick Look, whose thumbnail
# has an opaque white background. sips makes the smaller sizes, iconutil the .icns. Nothing to install.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
SVG="$here/app/kommand.svg" OUT="${1:-$here/app/Kommand.icns}"
work=$(mktemp -d "${TMPDIR:-/tmp}/kommand-icon.XXXXXX")
trap 'rm -rf "$work"' EXIT

# The same drawing with a margin: 96 units of art in a 96 × 1024/824 viewBox.
python3 - "$SVG" "$work/padded.svg" <<'PY'
import re, sys
src = open(sys.argv[1]).read()
side = 96 * 1024 / 824
off = (side - 96) / 2
src = re.sub(r'viewBox="[^"]*"', f'viewBox="{-off:.4f} {-off:.4f} {side:.4f} {side:.4f}"', src, count=1)
open(sys.argv[2], "w").write(src)
PY

if command -v rsvg-convert >/dev/null 2>&1; then
  rsvg-convert -w 1024 -h 1024 -o "$work/1024.png" "$work/padded.svg"
elif command -v swift >/dev/null 2>&1; then
  cat > "$work/render.swift" <<'SWIFT'
import AppKit
let a = CommandLine.arguments, size = Int(a[3])!
guard let img = NSImage(contentsOf: URL(fileURLWithPath: a[1])) else { fputs("cannot read \(a[1])\n", stderr); exit(1) }
let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size, bitsPerSample: 8,
  samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
NSColor.clear.set(); NSRect(x: 0, y: 0, width: size, height: size).fill()
img.draw(in: NSRect(x: 0, y: 0, width: size, height: size))
NSGraphicsContext.restoreGraphicsState()
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: a[2]))
SWIFT
  swift "$work/render.swift" "$work/padded.svg" "$work/1024.png" 1024
else
  echo "make-icon: needs rsvg-convert or swift (Xcode Command Line Tools: xcode-select --install)" >&2
  exit 1
fi
[ -s "$work/1024.png" ] || { echo "make-icon: could not render $SVG" >&2; exit 1; }

# The corners must be see-through (the margin and the rounded square's outside): the top-left pixel's alpha.
# Row 0, pixel 0 is stored as is whatever the row's PNG filter (no left or upper neighbour).
python3 -I - "$work/1024.png" <<'PY'
import struct, sys, zlib
data = open(sys.argv[1], "rb").read()
pos, idat, ihdr = 8, b"", None
while pos < len(data):
    n, = struct.unpack(">I", data[pos:pos + 4])
    kind = data[pos + 4:pos + 8]
    if kind == b"IHDR": ihdr = struct.unpack(">IIBBBBB", data[pos + 8:pos + 8 + n])
    elif kind == b"IDAT": idat += data[pos + 8:pos + 8 + n]
    pos += 12 + n
if ihdr[2:4] != (8, 6): sys.exit("make-icon: the render is not 8-bit RGBA")
alpha = zlib.decompressobj().decompress(idat, 8)[4]
if alpha != 0: sys.exit(f"make-icon: the corner is opaque (alpha {alpha}): the renderer drew a background")
PY

set_dir="$work/Kommand.iconset"
mkdir "$set_dir"
for s in 16 32 128 256 512; do
  sips -z "$s" "$s" "$work/1024.png" --out "$set_dir/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2))
  sips -z "$d" "$d" "$work/1024.png" --out "$set_dir/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns -o "$OUT" "$set_dir"
echo "icon: $OUT"
