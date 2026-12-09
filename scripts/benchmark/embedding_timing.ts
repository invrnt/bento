/**
 * Time local embedding providers.
 *
 * Mock provider (no model):
 *
 *     bun scripts/benchmark/embedding_timing.ts --provider mock
 *
 * llama.cpp, spawning a llama-server the way the engine does (Unix socket or loopback + per-launch key):
 *
 *     bun scripts/benchmark/embedding_timing.ts --provider llama-cpp \
 *         --server ~/.cache/bento-spike/llama/llama-b12777/llama-server \
 *         --model-path ~/.cache/bento-spike/models/embeddinggemma-2-Q8_0.gguf
 *
 * or against a server you started yourself with `--endpoint-url http://127.0.0.1:8080`. Nothing leaves the
 * machine; request bodies are never printed.
 *
 * Mirrors the Rust engine: `bento-adapters` (MockEmbeddingProvider, LlamaCppEmbeddingProvider, llama_server_process)
 * and `bento-domain::smart_search` (templates, chunking, Matryoshka truncation). The SQLite vector timing of the
 * Python script (`--sqlite-db`) is gone: the vector index lives in the Rust engine and sqlite-vec is not loadable
 * from bun:sqlite here.
 */

import { createHash, randomBytes } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { availableParallelism, tmpdir } from "node:os";
import { join } from "node:path";
import { freePort, REPO_ROOT, type Spawned, sleep, spawnGroup } from "../lib/engine";
import { pyFixed, pyRound } from "../lib/pyformat";

export const PACKAGED_MANIFEST = join(REPO_ROOT, "apps/engine/crates/bento-infrastructure/src/models/manifest.json");

export const DEFAULT_CHUNK_TOKENS = 512;
export const MAX_CHUNKS_PER_ASSET = 16;
export const CHARS_PER_TOKEN = 3;
export const EMBEDDING_BATCH_SIZE = 8;
const QUERY_TIMEOUT_MS = 30_000;
const DOCUMENT_TIMEOUT_MS = 300_000;
const STARTUP_TIMEOUT_MS = 180_000;
const MAX_UNIX_SOCKET_PATH = 100;
const LEGACY_ENDPOINT_SUFFIXES = ["/v1/embeddings", "/embeddings", "/v1"];
const CHILD_ENVIRONMENT = ["PATH", "HOME", "LANG", "TMPDIR", "TEMP", "TMP"];

export type Vector = number[];

// --------------------------------------------------------------------------------------
// Python float helpers

/** Python `math.fsum` (Shewchuk), as ported in `bento_domain::smart_search::fsum`. */
export function fsum(values: Iterable<number>): number {
  const partials: number[] = [];
  for (let x of values) {
    let kept = 0;
    for (let index = 0; index < partials.length; index++) {
      let y = partials[index] as number;
      if (Math.abs(x) < Math.abs(y)) [x, y] = [y, x];
      const hi = x + y;
      const lo = y - (hi - x);
      if (lo !== 0) partials[kept++] = lo;
      x = hi;
    }
    partials.length = kept;
    partials.push(x);
  }
  let n = partials.length;
  if (n === 0) return 0;
  n -= 1;
  let hi = partials[n] as number;
  let lo = 0;
  while (n > 0) {
    const x = hi;
    const y = partials[n - 1] as number;
    n -= 1;
    hi = x + y;
    lo = y - (hi - x);
    if (lo !== 0) break;
  }
  if (n > 0 && ((lo < 0 && (partials[n - 1] as number) < 0) || (lo > 0 && (partials[n - 1] as number) > 0))) {
    const y = lo * 2;
    const x = hi + y;
    if (y === x - hi) hi = x;
  }
  return hi;
}

/** Python `statistics.median`. */
export function median(values: number[]): number {
  const ordered = [...values].sort((a, b) => a - b);
  const mid = Math.floor(ordered.length / 2);
  return ordered.length % 2 ? (ordered[mid] as number) : ((ordered[mid - 1] as number) + (ordered[mid] as number)) / 2;
}

