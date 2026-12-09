/**
 * Font subsetting for the README scenes: HarfBuzz's subsetter (harfbuzzjs, WebAssembly) and Google's WOFF2 encoder
 * (wawoff2). Both are deterministic, so rebuilds are byte-identical.
 */

import { readFileSync } from "node:fs";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const woff2: {
  compress(data: Uint8Array): Promise<Uint8Array>;
  decompress(data: Uint8Array): Promise<Uint8Array>;
} = require("wawoff2");

/** `hb_subset_sets_t` and `hb_subset_flags_t` from hb-subset.h. */
const SETS_NAME_ID = 4;
const SETS_LAYOUT_FEATURE_TAG = 6;
const FLAG_NOTDEF_OUTLINE = 0x40;
/** Like the fontTools options it replaces: kern/liga/calt only, family and style names only, a visible .notdef. */
const LAYOUT_FEATURES = ["kern", "liga", "calt"];
const NAME_IDS = [1, 2];

interface HbSubset {
  memory: WebAssembly.Memory;
  malloc(size: number): number;
  free(pointer: number): void;
  hb_blob_create(data: number, length: number, mode: number, user: number, destroy: number): number;
  hb_blob_destroy(blob: number): void;
  hb_blob_get_data(blob: number, length: number): number;
  hb_blob_get_length(blob: number): number;
  hb_face_create(blob: number, index: number): number;
  hb_face_destroy(face: number): void;
  hb_face_reference_blob(face: number): number;
  hb_set_add(set: number, value: number): void;
  hb_set_clear(set: number): void;
  hb_subset_input_create_or_fail(): number;
  hb_subset_input_destroy(input: number): void;
  hb_subset_input_set(input: number, kind: number): number;
  hb_subset_input_unicode_set(input: number): number;
  hb_subset_input_get_flags(input: number): number;
  hb_subset_input_set_flags(input: number, flags: number): void;
  hb_subset_or_fail(face: number, input: number): number;
}

let harfbuzz: HbSubset | null = null;

function hb(): HbSubset {
  if (!harfbuzz) {
    const wasm = readFileSync(require.resolve("harfbuzzjs/dist/harfbuzz-subset.wasm"));
    harfbuzz = new WebAssembly.Instance(new WebAssembly.Module(wasm), {}).exports as unknown as HbSubset;
  }
  return harfbuzz;
}

const tag = (name: string) =>
  ((name.charCodeAt(0) << 24) | (name.charCodeAt(1) << 16) | (name.charCodeAt(2) << 8) | name.charCodeAt(3)) >>> 0;

/** Subset an sfnt (TrueType/OpenType bytes) to the code points of `chars`. */
export function subsetSfnt(font: Uint8Array, chars: string): Uint8Array {
  const api = hb();
  const fontPointer = api.malloc(font.byteLength);
  new Uint8Array(api.memory.buffer).set(font, fontPointer);
  const blob = api.hb_blob_create(fontPointer, font.byteLength, 2 /* HB_MEMORY_MODE_WRITABLE */, 0, 0);
  const face = api.hb_face_create(blob, 0);
  api.hb_blob_destroy(blob);
  const input = api.hb_subset_input_create_or_fail();
  try {
    if (!input) throw new Error("hb_subset_input_create_or_fail failed");
    const unicodes = api.hb_subset_input_unicode_set(input);
    for (const ch of chars) api.hb_set_add(unicodes, ch.codePointAt(0) as number);
    const features = api.hb_subset_input_set(input, SETS_LAYOUT_FEATURE_TAG);
    api.hb_set_clear(features);
    for (const feature of LAYOUT_FEATURES) api.hb_set_add(features, tag(feature));
    const names = api.hb_subset_input_set(input, SETS_NAME_ID);
    api.hb_set_clear(names);
    for (const id of NAME_IDS) api.hb_set_add(names, id);
    api.hb_subset_input_set_flags(input, api.hb_subset_input_get_flags(input) | FLAG_NOTDEF_OUTLINE);
    const subset = api.hb_subset_or_fail(face, input);
    if (!subset) throw new Error("hb_subset_or_fail failed");
    const result = api.hb_face_reference_blob(subset);
    const offset = api.hb_blob_get_data(result, 0);
    const length = api.hb_blob_get_length(result);
    const bytes = new Uint8Array(api.memory.buffer).slice(offset, offset + length);
    api.hb_blob_destroy(result);
    api.hb_face_destroy(subset);
    return bytes;
  } finally {
    if (input) api.hb_subset_input_destroy(input);
    api.hb_face_destroy(face);
    api.free(fontPointer);
  }
}

const sfntCache = new Map<string, Promise<Uint8Array>>();
const subsetCache = new Map<string, Promise<string>>();
let encoderQueue: Promise<unknown> = Promise.resolve();

/** The uncompressed sfnt of a WOFF2 file. */
export function sfntOf(file: string): Promise<Uint8Array> {
  let pending = sfntCache.get(file);
  if (!pending) {
    // The result is a view into the encoder's WebAssembly heap, which the next call reuses: keep a copy.
    pending = woff2.decompress(readFileSync(file)).then((view) => view.slice());
    sfntCache.set(file, pending);
  }
  return pending;
}

/** Base64 WOFF2 of `file` (a WOFF2 font) subset to `chars`. */
export function subsetWoff2(file: string, chars: string): Promise<string> {
  const key = `${file}\0${chars}`;
  let pending = subsetCache.get(key);
  if (!pending) {
    // The encoder returns a view into its WebAssembly memory, so calls are serialized and each result is encoded
    // before the next one can reuse that memory.
    pending = sfntOf(file).then((sfnt) => {
      const run = encoderQueue.then(async () =>
        Buffer.from(await woff2.compress(subsetSfnt(sfnt, chars))).toString("base64"),
      );
      encoderQueue = run.catch(() => undefined);
      return run;
    });
    subsetCache.set(key, pending);
  }
  return pending;
}

/**
 * Advance widths in font units of every mapped character of `file` (a variable WOFF2) at each weight, read with
 * HarfBuzz from the font itself, so text measures follow the site fonts whenever they change.
 */
export async function advanceTables(
  file: string,
  weights: number[],
): Promise<{ upm: number; byWeight: Map<number, Map<string, number>> }> {
  const { Blob, Face, Font, Variation } = await import("harfbuzzjs");
  const face = new Face(new Blob(await sfntOf(file)));
  const byWeight = new Map<number, Map<string, number>>();
  for (const weight of weights) {
    const font = new Font(face);
    font.setVariations([new Variation("wght", weight)]);
    const table = new Map<string, number>();
    for (const code of face.collectUnicodes()) {
      const glyph = font.nominalGlyph(code);
      if (glyph !== undefined) table.set(String.fromCodePoint(code), font.glyphHAdvance(glyph));
    }
    byWeight.set(weight, table);
  }
  return { upm: face.upem, byWeight };
}
