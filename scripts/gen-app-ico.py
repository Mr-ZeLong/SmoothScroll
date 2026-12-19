#!/usr/bin/env python3
"""Generate assets/icons/app.ico from the raw RGBA icon assets.

The UI/tray icons are stored as raw RGBA (`icon-32.rgba`, `icon-64.rgba`,
`icon-128.rgba`). Windows PE resources need a real `.ico` container for the
executable's Explorer/taskbar icon; this script builds a multi-size 32-bpp
BMP-DIB ICO from those files (Vista+ icons are usually PNG-compressed, but
BMP-DIB works on every Windows version and at these sizes is tiny).

Usage: python3 scripts/gen-app-ico.py
Output: assets/icons/app.ico (32x32, 64x64, 128x128)
"""

from pathlib import Path
import struct

ROOT = Path(__file__).resolve().parent.parent
ICONS = ROOT / "assets" / "icons"
SIZES = [32, 64, 128]


def bmp_dib(rgba: bytes, size: int) -> bytes:
    assert len(rgba) == size * size * 4
    # BITMAPINFOHEADER: height is doubled to cover XOR pixels + AND mask.
    header = struct.pack(
        "<IiiHHIIiiII",
        40,  # biSize
        size,  # biWidth
        size * 2,  # biHeight (XOR + AND)
        1,  # biPlanes
        32,  # biBitCount
        0,  # biCompression = BI_RGB
        size * size * 4,  # biSizeImage (XOR bytes; AND mask is separate)
        0,
        0,
        0,
        0,
    )
    # XOR bitmap: bottom-up BGRA rows (raw assets are top-down RGBA).
    xor = bytearray()
    for y in range(size - 1, -1, -1):
        row = rgba[y * size * 4 : (y + 1) * size * 4]
        for x in range(size):
            r, g, b, a = row[x * 4 : x * 4 + 4]
            xor += bytes((b, g, r, a))
    # AND mask: 1 bit per pixel, rows padded to 4 bytes; zeros are fine for a
    # 32-bpp icon with an alpha channel.
    mask_row = ((size + 31) // 32) * 4
    and_mask = bytes(mask_row * size)
    return header + bytes(xor) + and_mask


def main() -> None:
    images = []
    for size in SIZES:
        rgba = (ICONS / f"icon-{size}.rgba").read_bytes()
        images.append((size, bmp_dib(rgba, size)))

    count = len(images)
    out = bytearray(struct.pack("<HHH", 0, 1, count))
    offset = 6 + 16 * count
    for size, data in images:
        out += struct.pack(
            "<BBBBHHII",
            0 if size >= 256 else size,
            0 if size >= 256 else size,
            0,
            0,
            1,
            32,
            len(data),
            offset,
        )
        offset += len(data)
    for _, data in images:
        out += data
    target = ICONS / "app.ico"
    target.write_bytes(out)
    print(f"wrote {target} ({len(out)} bytes, sizes={SIZES})")


if __name__ == "__main__":
    main()
