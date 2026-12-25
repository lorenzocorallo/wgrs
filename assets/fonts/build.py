#!/usr/bin/env python3
"""Makes the fonts in this directory from a release of Geist. They are only needed again for a new release:

    curl -LO https://github.com/vercel/geist-font/releases/download/v1.10.0/geist-font-v1.10.0.zip
    sha256sum geist-font-v1.10.0.zip    # d1d0044f445342e257e83689207d38c0ebb027906b37f353d31ffb773af13232
    ./build.py geist-font-v1.10.0.zip   # needs fonttools

What changes: only letters, signs and features that the window can show stay, which leaves out ligatures, so
that commands and configs look like what they are. The families get names of their own, because a font of the
system with the same name would win. The mono font gets the two signs without a width that the view of commands
uses, so that no other font decides how they look.
"""

import io
import sys
import zipfile
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.ttLib.tables._g_l_y_f import Glyph

FONTS = {
    "Geist": ("wgrs Sans", ["Regular", "Medium", "SemiBold"]),
    "GeistMono": ("wgrs Mono", ["Regular", "Medium"]),
}
# Latin, Vietnamese, Cyrillic, punctuation, currencies, arrows and mathematical signs.
RANGES = [(0x20, 0x24F), (0x2B0, 0x36F), (0x400, 0x52F), (0x1E00, 0x1EFF), (0x2010, 0x2027), (0x2030, 0x205E),
          (0x2070, 0x209F), (0x20A0, 0x20BF), (0x2100, 0x214F), (0x2190, 0x21FF), (0x2200, 0x22FF)]
FEATURES = ["ccmp", "locl", "mark", "mkmk", "kern", "tnum", "case"]
NO_WIDTH = [0x200B, 0x2060]

here = Path(__file__).parent
with zipfile.ZipFile(sys.argv[1]) as release:
    (here / "OFL.txt").write_bytes(release.read("geist-font/OFL.txt"))
    for source, (family, styles) in FONTS.items():
        for style in styles:
            font = TTFont(io.BytesIO(release.read(f"geist-font/{source}/ttf/{source}-{style}.ttf")))
            if source == "GeistMono":
                font["glyf"]["nowidth"] = Glyph()
                font["hmtx"]["nowidth"] = (0, 0)
                font.setGlyphOrder(font["glyf"].glyphOrder)
                for table in font["cmap"].tables:
                    if table.isUnicode():
                        table.cmap.update(dict.fromkeys(NO_WIDTH, "nowidth"))
            options = subset.Options(layout_features=FEATURES, name_IDs=[0, 1, 2, 3, 4, 5, 6, 13, 14, 16, 17],
                                     notdef_outline=True, drop_tables=["meta"])
            subsetter = subset.Subsetter(options)
            subsetter.populate(unicodes=NO_WIDTH + [c for low, high in RANGES for c in range(low, high + 1)])
            subsetter.subset(font)
            for name in font["name"].names:
                if name.nameID in (1, 3, 4, 6, 16):
                    old, new = ("Geist Mono", family) if source == "GeistMono" else ("Geist", family)
                    text = str(name).replace(source + "-", family.replace(" ", "") + "-").replace(old, new)
                    font["name"].setName(text, name.nameID, name.platformID, name.platEncID, name.langID)
            font.save(here / f"{family.replace(' ', '')}-{style}.ttf")
