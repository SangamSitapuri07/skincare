#!/usr/bin/env python3
"""Regenerate every icon Tauri needs from one .ico file.

Windows-only, stdlib-only: no npm install, no `npx tauri icon`, no Pillow.
The `.ico` the user already drew is the source of truth and it is *kept* as
`icon.ico`, so the installer, the shortcut, the tray and Alt-Tab all show the
artwork they picked.

What gets written, and why each one exists:

    icon.ico            Windows exe, installer, shortcut, tray, Alt-Tab
    32x32.png           window icon, taskbar
    128x128.png         bundle icon list
    128x128@2x.png      bundle icon list (256 px)
    64x64.png           tray fallback on some Windows builds
    Square*Logo.png     Microsoft Store / WinUI tile assets
    StoreLogo.png       Store listing
    icon.png            Linux/generic 512 px
    icon.icns           macOS - skipped, and said so, when it cannot be built

Usage:

    python scripts/set-icon.py                      # looks for src-tauri/icons/logo.ico
    python scripts/set-icon.py path/to/your.ico     # or anywhere else

Run it from the repository root.
"""

from __future__ import annotations

import os
import shutil
import struct
import sys
import zlib

ICON_DIR = os.path.join("src-tauri", "icons")

# Sizes the PNG bundle entries need. 256 is the one Windows scales down from,
# so every other size is derived from it rather than from a smaller original.
PNG_SIZES = {
    "32x32.png": 32,
    "64x64.png": 64,
    "128x128.png": 128,
    "128x128@2x.png": 256,
    "icon.png": 512,
    "StoreLogo.png": 50,
    "Square30x30Logo.png": 30,
    "Square44x44Logo.png": 44,
    "Square71x71Logo.png": 71,
    "Square89x89Logo.png": 89,
    "Square107x107Logo.png": 107,
    "Square142x142Logo.png": 142,
    "Square150x150Logo.png": 150,
    "Square284x284Logo.png": 284,
    "Square310x310Logo.png": 310,
}

# The largest frame the .ico carries. 256 is the conventional ceiling.
SOURCE_PREFERENCE = 256


class IconError(Exception):
    """A problem the user can act on, not a traceback."""


# ---------------------------------------------------------------------------
# .ico parsing
# ---------------------------------------------------------------------------


def read_ico(path):
    """Return [(size, png_bytes), ...] for the PNG frames in an .ico file.

    Only PNG-compressed frames are handled. A DIB frame would need a full BMP
    decoder, and every icon exported by any tool since Vista is PNG at 256 and
    usually at the smaller sizes too. When only DIB frames exist this says so
    plainly instead of writing a broken set.
    """
    with open(path, "rb") as handle:
        data = handle.read()

    if len(data) < 6:
        raise IconError(f"{path} is too small to be an .ico file")

    reserved, kind, count = struct.unpack_from("<HHH", data, 0)
    if reserved != 0 or kind != 1:
        raise IconError(f"{path} is not an .ico file (header says type {kind})")
    if count == 0:
        raise IconError(f"{path} contains no images")

    frames = []
    for index in range(count):
        offset = 6 + index * 16
        if offset + 16 > len(data):
            break
        width, height, _, _, _, bpp, size, start = struct.unpack_from("<BBBBHHII", data, offset)

        # 0 means 256 in the .ico directory entry.
        side = width or 256
        blob = data[start : start + size]
        if blob.startswith(b"\x89PNG\r\n\x1a\n"):
            frames.append((side, blob))
        elif index == 0:
            dib_only = True  # noqa: F841 - remembered for the error below
            pass

    if not frames:
        raise IconError(
            f"{path} has no PNG frames.\n"
            "  Every frame is a legacy DIB bitmap. Re-export it as an .ico with\n"
            "  PNG compression (any online converter, or `npx tauri icon`)."
        )

    frames.sort(key=lambda pair: pair[0])
    return frames


def best_frame(frames):
    """The largest frame, which is what everything else is scaled from."""
    exact = [pair for pair in frames if pair[0] >= SOURCE_PREFERENCE]
    if exact:
        return exact[-1]
    return frames[-1]


