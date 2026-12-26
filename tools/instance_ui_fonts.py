#!/usr/bin/env python3
"""Cut the static interface font weights in assets/fonts from Instrument Sans.

egui has no variable-font support, so each weight Lumen uses is its own file.
Source: https://github.com/google/fonts/tree/main/ofl/instrumentsans (OFL 1.1).

    python3 -m venv /tmp/v && /tmp/v/bin/pip install fonttools
    /tmp/v/bin/python tools/instance_ui_fonts.py 'InstrumentSans[wdth,wght].ttf'
"""
import pathlib
import sys

from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

OUT = pathlib.Path(__file__).resolve().parent.parent / "assets" / "fonts"
WEIGHTS = {"Regular": 400, "Medium": 500, "SemiBold": 600}

for name, weight in WEIGHTS.items():
    font = instancer.instantiateVariableFont(
        TTFont(sys.argv[1]), {"wdth": 100, "wght": weight}, updateFontNames=True
    )
    font.save(OUT / f"InstrumentSans-{name}.ttf")