/** The timing line the Python script printed (`statistics.fmean`, `median`, p95 by rounded index, max). */
export function report(name: string, timings: number[]): string | null {
  if (timings.length === 0) return null;
  const ordered = [...timings].sort((a, b) => a - b);
  const p95 = ordered[Math.min(ordered.length - 1, pyRound(0.95 * (ordered.length - 1)))] as number;
  const avg = fsum(timings) / timings.length;
  const max = ordered[ordered.length - 1] as number;
  return (
    `${name}_ms_avg=${pyFixed(avg * 1000, 2)} ${name}_ms_p50=${pyFixed(median(timings) * 1000, 2)} ` +
    `${name}_ms_p95=${pyFixed(p95 * 1000, 2)} ${name}_ms_max=${pyFixed(max * 1000, 2)}`
  );
}

// --------------------------------------------------------------------------------------
// Mock provider (bento-adapters embeddings/mock.rs)

/** `unit_vector`: big-endian u32 words of `sha256("{seed}:{counter}")` mapped to [-1, 1], L2-normalised. */
export function unitVector(seed: string, dimensions: number): Vector {
  const values: number[] = [];
  for (let counter = 0; values.length < dimensions; counter++) {
    const block = createHash("sha256").update(`${seed}:${counter}`).digest();
    for (let offset = 0; offset + 4 <= block.length && values.length < dimensions; offset += 4) {
      values.push((block.readUInt32BE(offset) / 0xffffffff) * 2 - 1);
    }
  }
  let sum = 0;
  for (const value of values) sum += value * value;
  const magnitude = Math.sqrt(sum) || 1;
  return values.map((value) => value / magnitude);
}

/** `MockEmbeddingProvider::embed_text` with the default provider name `mock`. */
export function mockEmbedText(assetId: string, text: string, dimensions: number, provider = "mock"): Vector {
  const digest = createHash("sha1").update(`${provider}:${assetId}:text:${text}`).digest("hex");
  return unitVector(digest, dimensions);
}

// --------------------------------------------------------------------------------------
// Model manifest (bento-domain smart_search ModelSpec)

export interface ModelSpec {
  model_id: string;
  revision: string;
  matryoshka_dims: number[];
  default_dims: number;
  pooling: string;
  context_tokens: number;
  ubatch_tokens: number;
  chunk_tokens: number;
  query_template: string;
  document_template: string;
}

export interface Manifest {
  default_model_id: string;
  models: ModelSpec[];
}

export function pickSpec(manifest: Manifest, modelId: string | undefined, path: string): ModelSpec {
  const wanted = modelId || manifest.default_model_id;
  const spec = manifest.models.find((model) => model.model_id === wanted);
  if (!spec) throw new UsageError(`Model ${wanted} is not in ${path}`);
  return { ...spec, chunk_tokens: spec.chunk_tokens ?? DEFAULT_CHUNK_TOKENS };
}

export function spaceId(spec: ModelSpec, dims: number | undefined): { id: string; dims: number } {
  const chosen = dims ?? spec.default_dims;
  if (!spec.matryoshka_dims.includes(chosen)) {
    throw new UsageError(`Unsupported embedding dimensions for this model: ${chosen} (${spec.matryoshka_dims})`);
  }
  return { id: `${spec.model_id}@${spec.revision}/${chosen}`, dims: chosen };
}

export function formatQuery(spec: ModelSpec, query: string): string {
  return spec.query_template.replaceAll("{q}", pyStrip(query));
}

export function formatDocument(spec: ModelSpec, text: string, title?: string): string {
  const clean = pyStrip(title ?? "") || "none";
  return spec.document_template.replaceAll("{title}", clean).replaceAll("{text}", text);
}

/** Keep the first `dims` components and L2-normalise them (Matryoshka truncation). */
export function truncateAndRenormalize(vector: number[], dims: number): Vector {
  if (dims <= 0 || dims > vector.length) throw new Error("The embedding server returned an unusable vector");
  const head = vector.slice(0, dims);
  if (head.some((value) => !Number.isFinite(value)))
    throw new Error("The embedding server returned an unusable vector");
  const norm = Math.sqrt(fsum(head.map((value) => value * value)));
  if (norm === 0) throw new Error("The embedding server returned an unusable vector");
  return head.map((value) => value / norm);
}

