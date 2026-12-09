/**
 * `make doctor`: check that this checkout can run Bento headless (data directories, catalog, tools, settings).
 *
 * The Rust engine is the authority on settings: `bento-sidecar probe runtime` validates them with the same layering
 * the engine uses (process environment over `.env` in the working directory). This script reads only the handful of
 * values its checks need, with the aliases from `apps/engine/crates/bento-domain/src/settings_registry.rs`.
 */

import { Database } from "bun:sqlite";
import { existsSync, readdirSync, readFileSync, statSync, unlinkSync, writeFileSync } from "node:fs";
import { delimiter, isAbsolute, join, resolve, sep } from "node:path";
import { engineBinary, REPO_ROOT, run } from "../lib/engine";

export const REQUIRED_DATA_DIRS = ["db", "cache", "uploads", "models", "journal", "config"] as const;
export const WRAPPING_KEY_ENV = "BENTO_DEVICE_WRAPPING_KEY";
export const WRAPPING_KEY_FILE = "secure/wrapping.key";
const MODEL_MANIFEST = join(REPO_ROOT, "apps/engine/crates/bento-infrastructure/src/models/manifest.json");
const LEGACY_DEFAULT_SERVER_URL = "http://127.0.0.1:8080/v1/embeddings";

export type Status = "pass" | "warn" | "fail";
export interface Check {
  name: string;
  status: Status;
  detail: string;
}

/** The settings the checks read: key -> [env aliases in priority order, default, secret]. */
const FIELDS = {
  runtime_mode: [["BENTO_RUNTIME_MODE"], "headless", false],
  storage_backend: [["STORAGE_BACKEND"], "telegram", false],
  data_dir: [["DATA_DIR"], "/app/data", false],
  embeddings_provider: [["EMBEDDINGS_PROVIDER", "BENTO_EMBEDDING_PROVIDER"], "disabled", false],
  smart_search_model: [["BENTO_SMART_SEARCH_MODEL"], "", false],
  custom_model_path: [["BENTO_CUSTOM_MODEL_PATH", "JINA_MODEL_PATH", "BENTO_EMBEDDING_MODEL_PATH"], "", false],
  llama_server_path: [["BENTO_LLAMA_SERVER_BINARY"], "", false],
  embedding_server_url: [["BENTO_EMBEDDING_SERVER_URL"], "", false],
  telegram_api_id: [["BENTO_TELEGRAM_API_ID"], "", true],
  telegram_api_hash: [["BENTO_TELEGRAM_API_HASH"], "", true],
} as const satisfies Record<string, readonly [readonly string[], string, boolean]>;

export type SettingKey = keyof typeof FIELDS;
export type Settings = Record<SettingKey, string>;
type Environ = Record<string, string | undefined>;

export function settingsOf(values: Partial<Settings>): Settings {
  const settings = {} as Settings;
  for (const [key, [, fallback]] of Object.entries(FIELDS) as [SettingKey, (typeof FIELDS)[SettingKey]][]) {
    settings[key] = values[key] ?? fallback;
  }
  return settings;
}

/** `KEY=value` lines (optional `export`, quotes and trailing comments), like python-dotenv for simple files. */
export function parseDotenv(text: string): Record<string, string> {
  const values: Record<string, string> = {};
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith("#")) continue;
    const match = /^(?:export\s+)?([A-Za-z_][A-Za-z0-9_.-]*)\s*=\s*(.*)$/.exec(line);
    if (!match) continue;
    const [, key, rest = ""] = match;
    let value = rest.trim();
    const quote = value[0];
    if ((quote === '"' || quote === "'") && value.indexOf(quote, 1) > 0) {
      value = value.slice(1, value.indexOf(quote, 1));
      if (quote === '"') value = value.replace(/\\n/g, "\n").replace(/\\"/g, '"');
    } else {
      value = value.replace(/\s+#.*$/, "");
    }
    values[key as string] = value;
  }
  return values;
}

function readDotenv(path: string): Record<string, string> {
  return existsSync(path) && statSync(path).isFile() ? parseDotenv(readFileSync(path, "utf8")) : {};
}

function lookup(layer: Environ, alias: string): string | undefined {
  if (layer[alias] !== undefined) return layer[alias];
  const lowered = alias.toLowerCase();
  for (const [name, value] of Object.entries(layer)) if (name.toLowerCase() === lowered) return value;
  return undefined;
}

