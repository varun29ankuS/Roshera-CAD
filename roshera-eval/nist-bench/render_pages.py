"""Render a NIST test-case drawing (PDF) into the images the building agent sees.

Usage: render_pages.py <drawing.pdf> <out_dir>

For every page it writes:
  p<N>_full.png        the whole page, long edge 1568 px (what the model sees unscaled)
  p<N>_q<R><C>.png     the page cut into a 2 x 2 grid with 8 % overlap, each cut
                       rendered from a 300 dpi raster, so small dimension text stays legible
and prints a JSON list of the files in reading order.
"""
import json
import sys
from pathlib import Path

import pypdfium2 as pdfium

FULL_LONG_EDGE = 1568
TILE_DPI = 300
GRID = 2
OVERLAP = 0.08


def render(pdf_path: Path, out_dir: Path) -> list[str]:
    out_dir.mkdir(parents=True, exist_ok=True)
    pdf = pdfium.PdfDocument(str(pdf_path))
    files: list[str] = []
    for index in range(len(pdf)):
        page = pdf[index]
        width_pt, height_pt = page.get_size()
        n = index + 1

        full_scale = FULL_LONG_EDGE / max(width_pt, height_pt)
        full = page.render(scale=full_scale).to_pil().convert("RGB")
        full_path = out_dir / f"p{n}_full.png"
        full.save(full_path)
        files.append(full_path.name)

        big = page.render(scale=TILE_DPI / 72).to_pil().convert("RGB")
        bw, bh = big.size
        cell_w, cell_h = bw / GRID, bh / GRID
        pad_w, pad_h = cell_w * OVERLAP, cell_h * OVERLAP
        for row in range(GRID):
            for col in range(GRID):
                left = max(0, int(col * cell_w - pad_w))
                top = max(0, int(row * cell_h - pad_h))
                right = min(bw, int((col + 1) * cell_w + pad_w))
                bottom = min(bh, int((row + 1) * cell_h + pad_h))
                tile_path = out_dir / f"p{n}_q{row + 1}{col + 1}.png"
                big.crop((left, top, right, bottom)).save(tile_path)
                files.append(tile_path.name)
    return files


def main() -> int:
    pdf_path, out_dir = Path(sys.argv[1]), Path(sys.argv[2])
    print(json.dumps(render(pdf_path, out_dir)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