export function defaultEmbeddingThreads(cpuCores: number): number {
  return Math.min(4, Math.max(1, Math.floor(cpuCores / 2)));
}

// --------------------------------------------------------------------------------------
// Chunking (bento-domain smart_search chunk_pages / estimate_tokens)

// File/group/record/unit separators (U+001C..U+001F) count as whitespace, like the engine.
const isSpaceChar = (c: string) => /^\p{White_Space}$/u.test(c) || (c >= "\u001c" && c <= "\u001f");
const isAlpha = (c: string) => /^\p{L}$/u.test(c);
const isSymbolCategory = (c: string) => /^[\p{So}\p{Sk}\p{Co}]$/u.test(c);
const DIGIT_RANGES: Array<[number, number]> = [
  [0xb2, 0xb3],
  [0xb9, 0xb9],
  [0x1369, 0x1371],
  [0x19da, 0x19da],
  [0x2070, 0x2070],
  [0x2074, 0x2079],
  [0x2080, 0x2089],
  [0x2460, 0x2468],
  [0x2474, 0x247c],
  [0x2488, 0x2490],
  [0x24ea, 0x24ea],
  [0x24f5, 0x24fd],
  [0x24ff, 0x24ff],
  [0x2776, 0x277e],
  [0x2780, 0x2788],
  [0x278a, 0x2792],
  [0x10a40, 0x10a43],
  [0x1f100, 0x1f10a],
];
const WIDE_RANGES: Array<[number, number]> = [
  [0x3040, 0x30ff],
  [0x3400, 0x4dbf],
  [0x4e00, 0x9fff],
  [0xac00, 0xd7af],
  [0xf900, 0xfaff],
  [0x20000, 0x2ffff],
];
const inRanges = (code: number, ranges: Array<[number, number]>) => ranges.some(([lo, hi]) => lo <= code && code <= hi);
const isDigit = (c: string) => /^\p{Nd}$/u.test(c) || inRanges(c.codePointAt(0) as number, DIGIT_RANGES);
const isWide = (c: string) => inRanges(c.codePointAt(0) as number, WIDE_RANGES);

function pyStrip(text: string): string {
  const chars = [...text];
  let start = 0;
  let end = chars.length;
  while (start < end && isSpaceChar(chars[start] as string)) start++;
  while (end > start && isSpaceChar(chars[end - 1] as string)) end--;
  return chars.slice(start, end).join("");
}

function pyRstrip(text: string): string {
  const chars = [...text];
  let end = chars.length;
  while (end > 0 && isSpaceChar(chars[end - 1] as string)) end--;
  return chars.slice(0, end).join("");
}

/** [whole tokens, plain chars] contributed by one character. */
function charCost(c: string): [number, number] {
  if (isSpaceChar(c) || (isAlpha(c) && !isWide(c))) return [0, 1];
  if (isWide(c) || isDigit(c)) return [1, 0];
  if ((c.codePointAt(0) as number) > 0x2000 && isSymbolCategory(c)) return [3, 0];
  return [1, 0];
}

class Budget {
  plain = 0;
  whole = 0;
  add(text: string): void {
    for (const c of text) {
      const [whole, plain] = charCost(c);
      this.whole += whole;
      this.plain += plain;
    }
  }
  tokensWith(text: string): number {
    const next = new Budget();
    next.plain = this.plain;
    next.whole = this.whole;
    next.add(text);
    return next.whole + Math.ceil(next.plain / CHARS_PER_TOKEN);
  }
}

export function estimateTokens(text: string): number {
  return text ? new Budget().tokensWith(text) : 0;
}

const SENTENCE_END = new Set([".", "!", "?", "。", "！", "？"]);

/** Python `re.split(r"(?<=[.!?。！？])\s+|\n+", text)`. */
function splitSentences(text: string): string[] {
  const chars = [...text];
  const pieces: string[] = [];
  let start = 0;
  let index = 0;
  while (index < chars.length) {
    const c = chars[index] as string;
    let end: number | null = null;
    if (index > 0 && SENTENCE_END.has(chars[index - 1] as string) && isSpaceChar(c)) {
      end = index;
      while (end < chars.length && isSpaceChar(chars[end] as string)) end++;
    } else if (c === "\n") {
      end = index;
      while (end < chars.length && chars[end] === "\n") end++;
    }
    if (end === null) {
      index++;
    } else {
      pieces.push(chars.slice(start, index).join(""));
      start = end;
      index = end;
    }
  }
  pieces.push(chars.slice(start).join(""));
  return pieces;
}

