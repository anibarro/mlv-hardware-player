#!/usr/bin/env python3
"""Pack MLVApp's text .fpm focus pixel maps into assets/focus_maps.bin.

usage: pack_focus_maps.py <MLV-App/pixel_maps> <out.bin>

Every sensor row is a handful of evenly spaced runs, so the 390 MB of text
shrinks to a few KB. Layout (little endian), then raw DEFLATE:
  u16 map_count, then per map: u32 camera, u16 width, u16 height, u16 rows,
  per row: u16 y, u16 runs, per run: u16 x0, u16 step, u16 count
"""
import collections, glob, os, re, struct, sys, zlib
from multiprocessing import Pool


def encode(path):
    cam, w, h = re.fullmatch(r"([0-9a-f]+)_(\d+)x(\d+)\.fpm", os.path.basename(path)).groups()
    rows = collections.defaultdict(set)
    for line in open(path):
        if not line.startswith("#"):
            x, y = line.split()[:2]
            rows[int(y)].add(int(x))
    out = [struct.pack("<IHHH", int(cam, 16), int(w), int(h), len(rows))]
    for y in sorted(rows):
        left, runs = set(rows[y]), []
        while left:
            x0 = min(left)
            best = (1, 8)
            for step in (8, 12, 24, 4, 16, 2, 1, 3, 6):
                n = 1
                while x0 + n * step in left:
                    n += 1
                if n > best[0]:
                    best = (n, step)
            n, step = best
            left.difference_update(range(x0, x0 + n * step, step))
            runs.append((x0, step, n))
        out.append(struct.pack("<HH", y, len(runs)) + b"".join(struct.pack("<HHH", *r) for r in runs))
    return b"".join(out)


if __name__ == "__main__":
    files = sorted(glob.glob(os.path.join(sys.argv[1], "*.fpm")))
    with Pool() as pool:
        maps = pool.map(encode, files, chunksize=4)
    c = zlib.compressobj(9, zlib.DEFLATED, -15)
    blob = c.compress(struct.pack("<H", len(maps)) + b"".join(maps)) + c.flush()
    open(sys.argv[2], "wb").write(blob)
    print(len(maps), "maps,", len(blob), "bytes")
