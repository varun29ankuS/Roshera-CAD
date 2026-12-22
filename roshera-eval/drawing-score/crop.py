"""Enlarge part of a work drawing for reading: python crop.py <part> x0 y0 x1 y1 [k] -> runs/crop.png"""
import os, sys
from PIL import Image
import guard
p = sys.argv[1]
guard.allow(part_id=p)
b = [int(v) for v in sys.argv[2:6]]
k = float(sys.argv[6]) if len(sys.argv) > 6 else 2
im = Image.open(os.path.join(guard.DATA, "work_png", p + "_image_001.png")).convert("RGB").crop(b)
im.resize((int(im.width * k), int(im.height * k)), Image.LANCZOS).save(os.path.join(guard.HERE, "runs", "crop.png"))