/** Python `re.finditer(r"\S+\s*", piece)`. */
function splitWords(piece: string): string[] {
  const words: string[] = [];
  let current = "";
  let seenSpace = false;
  for (const c of piece) {
    const space = isSpaceChar(c);
    if (!current) {
      if (!space) current = c;
      continue;
    }
    if (seenSpace && !space) {
      words.push(current);
      current = c;
      seenSpace = false;
      continue;
    }
    seenSpace ||= space;
    current += c;
  }
  if (current) words.push(current);
  return words;
}

/** Sentence-ish units ≤ maxTokens; hard-split by words, then by characters. */
function* splitUnits(text: string, maxTokens: number): Generator<string> {
  for (const raw of splitSentences(text)) {
    const piece = pyStrip(raw);
    if (!piece) continue;
    if (estimateTokens(piece) <= maxTokens) {
      yield piece;
      continue;
    }
    let current = "";
    let budget = new Budget();
    for (const word of splitWords(piece)) {
      if (budget.tokensWith(pyRstrip(word)) <= maxTokens) {
        current += word;
        budget.add(word);
        continue;
      }
      if (pyStrip(current)) yield pyStrip(current);
      current = "";
      budget = new Budget();
      for (const c of word) {
        if (budget.tokensWith(c) > maxTokens) {
          if (pyStrip(current)) yield pyStrip(current);
          current = "";
          budget = new Budget();
        }
        current += c;
        budget.add(c);
      }
    }
    if (pyStrip(current)) yield pyStrip(current);
  }
}

/** `chunk_text`: pack text into ≤ maxTokens windows, capped at maxChunks. */
export function chunkText(text: string, maxTokens = DEFAULT_CHUNK_TOKENS, maxChunks = MAX_CHUNKS_PER_ASSET): string[] {
  if (maxTokens <= 0 || maxChunks <= 0) return [];
  const limit = maxChunks * maxTokens * CHARS_PER_TOKEN * 2;
  const normalized = [...text].slice(0, limit).join("").normalize("NFC");
  const chunks: string[] = [];
  let current: string[] = [];
  let joined = new Budget();
  const flush = () => {
    if (current.length) chunks.push(current.join(" "));
    current = [];
    joined = new Budget();
  };
  for (const unit of splitUnits(normalized, maxTokens)) {
    if (current.length && joined.tokensWith(` ${unit}`) > maxTokens) {
      flush();
      if (chunks.length >= maxChunks) return chunks;
    }
    if (current.length) joined.add(" ");
    joined.add(unit);
    current.push(unit);
  }
  flush();
  return chunks.slice(0, maxChunks);
}

// --------------------------------------------------------------------------------------
// llama-server (bento-adapters runtime/llama_server_process.rs)

export class UsageError extends Error {}

export function normalizeServerUrl(value: string | undefined): string | null {
  let text = (value ?? "").trim().replace(/\/+$/, "");
  for (const suffix of LEGACY_ENDPOINT_SUFFIXES) {
    if (text.endsWith(suffix)) {
      text = text.slice(0, -suffix.length).replace(/\/+$/, "");
      break;
    }
  }
  return text || null;
}

/** The exact llama-server command line the engine uses. */
export function buildArgv(
  binary: string,
  spec: ModelSpec,
  weights: string,
  threads: number,
  host: string,
  port: number | null,
  keyFile: string,
): string[] {
  const argv = [
    binary,
    "-m",
    weights,
    "--embeddings",
    "--pooling",
    spec.pooling,
    "-c",
    String(spec.context_tokens),
    "-ub",
    String(spec.ubatch_tokens),
    "-b",
    String(spec.ubatch_tokens),
    "-np",
    "1",
    "-t",
    String(threads),
    "-tb",
    String(threads),
    "--host",
    host,
  ];
  if (port !== null) argv.push("--port", String(port));
  argv.push("--api-key-file", keyFile, "--no-ui", "--offline");
  return argv;
}

