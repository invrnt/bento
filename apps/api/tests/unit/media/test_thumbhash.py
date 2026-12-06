from __future__ import annotations

import base64
import math

import pytest

from bento.adapters.media.thumbhash import rgba_to_thumbhash


# Pure-Python port of `thumbHashToRGBA` / `thumbHashToApproximateAspectRatio` from
# https://github.com/evanw/thumbhash (Copyright (c) 2023 Evan Wallace, MIT License), used to check the encoder.
def approximate_aspect_ratio(hash_: bytes) -> float:
    header = hash_[3]
    has_alpha = hash_[2] & 0x80
    is_landscape = hash_[4] & 0x80
    lx = (5 if has_alpha else 7) if is_landscape else header & 7
    ly = header & 7 if is_landscape else (5 if has_alpha else 7)
    return lx / ly


def thumbhash_to_rgba(hash_: bytes) -> tuple[int, int, bytes]:
    header24 = hash_[0] | (hash_[1] << 8) | (hash_[2] << 16)
    header16 = hash_[3] | (hash_[4] << 8)
    l_dc = (header24 & 63) / 63
    p_dc = ((header24 >> 6) & 63) / 31.5 - 1
    q_dc = ((header24 >> 12) & 63) / 31.5 - 1
    l_scale = ((header24 >> 18) & 31) / 31
    has_alpha = header24 >> 23
    p_scale = ((header16 >> 3) & 63) / 63
    q_scale = ((header16 >> 9) & 63) / 63
    is_landscape = header16 >> 15
    lx = max(3, (5 if has_alpha else 7) if is_landscape else header16 & 7)
    ly = max(3, header16 & 7 if is_landscape else (5 if has_alpha else 7))
    a_dc = (hash_[5] & 15) / 15 if has_alpha else 1.0
    a_scale = (hash_[5] >> 4) / 15
    ac_start = 6 if has_alpha else 5
    ac_index = 0

    def decode_channel(nx: int, ny: int, scale: float) -> list[float]:
        nonlocal ac_index
        ac: list[float] = []
        for cy in range(ny):
            cx = 0 if cy else 1
            while cx * ny < nx * (ny - cy):
                nibble = (hash_[ac_start + (ac_index >> 1)] >> ((ac_index & 1) << 2)) & 15
                ac.append((nibble / 7.5 - 1) * scale)
                ac_index += 1
                cx += 1
        return ac

    l_ac = decode_channel(lx, ly, l_scale)
    p_ac = decode_channel(3, 3, p_scale * 1.25)
    q_ac = decode_channel(3, 3, q_scale * 1.25)
    a_ac = decode_channel(5, 5, a_scale) if has_alpha else []

    ratio = approximate_aspect_ratio(hash_)
    w = round(32 if ratio > 1 else 32 * ratio)
    h = round(32 / ratio if ratio > 1 else 32)
    out = bytearray(w * h * 4)
    i = 0
    for y in range(h):
        for x in range(w):
            lum, p, q, a = l_dc, p_dc, q_dc, a_dc
            fx = [math.cos(math.pi / w * (x + 0.5) * cx) for cx in range(max(lx, 5 if has_alpha else 3))]
            fy = [math.cos(math.pi / h * (y + 0.5) * cy) for cy in range(max(ly, 5 if has_alpha else 3))]
            j = 0
            for cy in range(ly):
                cx = 0 if cy else 1
                while cx * ly < lx * (ly - cy):
                    lum += l_ac[j] * fx[cx] * fy[cy] * 2
                    j += 1
                    cx += 1
            j = 0
            for cy in range(3):
                for cx in range(0 if cy else 1, 3 - cy):
                    f = fx[cx] * fy[cy] * 2
                    p += p_ac[j] * f
                    q += q_ac[j] * f
                    j += 1
            if has_alpha:
                j = 0
                for cy in range(5):
                    for cx in range(0 if cy else 1, 5 - cy):
                        a += a_ac[j] * fx[cx] * fy[cy] * 2
                        j += 1
            b = lum - 2 / 3 * p
            r = (3 * lum - b + q) / 2
            g = r - q
            out[i : i + 4] = bytes(int(max(0, 255 * min(1, value))) for value in (r, g, b, a))
            i += 4
    return w, h, bytes(out)


def _image(w: int, h: int, pixel) -> bytes:  # type: ignore[no-untyped-def]
    return b"".join(bytes(pixel(x, y)) for y in range(h) for x in range(w))


def _average(rgba: bytes) -> tuple[float, float, float, float]:
    count = len(rgba) // 4
    return tuple(sum(rgba[k::4]) / count for k in range(4))  # type: ignore[return-value]


def _gradient(x: int, y: int) -> tuple[int, int, int, int]:
    return (255 - x * 6, 40 + y * 4, x * 6, 255)


# Vector derived from this port for the 40×20 gradient below; it pins the bit layout against regressions.
GRADIENT_VECTOR = "m3cGlJh4eHhwiIiHiIePh/ioiA=="


def test_solid_colour_header_matches_hand_computed_constants() -> None:
    # Pure red: L = 1/3 -> 21, P = 0.5 -> 47, Q = 1 -> 63, no alpha; 8×8 is square, so lx = 7 and no AC scale.
    encoded = rgba_to_thumbhash(8, 8, _image(8, 8, lambda x, y: (255, 0, 0, 255)))
    assert list(encoded[:5]) == [213, 251, 3, 7, 0]
    assert len(encoded) == 24
    _, _, decoded = thumbhash_to_rgba(encoded)
    r, g, b, a = _average(decoded)
    assert r > 245 and g < 10 and b < 10 and a == 255


def test_gradient_round_trips_shape_and_colour() -> None:
    encoded = rgba_to_thumbhash(40, 20, _image(40, 20, _gradient))
    assert base64.b64encode(encoded).decode() == GRADIENT_VECTOR
    assert len(encoded) <= 32
    assert approximate_aspect_ratio(encoded) == pytest.approx(7 / 4)
    w, h, decoded = thumbhash_to_rgba(encoded)
    assert (w, h) == (32, 18)
    left = decoded[(h // 2 * w) * 4 : (h // 2 * w) * 4 + 4]
    right = decoded[(h // 2 * w + w - 1) * 4 : (h // 2 * w + w - 1) * 4 + 4]
    assert left[0] > right[0] + 100 and right[2] > left[2] + 100
    source_avg = _average(_image(40, 20, _gradient))
    decoded_avg = _average(decoded)
    assert all(abs(s - d) < 16 for s, d in zip(source_avg[:3], decoded_avg[:3], strict=True))


def test_portrait_and_alpha_are_encoded() -> None:
    def half_transparent(x: int, y: int) -> tuple[int, int, int, int]:
        return (0, 0, 255, 255 if y < 15 else 0)

    encoded = rgba_to_thumbhash(10, 30, _image(10, 30, half_transparent))
    assert encoded[2] & 0x80  # has alpha
    assert not encoded[4] & 0x80  # portrait
    assert approximate_aspect_ratio(encoded) < 1
    w, h, decoded = thumbhash_to_rgba(encoded)
    assert h == 32 and w < h
    top_alpha = decoded[3]
    bottom_alpha = decoded[(h - 1) * w * 4 + 3]
    assert top_alpha > 200 and bottom_alpha < 60


def test_rejects_images_larger_than_100_px_or_bad_buffers() -> None:
    with pytest.raises(ValueError, match="doesn't fit in"):
        rgba_to_thumbhash(101, 10, bytes(101 * 10 * 4))
    with pytest.raises(ValueError, match="rgba must hold"):
        rgba_to_thumbhash(4, 4, bytes(10))
