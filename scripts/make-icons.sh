#!/bin/sh
# Builds the app icon files from the two drawings in assets/icon:
#   ottosql.svg        the icon, used at 48 px and up
#   ottosql-small.svg  the same, simplified so it survives at 16 to 32 px
# into ottosql.icns (macOS), ottosql.ico (Windows) and png/ (Linux, and the
# window icon). macOS only: it renders with AppKit (render-svg.swift, run by
# the Swift that comes with Xcode's command-line tools) and packs the .icns
# with iconutil.
set -eu
# Without CDPATH, or a cd it finds the folder through prints the folder too.
scripts=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
cd "$scripts/../assets/icon"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# render <svg> <size> <out.png>
render() {
    swift "$scripts/render-svg.swift" "$1" "$2" "$3"
    got=$(sips -g pixelWidth "$3" | awk '/pixelWidth/ { print $2 }')
    [ "$got" = "$2" ] || { echo "rendered $1 at $got px, wanted $2" >&2; exit 1; }
}

mkdir -p png
for size in 16 24 32; do render ottosql-small.svg "$size" "png/ottosql-$size.png"; done
for size in 48 64 128 256 512 1024; do render ottosql.svg "$size" "png/ottosql-$size.png"; done

# macOS: an iconset, packed into .icns.
set_dir="$work/ottosql.iconset"
mkdir "$set_dir"
cp png/ottosql-16.png "$set_dir/icon_16x16.png"
cp png/ottosql-32.png "$set_dir/icon_16x16@2x.png"
cp png/ottosql-32.png "$set_dir/icon_32x32.png"
cp png/ottosql-64.png "$set_dir/icon_32x32@2x.png"
cp png/ottosql-128.png "$set_dir/icon_128x128.png"
cp png/ottosql-256.png "$set_dir/icon_128x128@2x.png"
cp png/ottosql-256.png "$set_dir/icon_256x256.png"
cp png/ottosql-512.png "$set_dir/icon_256x256@2x.png"
cp png/ottosql-512.png "$set_dir/icon_512x512.png"
cp png/ottosql-1024.png "$set_dir/icon_512x512@2x.png"
iconutil -c icns "$set_dir" -o ottosql.icns

# Windows: an .ico holding PNG images, 16 to 256 px.
python3 - <<'EOF'
import struct
sizes = [16, 24, 32, 48, 64, 128, 256]
images = [open(f"png/ottosql-{n}.png", "rb").read() for n in sizes]
header = struct.pack("<HHH", 0, 1, len(sizes))
offset = len(header) + 16 * len(sizes)
entries = b""
for n, data in zip(sizes, images):
    side = 0 if n == 256 else n  # 0 means 256 in an .ico
    entries += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(data), offset)
    offset += len(data)
open("ottosql.ico", "wb").write(header + entries + b"".join(images))
EOF

# The 1024 px render only feeds the .icns.
rm png/ottosql-1024.png
echo "made ottosql.icns, ottosql.ico and png/ in assets/icon"