interface Endpoint {
  baseUrl: string;
  socketPath?: string;
  apiKey?: string;
}

async function call(
  endpoint: Endpoint,
  method: string,
  path: string,
  body: unknown,
  timeoutMs: number,
): Promise<Response> {
  const headers: Record<string, string> = { Accept: "application/json", Connection: "close" };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  if (endpoint.apiKey) headers.Authorization = `Bearer ${endpoint.apiKey}`;
  const init: RequestInit & { unix?: string } = {
    method,
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
    signal: AbortSignal.timeout(timeoutMs),
  };
  if (endpoint.socketPath) init.unix = endpoint.socketPath;
  return fetch(`${endpoint.baseUrl}${path}`, init);
}

async function healthy(endpoint: Endpoint): Promise<boolean> {
  try {
    return (await call(endpoint, "GET", "/health", undefined, 5_000)).status === 200;
  } catch {
    return false;
  }
}

interface Runtime {
  endpoint: Endpoint;
  stop(): Promise<void>;
}

async function spawnServer(runDir: string, binary: string, spec: ModelSpec, weights: string, threads: number) {
  mkdirSync(runDir, { recursive: true, mode: 0o700 });
  const tag = randomBytes(4).toString("hex");
  const keyFile = join(runDir, `embedder-${tag}.key`);
  const apiKey = randomBytes(32).toString("base64url");
  writeFileSync(keyFile, apiKey, { mode: 0o600, flag: "wx" });
  const socketPath = join(runDir, `embedder-${tag}.sock`);
  // Like the engine: a Unix socket, or loopback when the socket path is too long or on Windows.
  const unix = process.platform !== "win32" && socketPath.length <= MAX_UNIX_SOCKET_PATH;
  const port = unix ? null : await freePort();
  const endpoint: Endpoint = unix
    ? { baseUrl: "http://localhost", socketPath, apiKey }
    : { baseUrl: `http://127.0.0.1:${port}`, apiKey };
  const argv = buildArgv(binary, spec, weights, threads, unix ? socketPath : "127.0.0.1", port, keyFile);
  const env: Record<string, string> = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (value !== undefined && (CHILD_ENVIRONMENT.includes(key) || key.startsWith("LC_"))) env[key] = value;
  }
  const child: Spawned = spawnGroup(argv, { env, cwd: runDir, log: join(runDir, "llama-server.log") });
  let exited: number | null | undefined;
  child.exited.then((code) => {
    exited = code;
  });
  const stop = async () => {
    await child.stop();
    rmSync(keyFile, { force: true });
    rmSync(socketPath, { force: true });
  };
  const deadline = Date.now() + STARTUP_TIMEOUT_MS;
  while (!(await healthy(endpoint))) {
    if (exited !== undefined) {
      await stop();
      throw new Error(`llama-server exited with code ${exited ?? "None"}`);
    }
    if (Date.now() >= deadline) {
      await stop();
      throw new Error("llama-server did not become ready in time");
    }
    await sleep(100);
  }
  return { endpoint, stop };
}

async function embedInputs(
  endpoint: Endpoint,
  spec: ModelSpec,
  inputs: string[],
  dims: number,
  timeoutMs: number,
): Promise<Vector[]> {
  const body = { input: inputs, model: spec.model_id, encoding_format: "float" };
  const response = await call(endpoint, "POST", "/v1/embeddings", body, timeoutMs);
  if (!response.ok) throw new Error(`The embedding server returned ${response.status}`);
  const payload = (await response.json()) as { data?: Array<{ index?: number; embedding?: unknown }> };
  if (!Array.isArray(payload.data) || payload.data.length !== inputs.length) {
    throw new Error("The embedding server returned an unexpected number of vectors");
  }
  const rows = payload.data.map((row, position) => ({
    index: Number.isInteger(row?.index) ? (row.index as number) : position,
    embedding: row?.embedding,
  }));
  rows.sort((a, b) => a.index - b.index);
  return rows.map(({ embedding }) => {
    if (!Array.isArray(embedding) || embedding.some((value) => typeof value !== "number")) {
      throw new Error("The embedding server returned a malformed vector");
    }
    return truncateAndRenormalize(embedding as number[], dims);
  });
}

