#!/usr/bin/env python3
"""Generate dark-themed Windows app icon (windows/app.ico) and 64x64 RGBA bytes (windows/icon_64.rgba)."""

from __future__ import annotations

import math
import os
import struct
import zlib
from pathlib import Path


def clamp(v: float, lo: float = 0.0, hi: float = 1.0) -> float:
    return lo if v < lo else (hi if v > hi else v)


def lerp(a: float, b: float, t: float) -> float:
    return a + (b - a) * t


def blend(dst: tuple[float, float, float, float], src: tuple[float, float, float, float]) -> tuple[float, float, float, float]:
    sa = src[3]
    if sa <= 0.0:
        return dst
    da = dst[3]
    out_a = sa + da * (1.0 - sa)
    if out_a <= 1e-6:
        return (0.0, 0.0, 0.0, 0.0)
    r = (src[0] * sa + dst[0] * da * (1.0 - sa)) / out_a
    g = (src[1] * sa + dst[1] * da * (1.0 - sa)) / out_a
    b = (src[2] * sa + dst[2] * da * (1.0 - sa)) / out_a
    return (r, g, b, out_a)


def sd_rounded_box(px: float, py: float, cx: float, cy: float, hx: float, hy: float, r: float) -> float:
    dx = abs(px - cx) - (hx - r)
    dy = abs(py - cy) - (hy - r)
    return math.hypot(max(dx, 0.0), max(dy, 0.0)) + min(max(dx, dy), 0.0) - r


def dist_to_segment(px: float, py: float, ax: float, ay: float, bx: float, by: float) -> float:
    abx = bx - ax
    aby = by - ay
    ab2 = abx * abx + aby * aby
    if ab2 <= 1e-9:
        return math.hypot(px - ax, py - ay)
    t = clamp(((px - ax) * abx + (py - ay) * aby) / ab2)
    return math.hypot(px - (ax + abx * t), py - (ay + aby * t))


def cov(sd: float, aa: float) -> float:
    return clamp(0.5 - sd / aa)