/** `.env.example`, then `.env`, then the process environment; a layer replaces every alias of a setting it names. */
export function loadSettings(root: string, environ: Environ = process.env): Settings {
  const layers = [readDotenv(join(root, ".env.example")), readDotenv(join(root, ".env")), environ];
  const values: Partial<Settings> = {};
  for (const [key, [aliases]] of Object.entries(FIELDS) as [SettingKey, (typeof FIELDS)[SettingKey]][]) {
    for (const layer of layers) {
      const aliasesWith = [...aliases, key];
      const present = aliasesWith.map((alias) => lookup(layer, alias)).find((value) => value !== undefined);
      if (present !== undefined) values[key] = present;
    }
  }
  return settingsOf(values);
}

export function wrappingKeyEnvironment(root: string, environ: Environ = process.env): Record<string, string> {
  const values: Record<string, string> = {};
  const fromFile = readDotenv(join(root, ".env"))[WRAPPING_KEY_ENV];
  if (fromFile) values[WRAPPING_KEY_ENV] = fromFile;
  const fromProcess = environ[WRAPPING_KEY_ENV];
  if (fromProcess) values[WRAPPING_KEY_ENV] = fromProcess;
  return values;
}

/** `N validation error(s) for Settings: field: message; field: message` -> `invalid fields: a, b`. */
export function validationDetail(message: string): string {
  const body = message.split("for Settings:")[1];
  const fields = new Set<string>();
  for (const part of (body ?? "").split(";")) {
    const field = /^\s*([a-z_][a-z0-9_]*)\s*:/.exec(part)?.[1];
    if (field) fields.add(field);
  }
  return fields.size ? `invalid fields: ${[...fields].sort().join(", ")}` : "configuration is invalid";
}

export type Runner = (
  command: string[],
  options: { cwd: string; env: Environ },
) => { code: number; stdout: string; stderr: string };

/** Validate the settings with the engine. Returns null when they are valid, else the failure detail. */
export function engineSettingsError(root: string, environ: Environ = process.env, runner: Runner = run): string | null {
  const sidecar = engineBinary("bento-sidecar", environ);
  const probe = runner([sidecar, "probe", "runtime"], { cwd: root, env: environ });
  let code: string | undefined;
  try {
    code = (JSON.parse(probe.stdout.trim().split("\n").at(-1) ?? "{}") as { code?: string }).code;
  } catch {
    code = undefined;
  }
  if (probe.code === 0) return null;
  if (code !== "settings_invalid") return `engine probe failed: ${(probe.stderr || probe.stdout).trim() || code}`;
  // `migrate` reports the validation errors by field before it touches the catalog.
  const explain = runner([sidecar, "migrate"], { cwd: root, env: environ });
  return validationDetail(`${explain.stderr}\n${explain.stdout}`);
}

export function checkSettingsRegistry(settings: Settings): Check {
  return {
    name: "settings registry",
    status: "pass",
    detail: `the engine accepts the settings for ${settings.runtime_mode} mode`,
  };
}

export function checkDataDirs(dataDir: string): Check {
  const missing = REQUIRED_DATA_DIRS.filter((name) => !isDir(join(dataDir, name)));
  if (missing.length) {
    return { name: "data directories", status: "fail", detail: `missing ${missing.join(", ")}; run make setup` };
  }
  return { name: "data directories", status: "pass", detail: dataDir };
}

export function checkWritable(dataDir: string): Check {
  try {
    for (const child of REQUIRED_DATA_DIRS) {
      const probe = join(dataDir, child, ".doctor-write-test");
      writeFileSync(probe, "ok", "utf8");
      unlinkSync(probe);
    }
  } catch (error) {
    return { name: "writable volumes", status: "fail", detail: String((error as Error).message ?? error) };
  }
  return { name: "writable volumes", status: "pass", detail: "all data directories are writable" };
}