# ---------------------------------------------------------------------------
# PNG decoding - just enough for RGBA and RGB icons
# ---------------------------------------------------------------------------


def _paeth(a, b, c):
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def decode_png(blob):
    """Decode a PNG into (width, height, bytearray RGBA).

    Handles bit depth 8, colour types 2 (RGB) and 6 (RGBA), no interlace -
    which covers what icon editors emit. Anything else raises, with the colour
    type named, rather than producing garbage pixels.
    """
    if blob[:8] != b"\x89PNG\r\n\x1a\n":
        raise IconError("frame is not a PNG")

    at = 8
    width = height = depth = colour = None
    idat = bytearray()

    while at + 8 <= len(blob):
        length, kind = struct.unpack_from(">I4s", blob, at)
        body = blob[at + 8 : at + 8 + length]
        at += 12 + length

        if kind == b"IHDR":
            width, height, depth, colour, _, _, interlace = struct.unpack_from(">IIBBBBB", body, 0)
            if depth != 8:
                raise IconError(f"icon frame uses {depth}-bit colour; 8-bit is required")
            if interlace:
                raise IconError("icon frame is interlaced; re-save it without interlacing")
            if colour not in (2, 6):
                raise IconError(
                    f"icon frame has colour type {colour}; RGB (2) or RGBA (6) is required"
                )
        elif kind == b"IDAT":
            idat += body
        elif kind == b"IEND":
            break

    if width is None:
        raise IconError("PNG has no IHDR chunk")

    channels = 4 if colour == 6 else 3
    stride = width * channels
    raw = zlib.decompress(bytes(idat))

    out = bytearray(width * height * 4)
    previous = bytearray(stride)

    pos = 0
    for y in range(height):
        if pos >= len(raw):
            raise IconError("PNG data ended early")
        filter_type = raw[pos]
        pos += 1
        line = bytearray(raw[pos : pos + stride])
        pos += stride
        if len(line) < stride:
            raise IconError("PNG row is short")

        for x in range(stride):
            left = line[x - channels] if x >= channels else 0
            up = previous[x]
            up_left = previous[x - channels] if x >= channels else 0
            if filter_type == 0:
                continue
            elif filter_type == 1:
                line[x] = (line[x] + left) & 0xFF
            elif filter_type == 2:
                line[x] = (line[x] + up) & 0xFF
            elif filter_type == 3:
                line[x] = (line[x] + ((left + up) >> 1)) & 0xFF
            elif filter_type == 4:
                line[x] = (line[x] + _paeth(left, up, up_left)) & 0xFF
            else:
                raise IconError(f"unknown PNG filter {filter_type}")

        row_start = y * width * 4
        if channels == 4:
            out[row_start : row_start + width * 4] = line
        else:
            for x in range(width):
                source = x * 3
                target = row_start + x * 4
                out[target] = line[source]
                out[target + 1] = line[source + 1]
                out[target + 2] = line[source + 2]
                out[target + 3] = 255

        previous = line

    return width, height, out


# ---------------------------------------------------------------------------
# Resampling and PNG encoding
# ---------------------------------------------------------------------------


