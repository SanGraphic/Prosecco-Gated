"""Cuts the overlay's fonts out of the variable Outfit and Figtree (both OFL).

    python make_fonts.py Outfit_wght.ttf Figtree_wght.ttf

ab_glyph reads the old `kern` table only, so the pairs in GPOS are copied there.
"""
import sys
from pathlib import Path
from fontTools.ttLib import TTFont, newTable
from fontTools.ttLib.tables._k_e_r_n import KernTable_format_0
from fontTools.varLib.instancer import instantiateVariableFont
from fontTools.subset import Subsetter, Options

TEXT = "".join(map(chr, range(0x20, 0x7F))) + "\u00a0°·×–—‘’“”…éèêëáàâäãåíìîïóòôöõúùûüçñßÉÈÁÀÂÄÓÖÚÜÇÑ"
CUTS = [(0, 400, "Outfit-400"), (0, 500, "Outfit-500"), (0, 600, "Outfit-600"),
        (1, 400, "Figtree-400"), (1, 500, "Figtree-500"), (1, 600, "Figtree-600")]


def pairs(font):
    out, order = {}, font.getGlyphSet().keys()
    gpos = font["GPOS"].table
    kern = {i for f in gpos.FeatureList.FeatureRecord if f.FeatureTag == "kern" for i in f.Feature.LookupListIndex}
    for i in sorted(kern):
        for sub in gpos.LookupList.Lookup[i].SubTable:
            sub = getattr(sub, "ExtSubTable", sub)
            if sub.LookupType != 2:
                continue
            for n, left in enumerate(sub.Coverage.glyphs):
                if sub.Format == 1:
                    for r in sub.PairSet[n].PairValueRecord:
                        value = getattr(r.Value1, "XAdvance", 0) if r.Value1 else 0
                        out.setdefault((left, r.SecondGlyph), value)
                else:
                    row = sub.Class1Record[sub.ClassDef1.classDefs.get(left, 0)].Class2Record
                    for right in order:
                        v = row[sub.ClassDef2.classDefs.get(right, 0)].Value1
                        value = getattr(v, "XAdvance", 0) if v else 0
                        if value:
                            out.setdefault((left, right), value)
    return {k: v for k, v in out.items() if v}


here = Path(__file__).parent
for source, weight, name in CUTS:
    font = instantiateVariableFont(TTFont(sys.argv[1 + source]), {"wght": weight})
    options = Options(layout_features=["kern"], hinting=False, notdef_outline=True, name_IDs=[0, 1, 2, 13, 14])
    cut = Subsetter(options)
    cut.populate(text=TEXT)
    cut.subset(font)
    table = KernTable_format_0(apple=False)
    table.coverage, table.version, table.kernTable = 1, 0, pairs(font)
    font["kern"] = newTable("kern")
    font["kern"].version, font["kern"].kernTables = 0, [table]
    for tag in ("GPOS", "GSUB", "GDEF", "STAT"):
        if tag in font:
            del font[tag]
    font.save(here / f"{name}.ttf")
    print(name, len(table.kernTable), font["head"].unitsPerEm, font["OS/2"].sCapHeight, font["OS/2"].sxHeight)
