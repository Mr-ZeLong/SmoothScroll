#!/usr/bin/env python3
"""Generate assets/icons/app.ico from the raw RGBA icon assets.

The UI/tray icons are stored as raw RGBA (`icon-32.rgba`, `icon-64.rgba`,
`icon-128.rgba`). Windows PE resources need a real `.ico` container for the
executable's Explorer/taskbar icon; this script builds a multi-size 32-bpp
BMP-DIB ICO from those files (Vista+ icons are usually PNG-compressed, but
BMP-DIB works on every Windows version and at these sizes is tiny).

Usage:
  python3 scripts/gen-app-ico.py                 # regenerate assets/icons/app.ico
  python3 scripts/gen-app-ico.py --check         # verify it matches the RGBA assets (no writes)
  python3 scripts/gen-app-ico.py --output PATH   # write/check another .ico path
  python3 scripts/gen-app-ico.py --help

`--check` builds the ICO in memory and compares it byte-for-byte with the
existing file: exit 0 = up to date, 1 = missing/stale (or unreadable asset),
2 = bad usage. It never writes. The default mode overwrites the target, as
before (`assets/icons/app.ico` unless `--output` is given).
"""

import argparse
from pathlib import Path
import struct
import sys

ROOT = Path(__file__).resolve().parent.parent
ICONS = ROOT / "assets" / "icons"
SIZES = [32, 64, 128]
DEFAULT_OUTPUT = ICONS / "app.ico"


def bmp_dib(rgba: bytes, size: int) -> bytes:
    assert len(rgba) == size * size * 4, f"expected {size * size * 4} RGBA bytes, got {len(rgba)}"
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


def build_ico() -> bytes:
    """Build the multi-size ICO bytes from ICONS/icon-{32,64,128}.rgba."""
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
    return bytes(out)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(
        description=(
            "Build assets/icons/app.ico (32, 64 and 128 px, 32-bpp BMP-DIB) "
            "from assets/icons/icon-{32,64,128}.rgba."
        ),
        epilog=(
            "Without arguments the target .ico is overwritten. "
            "--check compares the in-memory build with the existing file and "
            "exits 1 when it is missing or stale; it never writes."
        ),
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="verify the existing .ico matches the RGBA assets instead of writing it (exit 1 if stale)",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=DEFAULT_OUTPUT,
        metavar="PATH",
        help=f".ico file to write or check (default: {DEFAULT_OUTPUT.relative_to(ROOT)})",
    )
    args = parser.parse_args(argv)

    try:
        data = build_ico()
    except OSError as err:
        print(f"gen-app-ico.py: error: cannot read RGBA icon assets: {err}", file=sys.stderr)
        return 1
    except AssertionError as err:
        print(f"gen-app-ico.py: error: bad RGBA icon asset: {err}", file=sys.stderr)
        return 1

    target = args.output
    if args.check:
        try:
            current = target.read_bytes()
        except FileNotFoundError:
            print(
                f"gen-app-ico.py: {target} does not exist "
                f"(run python3 scripts/gen-app-ico.py to generate it)",
                file=sys.stderr,
            )
            return 1
        except OSError as err:
            print(f"gen-app-ico.py: error: cannot read {target}: {err}", file=sys.stderr)
            return 1
        if current != data:
            print(
                f"gen-app-ico.py: {target} is STALE "
                f"(existing {len(current)} bytes, generated {len(data)} bytes); "
                f"run python3 scripts/gen-app-ico.py",
                file=sys.stderr,
            )
            return 1
        print(f"ok {target} matches the generated icon ({len(data)} bytes, sizes={SIZES})")
        return 0

    try:
        target.write_bytes(data)
    except OSError as err:
        print(f"gen-app-ico.py: error: cannot write {target}: {err}", file=sys.stderr)
        return 1
    print(f"wrote {target} ({len(data)} bytes, sizes={SIZES})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