export function checkDbMigrated(dataDir: string): Check {
  const dbPath = join(dataDir, "db", "bento.sqlite3");
  if (!existsSync(dbPath)) {
    return { name: "database migration", status: "fail", detail: "missing data/db/bento.sqlite3; run make setup" };
  }
  let version: { version_num: string } | null;
  try {
    const db = new Database(dbPath, { readonly: true });
    try {
      version = db.query("select version_num from alembic_version").get() as { version_num: string } | null;
    } finally {
      db.close();
    }
  } catch (error) {
    return {
      name: "database migration",
      status: "fail",
      detail: `cannot read alembic_version: ${(error as Error).message}`,
    };
  }
  if (!version) return { name: "database migration", status: "fail", detail: "alembic_version is empty" };
  return { name: "database migration", status: "pass", detail: `current revision ${version.version_num}` };
}

export function checkDockerCompose(root: string, settings: Settings): Check {
  const docker = which("docker");
  if (!docker) {
    return { name: "docker compose", status: "warn", detail: "docker CLI not found; Compose smoke cannot run here" };
  }
  const result = run([docker, "compose", "config", "--quiet"], { cwd: root });
  if (result.code !== 0) {
    const detail = (result.stderr || result.stdout).trim() || "docker compose config failed";
    return { name: "docker compose", status: "warn", detail: redactSecrets(detail, settings) };
  }
  return { name: "docker compose", status: "pass", detail: "compose file is valid" };
}

export function checkFfmpeg(): Check {
  if (!which("ffmpeg")) {
    return { name: "ffmpeg", status: "warn", detail: "ffmpeg not found; video thumbnails will be unavailable" };
  }
  return { name: "ffmpeg", status: "pass", detail: "ffmpeg is available" };
}

/** Android screenshot goldens live in Git LFS; without it they are pointer files and Roborazzi fails. */
export function checkGitLfs(root: string): Check {
  if (!which("git-lfs")) {
    return { name: "git-lfs", status: "warn", detail: "git-lfs not found; Android screenshot tests need it" };
  }
  const sample = firstScreenshot(join(root, "apps", "android"));
  if (sample && readFileSync(sample).subarray(0, 40).toString("latin1").startsWith("version https://git-lfs")) {
    return { name: "git-lfs", status: "warn", detail: "screenshot goldens are LFS pointers; run `git lfs pull`" };
  }
  return { name: "git-lfs", status: "pass", detail: "git-lfs is available" };
}

/** Smart search (`embeddings_provider`: `disabled | managed | custom | mock`). */
export function checkModel(root: string, dataDir: string, settings: Settings, environ: Environ = process.env): Check {
  const provider = settings.embeddings_provider;
  const name = "embedding model";
  if (provider === "disabled") return { name, status: "pass", detail: "embeddings disabled" };
  if (provider === "mock") return { name, status: "pass", detail: "mock embeddings (no model file)" };
  if (provider === "custom") {
    const configured = settings.custom_model_path.trim();
    if (!configured) return { name, status: "fail", detail: "custom provider without custom_model_path" };
    const modelPath = resolveModelPath(root, dataDir, configured);
    if (!isFile(modelPath)) return { name, status: "fail", detail: `custom model missing at ${modelPath}` };
    return checkLlamaServer(settings, dataDir, "custom model is present", environ);
  }
  if (provider === "managed") {
    const installed = managedModelInstalled(dataDir, settings);
    if (installed === null) return { name, status: "warn", detail: "the packaged model manifest is unavailable" };
    if (!installed) {
      return { name, status: "warn", detail: "smart search model not downloaded yet (Settings > Smart search)" };
    }
    return checkLlamaServer(settings, dataDir, "managed model is installed", environ);
  }
  return { name, status: "fail", detail: `unknown embeddings provider '${provider}'` };
}

interface ManifestModel {
  model_id: string;
  revision: string;
  files: { name: string; role: string }[];
}

/** Whether the chosen (or default) managed model has a verified weights file under `<data_dir>/models`. */
export function managedModelInstalled(
  dataDir: string,
  settings: Settings,
  manifestPath = MODEL_MANIFEST,
): boolean | null {
  let manifest: { default_model_id: string; models: ManifestModel[] };
  try {
    manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  } catch {
    return null;
  }
  const chosen = settings.smart_search_model.trim();
  const spec =
    manifest.models.find((model) => chosen && model.model_id === chosen) ??
    manifest.models.find((model) => model.model_id === manifest.default_model_id);
  if (!spec) return null;
  const directory = join(dataDir, "models", spec.model_id, spec.revision);
  return spec.files
    .filter((file) => file.role === "weights")
    .some((file) => {
      const finalPath = join(directory, file.name);
      try {
        const marker = JSON.parse(readFileSync(`${finalPath}.verified`, "utf8")) as Record<string, unknown>;
        const stat = statSync(finalPath, { bigint: true });
        return (
          marker.role === "weights" &&
          BigInt(Number(marker.size_bytes)) === stat.size &&
          BigInt(String(marker.mtime_ns)) === stat.mtimeNs
        );
      } catch {
        return false;
      }
    });
}

