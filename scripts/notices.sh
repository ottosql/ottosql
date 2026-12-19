#!/bin/sh
# Writes THIRD-PARTY-NOTICES.html, which the release builds ship beside the program: the licence
# of every crate the program is built from, found by cargo-about (its accepted licences and the
# systems it looks at are in scripts/notices/about.toml, the page in scripts/notices/notices.hbs),
# and of the fonts it bundles (assets/fonts/LICENSE-*.txt). A crate under a licence about.toml
# doesn't accept stops it, as does one whose licence can't be found.
#
#   scripts/notices.sh <file.html>        (or: task notices)
#
# Needs cargo-about 0.9 (cargo install --locked cargo-about --features cli): the one on PATH, or
# the one $CARGO_ABOUT names.
set -eu

[ $# -eq 1 ] || { echo "usage: $0 <file.html>" >&2; exit 2; }
out=$1
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
about=${CARGO_ABOUT:-cargo-about}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -1)

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

"$about" generate --locked --fail -m "$root/Cargo.toml" -c "$root/scripts/notices/about.toml" \
  -o "$work/crates.html" "$root/scripts/notices/notices.hbs"

# The fonts, each licence as it came with them, where the page marks their place.
for licence in "$root"/assets/fonts/LICENSE-*.txt; do
  key=$(basename "$licence" .txt | sed 's/^LICENSE-//')
  case $key in
    IBMPlex) name="IBM Plex Sans and IBM Plex Mono" ;;
    JetBrainsMono) name="JetBrains Mono" ;;
    *) name=$key ;;
  esac
  printf '<h3 id="font-%s">%s</h3>\n<pre>' "$key" "$name"
  sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g' "$licence"
  printf '</pre>\n'
done > "$work/fonts.html"

[ "$(grep -c '^<!-- FONTS -->$' "$work/crates.html")" = 1 ] \
  || { echo "scripts/notices/notices.hbs has no <!-- FONTS --> line for the fonts" >&2; exit 1; }
mkdir -p "$(dirname -- "$out")"
awk -v fonts="$work/fonts.html" '
  $0 == "<!-- FONTS -->" { while ((getline line < fonts) > 0) print line; next }
  { print }
' "$work/crates.html" | sed "s/@VERSION@/$version/g" > "$out"
echo "Wrote $out: $(grep -c '<pre>' "$out") licence texts."
