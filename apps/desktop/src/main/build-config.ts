import { readFile } from "node:fs/promises";
import path from "node:path";
// Explicit extension: scripts/write-build-config.mjs loads this file through Node type stripping.
import { parseUpdatePublicKey } from "./update-signature.ts";

export const BUILD_CONFIG_FILE = "build-config.json";
export const BUILD_CONFIG_KEYS = [
  "BENTO_TELEGRAM_API_ID",
  "BENTO_TELEGRAM_API_HASH",
  "BENTO_RELAY_URL",
  "BENTO_PUBLIC_SITE_URL",
] as const;

export type BuildConfigKey = (typeof BUILD_CONFIG_KEYS)[number];
export type BuildConfig = Partial<Record<BuildConfigKey, string>>;

/** Desktop-main-only field (never forwarded to sidecars): base64 of the raw Ed25519 update key. */
export const UPDATE_PUBLIC_KEY_FIELD = "updatePublicKey";
export const UPDATE_PUBLIC_KEY_ENV = "BENTO_UPDATE_PUBLIC_KEY";

/**
 * Desktop-main-only field selecting the backend engine behind `bento-sidecar`. `python` (default) runs the
 * PyInstaller bundle as separate `api` and `worker` processes; `rust` runs the apps/engine binary, whose `api`
 * hosts the worker in-process. Packaged builds read it from build-config.json only; development reads `BENTO_ENGINE`.
 */
export const ENGINE_FIELD = "engine";
export const ENGINE_ENV = "BENTO_ENGINE";
export const SIDECAR_ENGINES = ["python", "rust"] as const;
export type SidecarEngine = (typeof SIDECAR_ENGINES)[number];
export const DEFAULT_SIDECAR_ENGINE: SidecarEngine = "python";

export function isSidecarEngine(value: unknown): value is SidecarEngine {
  return typeof value === "string" && (SIDECAR_ENGINES as readonly string[]).includes(value);
}

export interface BuildConfigResult {
  config: BuildConfig;
  /** Present only when valid; an invalid value is listed in `rejected` instead. */
  updatePublicKey?: string;
  /** Present only when set and valid; absent means `DEFAULT_SIDECAR_ENGINE`. */
  engine?: SidecarEngine;
  /** Keys present but invalid; never contains values. */
  rejected: string[];
  source: "packaged" | "environment";
}

/** Always removed from the inherited environment; only desktop main may provide these. */
export const ALWAYS_STRIPPED_ENVIRONMENT = ["BENTO_DEVICE_WRAPPING_KEY", "BENTO_DEV_STORAGE_BACKEND"] as const;

const MAX_BUILD_CONFIG_BYTES = 64 * 1024;
const MAX_VALUE_LENGTH = 2048;
const LOOPBACK_HOSTS = new Set(["localhost", "127.0.0.1", "[::1]"]);

interface ParseOptions {
  /** Unpackaged runs may point to a loopback relay/site over plain ws/http. */
  allowLoopbackInsecure: boolean;
}

export function parseBuildConfig(value: unknown, options: ParseOptions): Omit<BuildConfigResult, "source"> {
  const config: BuildConfig = {};
  const rejected: string[] = [];
  let updatePublicKey: string | undefined;
  let engine: SidecarEngine | undefined;
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return { config, rejected: ["_document"] };
  }
  for (const [key, candidate] of Object.entries(value as Record<string, unknown>)) {
    if (key === UPDATE_PUBLIC_KEY_FIELD) {
      if (typeof candidate === "string" && parseUpdatePublicKey(candidate)) updatePublicKey = candidate;
      else if (candidate !== undefined && candidate !== "") rejected.push(UPDATE_PUBLIC_KEY_FIELD);
      continue;
    }
    if (key === ENGINE_FIELD) {
      if (isSidecarEngine(candidate)) engine = candidate;
      else if (candidate !== undefined && candidate !== "") rejected.push(ENGINE_FIELD);
      continue;
    }
    if (!(BUILD_CONFIG_KEYS as readonly string[]).includes(key)) {
      rejected.push(/^[A-Z][A-Z0-9_]{0,63}$/u.test(key) ? key : "_unknown");
      continue;
    }
    const typedKey = key as BuildConfigKey;
    if (typeof candidate !== "string" || candidate.length === 0) {
      if (candidate !== undefined && candidate !== "") rejected.push(typedKey);
      continue;
    }
    if (validBuildValue(typedKey, candidate, options)) config[typedKey] = candidate;
    else rejected.push(typedKey);
  }
  return {
    config,
    rejected,
    ...(updatePublicKey ? { updatePublicKey } : {}),
    ...(engine ? { engine } : {}),
  };
}

