"""Rebuild AppIcon.icns on macOS with librsvg and Apple's iconutil."""
from pathlib import Path
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ART = HERE.parents[2] / "crates/bt-web/src/workspace/sather"

# iconutil accepts these nominal point sizes. A Retina image keeps its
# nominal artwork even when a larger optical variant has the same pixel count.
with tempfile.TemporaryDirectory() as temp:
    icons = Path(temp) / "AppIcon.iconset"
    icons.mkdir()
    for size in (16, 32, 128, 256, 512):
        svg = ART / ("Sather.svg" if size >= 192 else f"Sather-{size}.svg")
        for scale, suffix in ((1, ""), (2, "@2x")):
            png = icons / f"icon_{size}x{size}{suffix}.png"
            subprocess.run(["rsvg-convert", "-w", str(size * scale), "-o", png, svg], check=True)
    subprocess.run(["iconutil", "-c", "icns", "-o", HERE / "AppIcon.icns", icons], check=True)
