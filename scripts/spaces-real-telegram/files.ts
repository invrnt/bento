/** The files the test shares: little drawn pictures and one block of random bytes. Nothing of the person's. */

import { createHash, randomBytes } from "node:crypto";
import { deflateSync } from "node:zlib";

export const bigFileBytes = 20 * 1024 * 1024;

export const sha256 = (content: Uint8Array) => createHash("sha256").update(content).digest("hex");

function chunk(type: string, data: Uint8Array): Buffer {
  const body = Buffer.concat([Buffer.from(type, "latin1"), data]);
  const framed = Buffer.alloc(body.length + 8);
  framed.writeUInt32BE(data.length, 0);
  body.copy(framed, 4);
  framed.writeUInt32BE(Bun.hash.crc32(body), body.length + 4);
  return framed;
}

/** A PNG of a sky with a sun, 640x480; every call draws a different one. */
export function drawPicture(): Uint8Array {
  const [width, height] = [640, 480];
  const [red, green, sunX, sunY] = randomBytes(4) as unknown as [number, number, number, number];
  const pixels = Buffer.alloc((width * 3 + 1) * height);
  for (let y = 0; y < height; y += 1) {
    for (let x = 0; x < width; x += 1) {
      const at = y * (width * 3 + 1) + 1 + x * 3;
      const sun = (x - 100 - sunX) ** 2 + (y - 60 - sunY / 2) ** 2 < 2_500;
      const shade = Math.floor((y * 120) / height);
      pixels[at] = sun ? 255 : (red >> 1) + shade;
      pixels[at + 1] = sun ? 230 : (green >> 1) + shade;
      pixels[at + 2] = sun ? 120 : 210 - shade;
    }
  }
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header.set([8, 2, 0, 0, 0], 8);
  return new Uint8Array(
    Buffer.concat([
      Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
      chunk("IHDR", header),
      chunk("IDAT", deflateSync(pixels)),
      chunk("IEND", new Uint8Array()),
    ]),
  );
}

export const bigFile = (): Uint8Array => new Uint8Array(randomBytes(bigFileBytes));
