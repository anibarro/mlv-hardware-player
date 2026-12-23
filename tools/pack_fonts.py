"""Makes the small fonts in assets/fonts.

Needs fonttools and brotli, and the unpacked npm packages `inter-ui` 4.1.1 and
`@phosphor-icons/web` 2.1.2:

    python3 tools/pack_fonts.py INTER_PACKAGE PHOSPHOR_PACKAGE
"""

import pathlib
import sys

from fontTools import subset
from fontTools.ttLib import TTFont

OUT = pathlib.Path(__file__).parent.parent / "assets/fonts"
# Latin, Greek and Cyrillic, with punctuation.
TEXT = [
    *range(0x20, 0x7F), *range(0xA0, 0x180), *range(0x218, 0x21C), *range(0x370, 0x460), 0x490, 0x491,
    *range(0x1E00, 0x1F00), *range(0x2010, 0x2027), 0x2030, 0x2032, 0x2033, 0x2039, 0x203A, 0x20AC, 0x2122,
    0x2212, 0x2260, 0x2264, 0x2265,
]
# The glyphs listed in src/ui.rs.
ICONS = {
    "fill/Phosphor-Fill": [0xE3D0, 0xE39E, 0xE5A4, 0xE5A6],
    "regular/Phosphor": [0xE3F6, 0xE44A, 0xE45A, 0xE256, 0xE2CE, 0xE434, 0xE1D0, 0xE1CE, 0xE138, 0xE13A, 0xE4E0],
}


def save(font, chars, name, features):
    options = subset.Options(layout_features=features, hinting=False, notdef_outline=True)
    s = subset.Subsetter(options)
    s.populate(unicodes=chars)
    s.subset(font)
    # Phosphor's side bearings are all 0, which would shift the drawings.
    for glyph, (width, _) in list(font["hmtx"].metrics.items()):
        outline = font["glyf"][glyph]
        outline.recalcBounds(font["glyf"])
        font["hmtx"][glyph] = (width, getattr(outline, "xMin", 0))
    font.flavor = None
    font.save(OUT / f"{name}.ttf")


def equal_digits(font):
    """Digits of equal width, so that running times don't wobble."""
    table = font["GSUB"].table
    swap = {}
    for record in table.FeatureList.FeatureRecord:
        if record.FeatureTag == "tnum":
            for i in record.Feature.LookupListIndex:
                for sub in table.LookupList.Lookup[i].SubTable:
                    swap.update(getattr(sub, "ExtSubTable", sub).mapping)
    for t in font["cmap"].tables:
        for c in map(ord, "0123456789:"):
            if t.isUnicode() and t.cmap.get(c) in swap:
                t.cmap[c] = swap[t.cmap[c]]


inter, phosphor = map(pathlib.Path, sys.argv[1:])
for weight in ("Regular", "SemiBold"):
    font = TTFont(inter / f"web/Inter-{weight}.woff2")
    equal_digits(font)
    save(font, TEXT, f"Inter-{weight}", ["kern"])
for file, chars in ICONS.items():
    name = "Phosphor-Fill" if "Fill" in file else "Phosphor-Regular"
    save(TTFont(phosphor / f"src/{file}.ttf"), chars, name, [])
