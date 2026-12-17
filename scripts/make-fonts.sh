#!/bin/sh
# Rebuilds the fonts in assets/fonts from their published releases:
#   IBM Plex Sans variable                     @ibm/plex-sans-variable 0.2.0
#   IBM Plex Mono variable                     @ibm/plex-mono-variable 1.0.0
#   JetBrains Mono variable                    JetBrains Mono 2.304
#   Lilex variable                             Lilex 2.630 (mishamyrt/Lilex)
#   Inter variable (opsz, wght)                Google Fonts, commit e1d6480
# (Bold isn't offered: weights stop at SemiBold, decided 2026-10-25.) IBM
# Plex Sans and Mono go in as published: their licence reserves the name
# Plex, so a changed copy couldn't keep it, and they need nothing removed.
# JetBrains Mono and Lilex publish their variable fonts only with
# programming ligatures, and egui offers no way to turn them off, so they're
# removed here (the calt feature): != and >= show as typed, as in JetBrains
# Mono's NL build. Inter's calt draws -> as an arrow and the x in 1920x1080
# as ×, so those rules are removed too. The SIL Open Font License allows
# this; none of the three reserves its name. (Geist and Geist Mono came with
# the app until 2026-11-13.)
#
# Needs curl, unzip and fontTools (pip install fonttools): pyftsubset, and a
# python3 that can import it, on PATH.
set -eu
fonts=$(CDPATH= cd -- "$(dirname "$0")/../assets/fonts" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"

fetch() { curl -sSfL -o "$1" "$2"; }
fetch jbm.zip "https://github.com/JetBrains/JetBrainsMono/releases/download/v2.304/JetBrainsMono-2.304.zip"
fetch lilex.zip "https://github.com/mishamyrt/Lilex/releases/download/2.630/Lilex.zip"
plex="https://github.com/IBM/plex/releases/download/%40ibm%2Fplex"
fetch plex-sans.zip "$plex-sans-variable%400.2.0/plex-sans-variable.zip"
fetch plex-mono.zip "$plex-mono-variable%401.0.0/plex-mono-variable.zip"
fetch "$fonts/LICENSE-Lilex.txt" "https://raw.githubusercontent.com/mishamyrt/Lilex/2.630/OFL.txt"
inter="https://raw.githubusercontent.com/google/fonts/e1d6480102fed30739fead0faee463101f892c8f/ofl/inter"
fetch inter.ttf "$inter/Inter%5Bopsz%2Cwght%5D.ttf"
fetch "$fonts/LICENSE-Inter.txt" "$inter/OFL.txt"

# Both come with the same licence.
unzip -o -q -j plex-sans.zip "fonts/complete/ttf/IBM Plex Sans Var-Roman.ttf" "fonts/complete/ttf/license.txt" -d .
unzip -o -q -j plex-mono.zip "fonts/complete/ttf/IBM Plex Mono Var-Roman.ttf" -d .
mv "IBM Plex Sans Var-Roman.ttf" "$fonts/IBMPlexSans-Variable.ttf"
mv "IBM Plex Mono Var-Roman.ttf" "$fonts/IBMPlexMono-Variable.ttf"
mv license.txt "$fonts/LICENSE-IBMPlex.txt"

# unzip reads [ ] as a pattern; escaped, they match themselves.
unzip -o -q -j jbm.zip "fonts/variable/JetBrainsMono\\[wght\\].ttf" -d .
# Every layout feature the font has, except calt, which holds the ligatures.
keep="case,ccmp,cv01,cv02,cv03,cv04,cv05,cv06,cv07,cv08,cv09,cv10,cv11,cv12,cv14,cv15,cv16,cv17,cv18"
keep="$keep,cv19,cv20,cv99,frac,locl,ordn,sinf,ss01,ss02,ss19,ss20,subs,sups,zero,kern,mark,mkmk"
pyftsubset "JetBrainsMono[wght].ttf" --unicodes='*' --glyphs='*' --layout-features="$keep" \
    --name-IDs='*' --name-languages='*' --notdef-outline --output-file="$fonts/JetBrainsMonoNL-Variable.ttf"

unzip -o -q -j lilex.zip "variable/Lilex\\[wght\\].ttf" -d .
keep="aalt,case,ccmp,cv01,cv02,cv03,cv04,cv05,cv06,cv07,cv08,cv09,cv10,cv11,cv12,cv13,cv14,cv15,dnom"
keep="$keep,frac,locl,numr,onum,ordn,sinf,ss01,ss02,ss03,ss04,ss05,subs,sups,zero,mark"
pyftsubset "Lilex[wght].ttf" --unicodes='*' --glyphs='*' --layout-features="$keep" \
    --name-IDs='*' --name-languages='*' --notdef-outline --output-file="$fonts/Lilex-Variable.ttf"

# Inter keeps the calt rules that draw another form of the same character (a
# colon raised between digits, a hyphen beside capitals) and loses those that
# draw a different one: its ligatures, all arrows, and x as ×.
python3 - inter.ttf "$fonts/Inter-Variable.ttf" <<'EOF'
import sys
from fontTools.ttLib import TTFont

# Keeping its date, so each run makes the same file.
font = TTFont(sys.argv[1], recalcTimestamp=False)
gsub = font["GSUB"].table
lookups = gsub.LookupList.Lookup


def subtables(index):
    return [getattr(s, "ExtSubTable", s) for s in lookups[index].SubTable]


def applied(index):
    """The lookups a contextual lookup applies, or the lookup itself."""
    records = [r for s in subtables(index) for r in getattr(s, "SubstLookupRecord", None) or []]
    return {r.LookupListIndex for r in records} or {index}


def ligatures(index):
    return all(type(s).__name__ == "LigatureSubst" for i in applied(index) for s in subtables(i))


def base(glyph):
    return glyph.split(".")[0]


for record in gsub.FeatureList.FeatureRecord:
    if record.FeatureTag != "calt":
        continue
    kept = [index for index in record.Feature.LookupListIndex if not ligatures(index)]
    record.Feature.LookupListIndex = kept
    record.Feature.LookupCount = len(kept)
    for index in kept:
        for single in (s for i in applied(index) for s in subtables(i) if hasattr(s, "mapping")):
            single.mapping = {a: b for a, b in single.mapping.items() if base(a) == base(b)}
font.save(sys.argv[2])
EOF
echo "made the fonts in assets/fonts"