def resize(source_width, source_height, pixels, target):
    """Box-filter downscale to a square `target` x `target`.

    Averaging the covered source pixels rather than picking the nearest one is
    what keeps a 256 -> 16 reduction readable: nearest-neighbour on a line-art
    logo at that ratio drops entire strokes.
    """
    if source_width == target and source_height == target:
        return bytearray(pixels)

    out = bytearray(target * target * 4)
    x_ratio = source_width / target
    y_ratio = source_height / target

    for ty in range(target):
        y0 = int(ty * y_ratio)
        y1 = max(y0 + 1, int((ty + 1) * y_ratio))
        for tx in range(target):
            x0 = int(tx * x_ratio)
            x1 = max(x0 + 1, int((tx + 1) * x_ratio))

            r = g = b = a = 0
            count = 0
            for sy in range(y0, min(y1, source_height)):
                base = (sy * source_width + x0) * 4
                for sx in range(x0, min(x1, source_width)):
                    at = base + (sx - x0) * 4
                    alpha = pixels[at + 3]
                    # Weight colour by alpha so transparent pixels do not drag
                    # the edge towards black.
                    r += pixels[at] * alpha
                    g += pixels[at + 1] * alpha
                    b += pixels[at + 2] * alpha
                    a += alpha
                    count += 1

            at = (ty * target + tx) * 4
            if a == 0 or count == 0:
                out[at : at + 4] = b"\x00\x00\x00\x00"
            else:
                out[at] = min(255, r // a)
                out[at + 1] = min(255, g // a)
                out[at + 2] = min(255, b // a)
                out[at + 3] = min(255, a // count)

    return out


def encode_png(width, height, pixels):
    """Minimal RGBA PNG encoder."""
    raw = bytearray()
    stride = width * 4
    for y in range(height):
        raw.append(0)  # filter: none
        raw += pixels[y * stride : (y + 1) * stride]

    def chunk(kind, body):
        return (
            struct.pack(">I", len(body))
            + kind
            + body
            + struct.pack(">I", zlib.crc32(kind + body) & 0xFFFFFFFF)
        )

    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(bytes(raw), 9))
        + chunk(b"IEND", b"")
    )


# ---------------------------------------------------------------------------
# icns - macOS only, best effort
# ---------------------------------------------------------------------------


ICNS_TYPES = [
    (b"icp4", 16),
    (b"icp5", 32),
    (b"icp6", 64),
    (b"ic07", 128),
    (b"ic08", 256),
    (b"ic09", 512),
    (b"ic11", 32),
    (b"ic12", 64),
    (b"ic13", 256),
    (b"ic14", 512),
]


def build_icns(source_width, source_height, pixels):
    """`icns` from the same artwork. Not needed to build a Windows installer."""
    entries = bytearray()
    for kind, side in ICNS_TYPES:
        scaled = resize(source_width, source_height, pixels, side)
        png = encode_png(side, side, scaled)
        entries += kind + struct.pack(">I", len(png) + 8) + png
    return b"icns" + struct.pack(">I", len(entries) + 8) + bytes(entries)


# ---------------------------------------------------------------------------
# main
# ---------------------------------------------------------------------------


def main(argv):
    if os.path.basename(os.getcwd()) == "src-tauri":
        os.chdir("..")

    candidate = argv[1] if len(argv) > 1 else os.path.join(ICON_DIR, "logo.ico")
    if not os.path.isfile(candidate):
        raise IconError(
            f"no icon found at {candidate}\n"
            "  Put your .ico at src-tauri/icons/logo.ico, or pass its path:\n"
            "  python scripts/set-icon.py C:\\path\\to\\your.ico"
        )

    print(f"source: {candidate}")
    frames = read_ico(candidate)
    print("frames: " + ", ".join(f"{side}px" for side, _ in frames))

    side, blob = best_frame(frames)
    width, height, pixels = decode_png(blob)
    print(f"using : {width}x{height}")

    if width != height:
        print(f"note  : {width}x{height} is not square; it will be squashed to a square")

    os.makedirs(ICON_DIR, exist_ok=True)

    # The .ico is copied rather than regenerated: it already carries the sizes
    # Windows asks for, and re-encoding it would only lose quality.
    target_ico = os.path.join(ICON_DIR, "icon.ico")
    if os.path.abspath(candidate) != os.path.abspath(target_ico):
        shutil.copyfile(candidate, target_ico)
        print(f"wrote : {target_ico} (copied)")
    else:
        print(f"wrote : {target_ico} (already in place)")

    for name, target in PNG_SIZES.items():
        scaled = resize(width, height, pixels, target)
        with open(os.path.join(ICON_DIR, name), "wb") as handle:
            handle.write(encode_png(target, target, scaled))
        print(f"wrote : {os.path.join(ICON_DIR, name)} ({target}x{target})")

    icns_path = os.path.join(ICON_DIR, "icon.icns")
    try:
        with open(icns_path, "wb") as handle:
            handle.write(build_icns(width, height, pixels))
        print(f"wrote : {icns_path}")
    except IconError as error:
        print(f"skipped: {icns_path} ({error})")

    print()
    print("Next: npm run build")
    print("      then check the tray, the shortcut and the installer.")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv))
    except IconError as error:
        print(f"\nicon: {error}", file=sys.stderr)
        sys.exit(1)
