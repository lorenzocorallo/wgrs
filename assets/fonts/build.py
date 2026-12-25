#!/usr/bin/env python3
"""Makes the fonts in this directory from Geist and Commit Mono. They are only needed again for a new release:

    curl -LO https://github.com/vercel/geist-font/releases/download/v1.10.0/geist-font-v1.10.0.zip
    curl -LO https://raw.githubusercontent.com/eigilnikolajsen/commit-mono/d407cd2bf8e01ca1db70544052fbbb9606406c3b/src/fonts/fontlab/CommitMonoV143-VF.ttf
    sha256sum geist-font-v1.10.0.zip CommitMonoV143-VF.ttf
        d1d0044f445342e257e83689207d38c0ebb027906b37f353d31ffb773af13232
        98de9a901163a769812c3cf2f1b86d63a98a9ced6720d747aa6652688407c34f
    ./build.py geist-font-v1.10.0.zip CommitMonoV143-VF.ttf    # needs fonttools

What changes: only letters, signs and features that the window can show stay, which leaves out ligatures, so
that commands and configs look like what they are. The families get names of their own, because a font of the
system with the same name would win. The mono font gets the two signs without a width that the view of commands
uses, so that no other font decides how they look.

OFL.txt has the copyright lines of both above the licence they share. Geist has two of them, because its fonts
name another year than the OFL.txt next to them.
"""

import io
import sys
import zipfile
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.ttLib.tables._g_l_y_f import Glyph
from fontTools.varLib import instancer

# Latin, Vietnamese, Cyrillic, punctuation, currencies, arrows and mathematical signs.
RANGES = [(0x20, 0x24F), (0x2B0, 0x36F), (0x400, 0x52F), (0x1E00, 0x1EFF), (0x2010, 0x2027), (0x2030, 0x205E),
          (0x2070, 0x209F), (0x20A0, 0x20BF), (0x2100, 0x214F), (0x2190, 0x21FF), (0x2200, 0x22FF)]
FEATURES = ["ccmp", "locl", "mark", "mkmk", "kern", "tnum", "case"]
NO_WIDTH = [0x200B, 0x2060]
HERE = Path(__file__).parent


def save(font: TTFont, family: str, style: str) -> None:
    options = subset.Options(layout_features=FEATURES, name_IDs=[0, 1, 2, 3, 4, 5, 6, 13, 14, 16, 17],
                             notdef_outline=True, drop_tables=["meta", "STAT"])
    subsetter = subset.Subsetter(options)
    subsetter.populate(unicodes=NO_WIDTH + [c for low, high in RANGES for c in range(low, high + 1)])
    subsetter.subset(font)
    file = f"{family.replace(' ', '')}-{style}"
    # Only regular and bold may share the name that old programs look at.
    old_family = family if style == "Regular" else f"{family} {style}"
    names = {1: old_family, 2: "Regular", 3: file, 4: f"{family} {style}", 6: file, 16: family, 17: style}
    for name in list(font["name"].names):
        if name.nameID in names:
            font["name"].setName(names[name.nameID], name.nameID, name.platformID, name.platEncID, name.langID)
    font.save(HERE / f"{file}.ttf")


with zipfile.ZipFile(sys.argv[1]) as release:
    for style in ["Regular", "Medium", "SemiBold"]:
        font = TTFont(io.BytesIO(release.read(f"geist-font/Geist/ttf/Geist-{style}.ttf")))
        save(font, "wgrs Sans", style)

# 450 is as dark as the regular Geist next to it.
mono = instancer.instantiateVariableFont(TTFont(sys.argv[2]), {"wght": 450, "ital": 0})
mono["OS/2"].usWeightClass = 400
mono["glyf"]["nowidth"] = Glyph()
mono["hmtx"]["nowidth"] = (0, 0)
mono.setGlyphOrder(mono["glyf"].glyphOrder)
for table in mono["cmap"].tables:
    if table.isUnicode():
        table.cmap.update(dict.fromkeys(NO_WIDTH, "nowidth"))
save(mono, "wgrs Mono", "Regular")