async function embedQuery(endpoint: Endpoint, spec: ModelSpec, dims: number, text: string): Promise<Vector> {
  let query = text.trim();
  if (!query) throw new Error("The query is empty");
  if (estimateTokens(formatQuery(spec, query)) >= spec.ubatch_tokens) {
    query = chunkText(query, Math.max(0, spec.chunk_tokens), 1)[0] ?? query;
  }
  const [vector] = await embedInputs(endpoint, spec, [formatQuery(spec, query)], dims, QUERY_TIMEOUT_MS);
  return vector as Vector;
}

async function embedDocuments(
  endpoint: Endpoint,
  spec: ModelSpec,
  dims: number,
  texts: string[],
  title: string,
): Promise<Vector[]> {
  const formatted = texts.map((text) => formatDocument(spec, text, title));
  if (formatted.some((text) => estimateTokens(text) >= spec.ubatch_tokens)) {
    throw new Error("A text chunk does not fit the model's batch size");
  }
  const vectors: Vector[] = [];
  for (let start = 0; start < formatted.length; start += EMBEDDING_BATCH_SIZE) {
    const batch = formatted.slice(start, start + EMBEDDING_BATCH_SIZE);
    vectors.push(...(await embedInputs(endpoint, spec, batch, dims, DOCUMENT_TIMEOUT_MS)));
  }
  return vectors;
}

// --------------------------------------------------------------------------------------
// CLI

export interface Args {
  provider: "mock" | "llama-cpp";
  count: number;
  dimensions: number | undefined;
  text: string;
  server: string | undefined;
  modelPath: string | undefined;
  endpointUrl: string;
  manifest: string | undefined;
  modelId: string | undefined;
  threads: number;
}

const HELP = `usage: embedding_timing.ts [-h] [--provider {mock,llama-cpp}] [--count COUNT] [--dimensions DIMENSIONS]
                           [--text TEXT] [--server SERVER] [--model-path MODEL_PATH]
                           [--endpoint-url ENDPOINT_URL] [--manifest MANIFEST] [--model-id MODEL_ID]
                           [--threads THREADS]

Time local embedding providers.`;

export function parseArgs(argv: string[], cpuCount = availableParallelism()): Args {
  const args: Args = {
    provider: "mock",
    count: 10,
    dimensions: undefined,
    text: "Contrato de arrendamiento con firma",
    server: undefined,
    modelPath: undefined,
    endpointUrl: "",
    manifest: undefined,
    modelId: undefined,
    threads: defaultEmbeddingThreads(cpuCount),
  };
  const integer = (flag: string, value: string) => {
    if (!/^[+-]?\d+$/.test(value.trim())) throw new UsageError(`argument ${flag}: invalid int value: '${value}'`);
    return Number.parseInt(value, 10);
  };
  for (let index = 0; index < argv.length; index++) {
    const token = argv[index] as string;
    if (token === "-h" || token === "--help") throw new UsageError(HELP);
    const eq = token.indexOf("=");
    const flag = token.startsWith("--") && eq > 0 ? token.slice(0, eq) : token;
    const take = () => {
      if (eq > 0 && token.startsWith("--")) return token.slice(eq + 1);
      const value = argv[++index];
      if (value === undefined) throw new UsageError(`argument ${flag}: expected one argument`);
      return value;
    };
    switch (flag) {
      case "--provider": {
        const value = take();
        if (value !== "mock" && value !== "llama-cpp") {
          throw new UsageError(`argument --provider: invalid choice: '${value}' (choose from 'mock', 'llama-cpp')`);
        }
        args.provider = value;
        break;
      }
      case "--count":
        args.count = integer(flag, take());
        break;
      case "--dimensions":
        args.dimensions = integer(flag, take());
        break;
      case "--text":
        args.text = take();
        break;
      case "--server":
        args.server = take();
        break;
      case "--model-path":
        args.modelPath = take();
        break;
      case "--endpoint-url":
        args.endpointUrl = take();
        break;
      case "--manifest":
        args.manifest = take();
        break;
      case "--model-id":
        args.modelId = take();
        break;
      case "--threads":
        args.threads = integer(flag, take());
        break;
      case "--sqlite-db":
      case "--force-fallback":
      case "--limit":
        throw new UsageError(
          `${flag}: the SQLite vector timing was removed with the Python backend; time the vector index in the engine`,
        );
      default:
        throw new UsageError(`unrecognized arguments: ${token}`);
    }
  }
  if (args.provider === "mock" && args.dimensions === undefined) args.dimensions = 768;
  return args;
}

