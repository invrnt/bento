import { expect, test } from "bun:test";
import { SEED_FILES } from "./main";

test("the demo files keep the Python seed's names, types and bytes", () => {
  expect(SEED_FILES.map((file) => [file.filename, file.mimeType, file.mode])).toEqual([
    ["factura-demo-bento.txt", "text/plain", "drive"],
    ["foto-playa-demo.jpg", "image/jpeg", "photos"],
  ]);
  const jpeg = SEED_FILES[1]?.content ?? new Uint8Array();
  expect(jpeg.length).toBe(169);
  expect(new Bun.CryptoHasher("sha256").update(jpeg).digest("hex")).toBe(
    "cb6de8c8fec25a2ccb1a5be67a0995d27bc5c66d1479140b941e2ec769a2c0ae",
  );
  expect([...jpeg.slice(0, 4)]).toEqual([0xff, 0xd8, 0xff, 0xe0]);
  expect([...jpeg.slice(-2)]).toEqual([0xff, 0xd9]);
});
