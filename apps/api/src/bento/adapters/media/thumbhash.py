"""ThumbHash encoder: a ≤ 32-byte placeholder of an image (colour, shape, alpha), decoded by the clients.

Pure-Python port of `rgbaToThumbHash` from https://github.com/evanw/thumbhash (Copyright (c) 2023 Evan Wallace,
MIT License). The bit layout must stay identical to the reference: web and Android decode these bytes with
their own ports of `thumbHashToRGBA`. JavaScript's `Math.round` (half up) is reproduced by `_round`.
"""

from __future__ import annotations

import math

MAX_SIDE = 100


def rgba_to_thumbhash(w: int, h: int, rgba: bytes) -> bytes:
    """Encode `w`×`h` RGBA8 pixels (row-major, ≤ 100×100) into a ThumbHash."""
    if w <= 0 or h <= 0 or w > MAX_SIDE or h > MAX_SIDE:
        raise ValueError(f"{w}x{h} doesn't fit in {MAX_SIDE}x{MAX_SIDE}")
    if len(rgba) != w * h * 4:
        raise ValueError("rgba must hold w * h * 4 bytes")
    pixels = w * h

    avg_r = avg_g = avg_b = avg_a = 0.0
    for j in range(0, pixels * 4, 4):
        alpha = rgba[j + 3] / 255
        avg_r += alpha / 255 * rgba[j]
        avg_g += alpha / 255 * rgba[j + 1]
        avg_b += alpha / 255 * rgba[j + 2]
        avg_a += alpha
    if avg_a:
        avg_r /= avg_a
        avg_g /= avg_a
        avg_b /= avg_a

    has_alpha = avg_a < pixels
    l_limit = 5 if has_alpha else 7  # fewer luminance bits when alpha needs room
    lx = max(1, _round(l_limit * w / max(w, h)))
    ly = max(1, _round(l_limit * h / max(w, h)))
    lum: list[float] = []
    p: list[float] = []  # yellow - blue
    q: list[float] = []  # red - green
    a: list[float] = []

    # RGBA -> LPQA, composited atop the average colour.
    for j in range(0, pixels * 4, 4):
        alpha = rgba[j + 3] / 255
        r = avg_r * (1 - alpha) + alpha / 255 * rgba[j]
        g = avg_g * (1 - alpha) + alpha / 255 * rgba[j + 1]
        b = avg_b * (1 - alpha) + alpha / 255 * rgba[j + 2]
        lum.append((r + g + b) / 3)
        p.append((r + g) / 2 - b)
        q.append(r - g)
        a.append(alpha)

    def encode_channel(channel: list[float], nx: int, ny: int) -> tuple[float, list[float], float]:
        dc = 0.0
        ac: list[float] = []
        scale = 0.0
        for cy in range(ny):
            cx = 0
            while cx * ny < nx * (ny - cy):
                fx = [math.cos(math.pi / w * cx * (x + 0.5)) for x in range(w)]
                f = 0.0
                for y in range(h):
                    fy = math.cos(math.pi / h * cy * (y + 0.5))
                    row = channel[y * w : (y + 1) * w]
                    f += fy * math.sumprod(row, fx)
                f /= pixels
                if cx or cy:
                    ac.append(f)
                    scale = max(scale, abs(f))
                else:
                    dc = f
                cx += 1
        if scale:
            ac = [0.5 + 0.5 / scale * value for value in ac]
        return dc, ac, scale

    l_dc, l_ac, l_scale = encode_channel(lum, max(3, lx), max(3, ly))
    p_dc, p_ac, p_scale = encode_channel(p, 3, 3)
    q_dc, q_ac, q_scale = encode_channel(q, 3, 3)
    a_dc, a_ac, a_scale = encode_channel(a, 5, 5) if has_alpha else (0.0, [], 0.0)

    is_landscape = w > h
    header24 = (
        _round(63 * l_dc)
        | (_round(31.5 + 31.5 * p_dc) << 6)
        | (_round(31.5 + 31.5 * q_dc) << 12)
        | (_round(31 * l_scale) << 18)
        | (int(has_alpha) << 23)
    )
    header16 = (
        (ly if is_landscape else lx)
        | (_round(63 * p_scale) << 3)
        | (_round(63 * q_scale) << 9)
        | (int(is_landscape) << 15)
    )
    out = [header24 & 255, (header24 >> 8) & 255, header24 >> 16, header16 & 255, header16 >> 8]
    if has_alpha:
        out.append(_round(15 * a_dc) | (_round(15 * a_scale) << 4))
    ac_start = len(out)
    ac_index = 0
    for channel_ac in (l_ac, p_ac, q_ac, a_ac) if has_alpha else (l_ac, p_ac, q_ac):
        for value in channel_ac:
            position = ac_start + (ac_index >> 1)
            while len(out) <= position:
                out.append(0)
            out[position] |= _round(15 * value) << ((ac_index & 1) << 2)
            ac_index += 1
    return bytes(out)


def _round(value: float) -> int:
    return math.floor(value + 0.5)