def render_rgba(size: int) -> bytes:
    """Render icon in a 1024x1024 virtual coordinate space (y-down, matching visual layout)."""
    out = bytearray(size * size * 4)
    scale = 1024.0 / size
    aa = max(scale * 1.1, 1.0)

    # Background rounded rect: [48..976], radius 210
    bg_cx, bg_cy, bg_hx, bg_hy, bg_r = 512.0, 512.0, 464.0, 464.0, 210.0

    # 4 telemetry bars (y-down: bottom at y = 804)
    bar_colors = [
        (0.22, 0.74, 0.97, 0.95),
        (0.06, 0.73, 0.51, 0.95),
        (0.96, 0.62, 0.04, 0.95),
        (0.65, 0.55, 0.98, 0.95),
    ]
    bar_heights = [260.0, 440.0, 600.0, 380.0]
    bars = []
    for i in range(4):
        bx = 220.0 + i * 155.0
        bw = 105.0
        bh = bar_heights[i]
        bottom = 804.0
        top = bottom - bh
        bars.append((bx + bw * 0.5, (top + bottom) * 0.5, bw * 0.5, bh * 0.5, 24.0, bar_colors[i]))

    # Pulse/lightning waveform polyline (y-down matching build.sh visually)
    bolt_pts = [
        (190.0, 314.0),
        (370.0, 314.0),
        (465.0, 194.0),
        (570.0, 434.0),
        (665.0, 274.0),
        (835.0, 274.0),
    ]
    bolt_half_w = 18.0 if size >= 48 else 26.0
    bolt_glow_w = 42.0 if size >= 48 else 48.0
    bolt_color = (0.22, 0.88, 0.96, 1.0)
    border_color = (0.22, 0.74, 0.97, 0.48)

    for y in range(size):
        py = (y + 0.5) * scale
        for x in range(size):
            px = (x + 0.5) * scale
            col = (0.0, 0.0, 0.0, 0.0)

            d_bg = sd_rounded_box(px, py, bg_cx, bg_cy, bg_hx, bg_hy, bg_r)
            a_bg = cov(d_bg, aa)
            if a_bg > 0.0:
                t = clamp((px + py - 96.0) / (1856.0 - 96.0))
                gr = lerp(0.03, 0.09, t)
                gg = lerp(0.07, 0.14, t)
                gb = lerp(0.16, 0.30, t)
                col = blend(col, (gr, gg, gb, a_bg))

            # Subtle inner border stroke
            border_hw = 7.5 if size >= 48 else 12.0
            a_bd = cov(abs(d_bg + border_hw) - border_hw, aa)
            if a_bd > 0.0:
                col = blend(col, (border_color[0], border_color[1], border_color[2], border_color[3] * a_bd))

            # Telemetry bars
            for cx, cy, hx, hy, r, bc in bars:
                db = sd_rounded_box(px, py, cx, cy, hx, hy, r)
                ab = cov(db, aa)
                if ab > 0.0:
                    # Slight vertical sheen inside bar
                    v_t = clamp((py - (cy - hy)) / max(hy * 2.0, 1.0))
                    r_b = clamp(bc[0] * lerp(1.08, 0.85, v_t))
                    g_b = clamp(bc[1] * lerp(1.08, 0.85, v_t))
                    b_b = clamp(bc[2] * lerp(1.08, 0.85, v_t))
                    col = blend(col, (r_b, g_b, b_b, bc[3] * ab))

            # Lightning / pulse line
            d_min = 1e9
            for i in range(len(bolt_pts) - 1):
                ax, ay = bolt_pts[i]
                bx, by = bolt_pts[i + 1]
                d = dist_to_segment(px, py, ax, ay, bx, by)
                if d < d_min:
                    d_min = d

            # Soft cyan glow under the bolt
            if d_min < bolt_glow_w:
                glow_a = (1.0 - d_min / bolt_glow_w) ** 2 * 0.28
                col = blend(col, (0.10, 0.78, 0.96, glow_a))

            # Crisp bolt stroke
            a_bolt = cov(d_min - bolt_half_w, aa)
            if a_bolt > 0.0:
                col = blend(col, (bolt_color[0], bolt_color[1], bolt_color[2], a_bolt))

            idx = (y * size + x) * 4
            out[idx] = int(round(clamp(col[0]) * 255.0))
            out[idx + 1] = int(round(clamp(col[1]) * 255.0))
            out[idx + 2] = int(round(clamp(col[2]) * 255.0))
            out[idx + 3] = int(round(clamp(col[3]) * 255.0))

    return bytes(out)


def encode_png(size: int, rgba: bytes) -> bytes:
    def chunk(tag: bytes, data: bytes) -> bytes:
        crc = zlib.crc32(tag + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)

    raw = bytearray()
    stride = size * 4
    for y in range(size):
        raw.append(0)  # filter type 0 (None)
        raw.extend(rgba[y * stride : (y + 1) * stride])

    ihdr = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), level=9)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", idat) + chunk(b"IEND", b"")


def write_ico(out_path: Path, png_entries: list[tuple[int, bytes]]) -> None:
    count = len(png_entries)
    header = struct.pack("<HHH", 0, 1, count)
    dir_entries = bytearray()
    payload = bytearray()
    offset = 6 + 16 * count
    for sz, png in png_entries:
        w = 0 if sz >= 256 else sz
        h = 0 if sz >= 256 else sz
        dir_entries.extend(struct.pack("<BBBBHHII", w, h, 0, 0, 1, 32, len(png), offset))
        payload.extend(png)
        offset += len(png)
    out_path.write_bytes(header + dir_entries + payload)


def main() -> None:
    out_dir = Path(__file__).resolve().parent
    out_dir.mkdir(parents=True, exist_ok=True)
    sizes = [256, 128, 64, 48, 32, 16]
    entries: list[tuple[int, bytes]] = []
    rgba_64 = b""
    for sz in sizes:
        rgba = render_rgba(sz)
        if sz == 64:
            rgba_64 = rgba
        entries.append((sz, encode_png(sz, rgba)))

    ico_path = out_dir / "app.ico"
    rgba_path = out_dir / "icon_64.rgba"
    write_ico(ico_path, entries)
    rgba_path.write_bytes(rgba_64)
    print(f"Generated {ico_path} ({ico_path.stat().st_size} bytes)")
    print(f"Generated {rgba_path} ({rgba_path.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
