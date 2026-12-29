"""Shrinks Geist Mono Highlight to the install commands on the page.

The font highlights code inside its own shaping rules, so the full file is
857 KB. The commands never change at runtime, so this keeps only the glyphs
they pass through while being shaped. Run it again after editing a command in
index.html (index.test.ts fails until COMMANDS there matches):

  pip install fonttools brotli uharfbuzz
  curl -fsSLO https://geist-mono-highlight.vercel.app/GeistMonoHighlight.woff2
  python3 scripts/shrink-font.py GeistMonoHighlight.woff2
"""
import html
import re
import sys
import tempfile
from pathlib import Path

import uharfbuzz as hb
from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.ttLib.tables.C_P_A_L_ import Color
from fontTools.varLib import instancer

SITE = Path(__file__).resolve().parent.parent
OUT = SITE / "public/fonts/geist-mono-highlight-install.woff2"
AXES = {"THME": 1, "DPTH": 100}
KEYWORD, INK_ORANGE = "#BD2864FF", "#B9500CFF"  # the theme's keyword colour, and the page's

page = (SITE / "index.html").read_text()
commands = [html.unescape(c) for c in re.findall(r'<div class="cmd"><pre>.*?<code>(.*?)</code>', page)]
assert commands, "no install commands found in index.html"
commands = sorted(set(commands))
# A phone wraps the command, and browsers shape each wrapped line on its own.
pieces = sorted({p for c in commands for i in range(1, len(c) + 1) for p in (c[:i], c[i - 1 :])})

font = instancer.instantiateVariableFont(TTFont(sys.argv[1]), AXES)
font.flavor = None


def shape(path, seen=None):
    """The final glyphs of each piece, noting every glyph used on the way."""
    hb_font = hb.Font(hb.Face(hb.Blob.from_file_path(path)))
    lines = []
    for piece in pieces:
        buf = hb.Buffer()
        buf.add_str(piece)
        buf.guess_segment_properties()
        if seen is not None:
            buf.set_message_func(lambda _: seen.update(i.codepoint for i in buf.glyph_infos) or True)
        hb.shape(hb_font, buf, {"kern": False})
        lines.append([i.codepoint for i in buf.glyph_infos])
    return lines


with tempfile.TemporaryDirectory() as tmp:
    full, small = f"{tmp}/full.ttf", f"{tmp}/small.ttf"
    font.save(full)
    seen = set()
    before = shape(full, seen)

    options = subset.Options(layout_closure=False, layout_features=["*"], notdef_outline=True, retain_gids=False)
    options.name_IDs = ["*"]  # keeps the copyright and licence
    options.drop_tables += ["meta"]
    order = font.getGlyphOrder()
    sub = subset.Subsetter(options)
    sub.populate(gids=sorted(seen), text="".join(commands))
    sub.subset(font)
    light = font["CPAL"].palettes[0]
    assert KEYWORD in map(str, light)
    light[:] = [Color.fromHex(INK_ORANGE) if str(c) == KEYWORD else c for c in light]
    font.save(small)

    # The small font must end on the same glyphs as the full one.
    after, kept = shape(small), font.getGlyphOrder()
    assert [[order[g] for g in line] for line in before] == [[kept[g] for g in line] for line in after]

    font.flavor = "woff2"
    font.save(OUT)

print(f"{OUT.relative_to(SITE)}: {OUT.stat().st_size} bytes for {commands}")