function configuredServerUrl(raw: string): string | null {
  let text = raw.trim();
  if (text === LEGACY_DEFAULT_SERVER_URL) return null;
  text = text.replace(/\/+$/, "");
  for (const suffix of ["/v1/embeddings", "/embeddings", "/v1"]) {
    if (text.endsWith(suffix)) {
      text = text.slice(0, -suffix.length).replace(/\/+$/, "");
      break;
    }
  }
  return text || null;
}

/** Same search order as the engine: setting, `BENTO_LLAMA_SERVER_PATH`, next to the engine, downloaded, `PATH`. */
export function resolveLlamaServer(
  settingPath: string,
  dataDir: string,
  environ: Environ = process.env,
): string | null {
  const name = process.platform === "win32" ? "llama-server.exe" : "llama-server";
  let engineDir: string | null = null;
  try {
    engineDir = resolve(engineBinary("bento-sidecar", environ), "..");
  } catch {
    engineDir = null;
  }
  const candidates = [
    settingPath || undefined,
    environ.BENTO_LLAMA_SERVER_PATH,
    engineDir ? join(engineDir, "llama-server", name) : undefined,
    join(dataDir, "runtimes", "llama-server", name),
  ];
  for (const candidate of candidates) if (candidate && isExecutable(candidate)) return candidate;
  return which("llama-server", environ.PATH);
}

function checkLlamaServer(settings: Settings, dataDir: string, present: string, environ: Environ): Check {
  const name = "embedding model";
  if (configuredServerUrl(settings.embedding_server_url)) {
    return { name, status: "pass", detail: `${present}; using embedding_server_url` };
  }
  if (!resolveLlamaServer(settings.llama_server_path.trim(), dataDir, environ)) {
    return {
      name,
      status: "warn",
      detail: `${present}, but llama-server was not found (llama_server_path, BENTO_LLAMA_SERVER_PATH or PATH)`,
    };
  }
  return { name, status: "pass", detail: `${present}; llama-server found` };
}

export const STORAGE_MODES: Record<string, string> = {
  local: "local (this device only, no Telegram)",
  telegram: "telegram (encrypted vault in the user's Telegram account)",
  fake: "fake (simulated Telegram for development only)",
};

export function checkStorageMode(settings: Settings): Check {
  return {
    name: "storage mode",
    status: "pass",
    detail: STORAGE_MODES[settings.storage_backend] ?? settings.storage_backend,
  };
}

/** Bento's own Telegram application credentials are build configuration, never user input. */
export function checkTelegram(settings: Settings): Check {
  const name = "telegram credentials";
  const keys = ["telegram_api_id", "telegram_api_hash"] as const;
  const missing = keys.filter((key) => !settings[key].trim()).map((key) => FIELDS[key][0][0]);
  const apiId = settings.telegram_api_id.trim();
  if (apiId && !/^\d+$/.test(apiId)) {
    return { name, status: "fail", detail: `${FIELDS.telegram_api_id[0][0]} must be a number` };
  }
  if (settings.storage_backend !== "telegram") {
    const state = missing.length ? `missing ${missing.join(", ")}` : "present";
    return { name, status: "pass", detail: `not required in ${settings.storage_backend} mode (${state})` };
  }
  if (missing.length) return { name, status: "fail", detail: `missing ${missing.join(", ")}` };
  return { name, status: "pass", detail: "build credentials are present" };
}

function decodesTo32Bytes(raw: string): boolean {
  if (!/^[A-Za-z0-9_-]*={0,2}$/.test(raw)) return false;
  const unpadded = raw.replace(/=+$/, "");
  if (unpadded.length % 4 === 1) return false;
  return Buffer.from(unpadded, "base64url").length === 32;
}