export function validBuildValue(key: BuildConfigKey, value: string, options: ParseOptions): boolean {
  // biome-ignore lint/suspicious/noControlCharactersInRegex: rejects control characters on purpose
  if (value.length > MAX_VALUE_LENGTH || /[\u0000- \u007f]/u.test(value)) return false;
  switch (key) {
    case "BENTO_TELEGRAM_API_ID":
      return /^[1-9][0-9]{0,11}$/u.test(value);
    case "BENTO_TELEGRAM_API_HASH":
      return /^[a-f0-9]{32}$/iu.test(value);
    case "BENTO_RELAY_URL":
      return validServiceUrl(value, ["wss:", "https:"], ["ws:", "http:"], options);
    case "BENTO_PUBLIC_SITE_URL":
      return validServiceUrl(value, ["https:"], ["http:"], options);
  }
}

function validServiceUrl(value: string, secure: string[], insecure: string[], options: ParseOptions): boolean {
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    return false;
  }
  if (url.username || url.password || url.search || url.hash || !url.hostname) return false;
  if (secure.includes(url.protocol)) return true;
  return options.allowLoopbackInsecure && insecure.includes(url.protocol) && LOOPBACK_HOSTS.has(url.hostname);
}

export interface LoadBuildConfigOptions {
  packaged: boolean;
  resourcesPath: string;
  environment: NodeJS.ProcessEnv;
  read?: (filePath: string) => Promise<string>;
}

/** Packaged builds read only the generated resource file; development reads the parent environment. */
export async function loadBuildConfig(options: LoadBuildConfigOptions): Promise<BuildConfigResult> {
  if (!options.packaged) {
    const candidate: Record<string, string> = Object.fromEntries(
      BUILD_CONFIG_KEYS.flatMap((key) => {
        const value = options.environment[key];
        return value === undefined ? [] : [[key, value]];
      }),
    );
    const updateKey = options.environment[UPDATE_PUBLIC_KEY_ENV];
    if (updateKey !== undefined) candidate[UPDATE_PUBLIC_KEY_FIELD] = updateKey;
    const engine = options.environment[ENGINE_ENV]?.trim();
    if (engine) candidate[ENGINE_FIELD] = engine;
    return { ...parseBuildConfig(candidate, { allowLoopbackInsecure: true }), source: "environment" };
  }
  const read = options.read ?? ((filePath: string) => readFile(filePath, "utf8"));
  let raw: string;
  try {
    raw = await read(path.join(options.resourcesPath, BUILD_CONFIG_FILE));
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return { config: {}, rejected: [], source: "packaged" };
    return { config: {}, rejected: ["_document"], source: "packaged" };
  }
  if (Buffer.byteLength(raw, "utf8") > MAX_BUILD_CONFIG_BYTES)
    return { config: {}, rejected: ["_document"], source: "packaged" };
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return { config: {}, rejected: ["_document"], source: "packaged" };
  }
  return { ...parseBuildConfig(parsed, { allowLoopbackInsecure: false }), source: "packaged" };
}

export interface SidecarRuntimeEnvironment {
  /** Non-secret runtime configuration added to every sidecar spawn. */
  set: Record<string, string>;
  /** Inherited variables removed before spawning. */
  strip: string[];
}

export function sidecarRuntimeEnvironment(options: {
  packaged: boolean;
  buildConfig: BuildConfig;
  environment: NodeJS.ProcessEnv;
}): SidecarRuntimeEnvironment {
  const set: Record<string, string> = { ...options.buildConfig } as Record<string, string>;
  // Only validated build values reach sidecars; invalid or (when packaged) inherited ones are dropped.
  const strip: string[] = [...ALWAYS_STRIPPED_ENVIRONMENT, ...BUILD_CONFIG_KEYS.filter((key) => !(key in set))];
  if (options.packaged) {
    // Packaged release builds run as production, where the backend refuses the simulated Telegram cloud.
    set.ENVIRONMENT = "production";
    if (options.environment.STORAGE_BACKEND === "fake") strip.push("STORAGE_BACKEND");
  } else if (options.environment.BENTO_DEV_STORAGE_BACKEND === "fake") {
    set.STORAGE_BACKEND = "fake";
  }
  return { set, strip };
}

/** The engine a launch uses: the validated build value, otherwise the Python default. */
export function sidecarEngine(result: Pick<BuildConfigResult, "engine">): SidecarEngine {
  return result.engine ?? DEFAULT_SIDECAR_ENGINE;
}

/** Values that must never appear in logs even though they are not user secrets. */
export function buildConfigRedactions(config: BuildConfig): string[] {
  return config.BENTO_TELEGRAM_API_HASH ? [config.BENTO_TELEGRAM_API_HASH] : [];
}
