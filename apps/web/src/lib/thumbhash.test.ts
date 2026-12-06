import { describe, expect, it } from "vitest";

import {
  base64ToBytes,
  safeThumbHashToDataURL,
  thumbHashToApproximateAspectRatio,
  thumbHashToDataURL,
  thumbHashToRGBA,
} from "./thumbhash";

/** A hash with only DC terms (all AC scales 0): a flat colour. */
function dcOnlyHash({
  l,
  p,
  q,
  landscape = false,
  size = 7,
}: {
  l: number;
  p: number;
  q: number;
  landscape?: boolean;
  size?: number;
}) {
  const header24 = l | (p << 6) | (q << 12); // l_scale 0, no alpha
  const header16 = size | ((landscape ? 1 : 0) << 15); // p_scale 0, q_scale 0
  return new Uint8Array([header24 & 255, (header24 >> 8) & 255, (header24 >> 16) & 255, header16 & 255, header16 >> 8]);
}

function crc32(bytes: Uint8Array): number {
  let crc = ~0;
  for (const byte of bytes) {
    crc ^= byte;
    for (let k = 0; k < 8; k++) {
      crc = crc & 1 ? (crc >>> 1) ^ 0xedb88320 : crc >>> 1;
    }
  }
  return ~crc >>> 0;
}

describe("thumbhash", () => {
  it("decodes a DC-only hash into a flat, opaque 32x32 image", () => {
    // l = 1, p = -1, q = 1  ->  r = 7/6, g = 1/6, b = 5/3 (clamped)
    const image = thumbHashToRGBA(dcOnlyHash({ l: 63, p: 0, q: 63 }));

    expect(image.w).toBe(32);
    expect(image.h).toBe(32);
    expect(image.rgba).toHaveLength(32 * 32 * 4);
    for (let i = 0; i < image.rgba.length; i += 4) {
      expect(image.rgba[i]).toBe(255);
      expect(Math.abs(image.rgba[i + 1] - 42)).toBeLessThanOrEqual(1);
      expect(image.rgba[i + 2]).toBe(255);
      expect(image.rgba[i + 3]).toBe(255);
    }
  });

  it("reads the aspect ratio from the header", () => {
    expect(thumbHashToApproximateAspectRatio(dcOnlyHash({ l: 0, p: 0, q: 0 }))).toBe(1);
    const landscape = dcOnlyHash({ l: 0, landscape: true, p: 0, q: 0, size: 3 });
    expect(thumbHashToApproximateAspectRatio(landscape)).toBeCloseTo(7 / 3);
    const image = thumbHashToRGBA(landscape);
    expect(image.w).toBe(32);
    expect(image.h).toBe(14);
  });

  it("renders a valid PNG data URL", () => {
    const url = thumbHashToDataURL(dcOnlyHash({ l: 32, p: 32, q: 32 }));
    expect(url.startsWith("data:image/png;base64,")).toBe(true);

    const png = base64ToBytes(url.slice("data:image/png;base64,".length));
    expect(Array.from(png.slice(0, 8))).toEqual([137, 80, 78, 71, 13, 10, 26, 10]);
    const view = new DataView(png.buffer);
    expect(view.getUint32(16)).toBe(32); // IHDR width
    expect(view.getUint32(20)).toBe(32); // IHDR height
    expect(view.getUint32(29)).toBe(crc32(png.slice(12, 29))); // IHDR CRC
  });

  it("accepts base64 strings with or without padding", () => {
    const hash = dcOnlyHash({ l: 63, p: 0, q: 63 });
    expect(base64ToBytes("P/ADBwA=")).toEqual(hash);
    expect(base64ToBytes("P/ADBwA")).toEqual(hash);
    expect(thumbHashToDataURL("P/ADBwA=")).toBe(thumbHashToDataURL(hash));
  });

  it("returns null for missing or malformed hashes", () => {
    expect(safeThumbHashToDataURL(null)).toBeNull();
    expect(safeThumbHashToDataURL("")).toBeNull();
    expect(safeThumbHashToDataURL("%%%")).toBeNull();
    expect(safeThumbHashToDataURL("AAA")).toBeNull();
    expect(safeThumbHashToDataURL("P/ADBwA=")).toMatch(/^data:image\/png;base64,/);
  });
});