const now = () => performance.now() / 1000;

async function runMock(args: Args, out: (line: string) => void): Promise<Vector[]> {
  const dimensions = args.dimensions as number;
  if (dimensions < 1) throw new UsageError("dimensions must be positive");
  const timings: number[] = [];
  const vectors: Vector[] = [];
  for (let index = 0; index < args.count; index++) {
    const start = now();
    vectors.push(mockEmbedText(`bench_asset_${index}`, `${args.text} #${index}`, dimensions));
    timings.push(now() - start);
  }
  const line = report("embed", timings);
  if (line) out(line);
  out(`provider=mock count=${vectors.length} dimensions=${dimensions}`);
  return vectors;
}

function loadSpec(args: Args): ModelSpec {
  const path = args.manifest ?? PACKAGED_MANIFEST;
  if (!existsSync(path)) throw new UsageError(`Manifest not found: ${path}`);
  return pickSpec(JSON.parse(readFileSync(path, "utf8")) as Manifest, args.modelId, path);
}

async function runLlama(args: Args, out: (line: string) => void): Promise<Vector[]> {
  const spec = loadSpec(args);
  const space = spaceId(spec, args.dimensions);
  const external = normalizeServerUrl(args.endpointUrl);
  const runDir = mkdtempSync(join(tmpdir(), "bento-bench-"));
  let runtime: Runtime | null = null;
  try {
    const start = now();
    if (external) {
      const endpoint: Endpoint = { baseUrl: external };
      if (!(await healthy(endpoint))) throw new Error("The configured embedding server is not reachable");
      runtime = { endpoint, stop: async () => {} };
    } else {
      if (!args.server || !args.modelPath) {
        throw new UsageError("--server and --model-path are required unless --endpoint-url is given");
      }
      runtime = await spawnServer(runDir, args.server, spec, args.modelPath, args.threads);
    }
    out(`server_ready_ms=${pyFixed((now() - start) * 1000, 0)} space=${space.id}`);
    const timings: number[] = [];
    for (let index = 0; index < args.count; index++) {
      const begin = now();
      await embedQuery(runtime.endpoint, spec, space.dims, `${args.text} ${index}`);
      timings.push(now() - begin);
    }
    const line = report("query", timings);
    if (line) out(line);

    const sentences: string[] = [];
    for (let index = 0; index < args.count * 40; index++) sentences.push(`${args.text} número ${index}.`);
    const chunks = chunkText(sentences.join(" "), spec.chunk_tokens);
    const begin = now();
    const vectors = await embedDocuments(runtime.endpoint, spec, space.dims, chunks, "benchmark.txt");
    const elapsed = now() - begin;
    out(
      `chunks=${chunks.length} chunk_ms_avg=${pyFixed((elapsed * 1000) / Math.max(1, chunks.length), 1)} dims=${space.dims}`,
    );
    return vectors;
  } finally {
    await runtime?.stop();
    rmSync(runDir, { recursive: true, force: true });
  }
}

export async function main(argv: string[], out: (line: string) => void = console.log): Promise<number> {
  let args: Args;
  try {
    args = parseArgs(argv);
  } catch (error) {
    if (error instanceof UsageError) {
      const help = error.message === HELP;
      (help ? console.log : console.error)(help ? HELP : `embedding_timing.ts: error: ${error.message}`);
      return help ? 0 : 2;
    }
    throw error;
  }
  try {
    if (args.provider === "mock") await runMock(args, out);
    else await runLlama(args, out);
    return 0;
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    return 1;
  }
}

if (import.meta.main) process.exit(await main(Bun.argv.slice(2)));
