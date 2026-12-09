import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import {
  buildArgv,
  chunkText,
  defaultEmbeddingThreads,
  estimateTokens,
  formatDocument,
  formatQuery,
  fsum,
  type Manifest,
  main,
  median,
  mockEmbedText,
  normalizeServerUrl,
  PACKAGED_MANIFEST,
  parseArgs,
  pickSpec,
  report,
  spaceId,
  truncateAndRenormalize,
  UsageError,
} from "./embedding_timing";

const manifest = JSON.parse(readFileSync(PACKAGED_MANIFEST, "utf8")) as Manifest;
const gemma = pickSpec(manifest, undefined, PACKAGED_MANIFEST);

describe("mock provider", () => {
  test("vectors are deterministic, unit length and input-dependent", () => {
    const first = mockEmbedText("asset_1", "Factura cafe", 768);
    expect(mockEmbedText("asset_1", "Factura cafe", 768)).toEqual(first);
    expect(first).toHaveLength(768);
    expect(Math.abs(first.reduce((sum, value) => sum + value * value, 0) - 1)).toBeLessThan(1e-12);
    expect(mockEmbedText("asset_2", "Factura cafe", 768)).not.toEqual(first);
    // The first components do not depend on the requested length (same SHA-256 blocks).
    expect(mockEmbedText("asset_1", "Factura cafe", 4).map(Math.sign)).toEqual(first.slice(0, 4).map(Math.sign));
  });

  test("main prints the Python lines", async () => {
    const lines: string[] = [];
    expect(await main(["--count", "3", "--dimensions", "8"], (line) => lines.push(line))).toBe(0);
    expect(lines).toHaveLength(2);
    expect(lines[0]).toMatch(
      /^embed_ms_avg=\d+\.\d{2} embed_ms_p50=\d+\.\d{2} embed_ms_p95=\d+\.\d{2} embed_ms_max=\d+\.\d{2}$/,
    );
    expect(lines[1]).toBe("provider=mock count=3 dimensions=8");
  });
});

describe("report", () => {
  test("matches Python statistics and formatting", () => {
    expect(report("embed", [])).toBeNull();
    expect(report("q", [0.004, 0.001, 0.002, 0.003])).toBe("q_ms_avg=2.50 q_ms_p50=2.50 q_ms_p95=4.00 q_ms_max=4.00");
    expect(median([3, 1, 2])).toBe(2);
    expect(fsum([0.1, 0.1, 0.1])).toBe(0.30000000000000004);
    expect(fsum([1e100, 1, -1e100])).toBe(1);
  });
});

describe("arguments", () => {
  test("defaults follow the Python script", () => {
    const args = parseArgs([], 8);
    expect(args).toMatchObject({ provider: "mock", count: 10, dimensions: 768, threads: 4, endpointUrl: "" });
    expect(parseArgs(["--provider=llama-cpp"], 8).dimensions).toBeUndefined();
    expect(parseArgs(["--threads", "2", "--text", "hola"], 8)).toMatchObject({ threads: 2, text: "hola" });
    expect([1, 2, 4, 8, 16].map(defaultEmbeddingThreads)).toEqual([1, 1, 2, 4, 4]);
  });

  test("bad and removed flags are usage errors", () => {
    expect(() => parseArgs(["--provider", "onnx"])).toThrow(UsageError);
    expect(() => parseArgs(["--count", "x"])).toThrow("invalid int value");
    expect(() => parseArgs(["--sqlite-db", "x.db"])).toThrow("removed");
    expect(() => parseArgs(["--bogus"])).toThrow("unrecognized");
  });
});

describe("model spec", () => {
  test("templates, space ids and llama-server argv match the engine", () => {
    expect(formatQuery(gemma, "  recibo  ")).toBe("task: search result | query: recibo");
    expect(formatDocument(gemma, "texto", " ")).toBe("title: none | text: texto");
    expect(spaceId(gemma, undefined).id).toBe(`${gemma.model_id}@${gemma.revision}/768`);
    expect(() => spaceId(gemma, 100)).toThrow(UsageError);
    expect(buildArgv("/bin/llama-server", gemma, "/m.gguf", 2, "127.0.0.1", 8080, "/k")).toEqual(
      "/bin/llama-server -m /m.gguf --embeddings --pooling mean -c 2048 -ub 2048 -b 2048 -np 1 -t 2 -tb 2 --host 127.0.0.1 --port 8080 --api-key-file /k --no-ui --offline".split(
        " ",
      ),
    );
    expect(normalizeServerUrl(" http://127.0.0.1:8080/v1/ ")).toBe("http://127.0.0.1:8080");
    expect(normalizeServerUrl("")).toBeNull();
  });

  test("Matryoshka truncation renormalises", () => {
    expect(truncateAndRenormalize([3, 4, 12], 2)).toEqual([0.6, 0.8]);
    expect(() => truncateAndRenormalize([0, 0], 2)).toThrow();
    expect(() => truncateAndRenormalize([1], 2)).toThrow();
  });
});

describe("chunking (bento-domain goldens)", () => {
  test("token estimate", () => {
    const cases: Array<[string, number]> = [
      ["", 0],
      ["Hola mundo", 4],
      ["hello", 2],
      ["42,10 €", 7],
      ["東京タワー", 5],
      ["👍", 3],
      ["👍🏽", 6],
      ["niño", 2],
      ["niño", 3],
    ];
    for (const [text, tokens] of cases) expect([text, estimateTokens(text)]).toEqual([text, tokens]);
  });

  test("sentences, words and characters", () => {
    const spanish = "Factura de luz. Importe total: 42,10 €. Vence el 3 de marzo.\nGracias por su pago.";
    expect(chunkText(spanish, 10)).toEqual([
      "Factura de luz.",
      "Importe total:",
      "42,10 €.",
      "Vence el 3 de marzo.",
      "Gracias por su pago.",
    ]);
    expect(chunkText(spanish, 512)).toEqual([
      "Factura de luz. Importe total: 42,10 €. Vence el 3 de marzo. Gracias por su pago.",
    ]);
    expect(chunkText("one two three four five six seven eight nine ten eleven twelve", 5)).toEqual([
      "one two three",
      "four five six",
      "seven eight",
      "nine ten eleven",
      "twelve",
    ]);
    expect(chunkText("東京タワーは東京都港区にある電波塔です。高さは333メートルです。", 10)).toEqual([
      "東京タワーは東京都港",
      "区にある電波塔です。",
      "高さは333メートル",
      "です。",
    ]);
    expect(chunkText("a".repeat(100), 8)).toEqual([...Array(4).fill("a".repeat(24)), "aaaa"]);
    expect(chunkText("  \n\t \n")).toEqual([]);
    expect(chunkText("x", 0)).toEqual([]);
  });

  test("the benchmark document is capped at 16 chunks within budget", () => {
    const text = Array.from({ length: 400 }, (_, i) => `Contrato de arrendamiento con firma número ${i}.`).join(" ");
    const chunks = chunkText(text, 512);
    expect(chunks.length).toBeLessThanOrEqual(16);
    expect(chunks.every((chunk) => estimateTokens(chunk) <= 512)).toBe(true);
  });
});