export function checkKeyStore(dataDir: string, environ: Environ): Check {
  const name = "key store";
  const raw = (environ[WRAPPING_KEY_ENV] ?? "").trim();
  if (raw) {
    if (!decodesTo32Bytes(raw)) {
      return { name, status: "fail", detail: `${WRAPPING_KEY_ENV} must be a base64url-encoded 32-byte key` };
    }
    return { name, status: "pass", detail: `wrapping key from ${WRAPPING_KEY_ENV}` };
  }
  if (isFile(join(dataDir, WRAPPING_KEY_FILE))) {
    return {
      name,
      status: "warn",
      detail: `file-based wrapping key at ${WRAPPING_KEY_FILE}; protect this folder (protege esta carpeta)`,
    };
  }
  return {
    name,
    status: "warn",
    detail: `no ${WRAPPING_KEY_ENV}; a file-based wrapping key will be created at ${WRAPPING_KEY_FILE}`,
  };
}

export function redactSecrets(detail: string, settings: Settings): string {
  let redacted = detail;
  for (const [key, [, , secret]] of Object.entries(FIELDS) as [SettingKey, (typeof FIELDS)[SettingKey]][]) {
    const value = settings[key];
    if (secret && value) redacted = redacted.split(value).join("[REDACTED]");
  }
  return redacted;
}

export function resolvePath(root: string, value: string): string {
  return isAbsolute(value) ? value : resolve(root, value);
}

export function resolveModelPath(root: string, dataDir: string, value: string): string {
  if (isAbsolute(value)) return value;
  const first = value.split(/[\\/]/).filter((part) => part && part !== ".")[0];
  return first === "data" ? resolve(root, value) : resolve(dataDir, value);
}

function isDir(path: string): boolean {
  try {
    return statSync(path).isDirectory();
  } catch {
    return false;
  }
}

function isFile(path: string): boolean {
  try {
    return statSync(path).isFile();
  } catch {
    return false;
  }
}

function isExecutable(path: string): boolean {
  try {
    return statSync(path).isFile() && (process.platform === "win32" || (statSync(path).mode & 0o111) !== 0);
  } catch {
    return false;
  }
}

function which(command: string, path = process.env.PATH ?? ""): string | null {
  const names = process.platform === "win32" ? [`${command}.exe`, `${command}.cmd`, command] : [command];
  for (const dir of path.split(delimiter)) {
    for (const name of names) {
      const candidate = join(dir, name);
      if (dir && isExecutable(candidate)) return candidate;
    }
  }
  return null;
}

function firstScreenshot(dir: string): string | null {
  let entries: string[];
  try {
    entries = readdirSync(dir, { recursive: true, encoding: "utf8" });
  } catch {
    return null;
  }
  const match = entries
    .filter((entry) => entry.endsWith(".png") && `${sep}${entry}`.includes(`${sep}screenshots${sep}`))
    .sort()[0];
  return match ? join(dir, match) : null;
}

export function main(root = REPO_ROOT, environ: Environ = process.env): number {
  const settings = loadSettings(root, environ);
  const invalid = engineSettingsError(root, environ);
  if (invalid) {
    console.log(`[FAIL] settings registry: ${redactSecrets(invalid, settings)}`);
    console.error("Doctor failed: settings registry");
    return 1;
  }
  const dataDir = resolvePath(root, settings.data_dir);
  const checks = [
    checkSettingsRegistry(settings),
    checkDataDirs(dataDir),
    checkWritable(dataDir),
    checkDbMigrated(dataDir),
    checkDockerCompose(root, settings),
    checkFfmpeg(),
    checkGitLfs(root),
    checkModel(root, dataDir, settings, environ),
    checkStorageMode(settings),
    checkTelegram(settings),
    checkKeyStore(dataDir, wrappingKeyEnvironment(root, environ)),
  ];
  for (const check of checks) console.log(`[${check.status.toUpperCase()}] ${check.name}: ${check.detail}`);
  const failures = checks.filter((check) => check.status === "fail");
  if (failures.length) {
    console.error(`Doctor failed: ${failures.map((check) => check.name).join(", ")}`);
    return 1;
  }
  console.log(`Doctor passed: STORAGE_BACKEND=${settings.storage_backend}.`);
  return 0;
}

if (import.meta.main) process.exit(main());
