import { afterEach, beforeEach, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  checkKeyStore,
  checkSettingsRegistry,
  checkStorageMode,
  checkTelegram,
  engineSettingsError,
  loadSettings,
  type Runner,
  redactSecrets,
  settingsOf,
  validationDetail,
} from "./main";

let tmp: string;
beforeEach(() => {
  tmp = mkdtempSync(join(tmpdir(), "bento-doctor-"));
});
afterEach(() => rmSync(tmp, { recursive: true, force: true }));

test("load settings uses registry aliases and process precedence", () => {
  writeFileSync(join(tmp, ".env.example"), "DATA_DIR=./data\nEMBEDDINGS_PROVIDER=disabled\n", "utf8");

  const settings = loadSettings(tmp, { BENTO_EMBEDDING_PROVIDER: "mock" });

  expect(settings.embeddings_provider).toBe("mock");
  expect(settings.data_dir).toBe("./data");
  expect(checkSettingsRegistry(settings).status).toBe("pass");
});

test(".env overrides .env.example and aliases match case-insensitively", () => {
  writeFileSync(join(tmp, ".env.example"), "STORAGE_BACKEND=local\n", "utf8");
  writeFileSync(join(tmp, ".env"), "export storage_backend='fake' # dev\n", "utf8");

  expect(loadSettings(tmp, {}).storage_backend).toBe("fake");
});

test("telegram credentials are reported without echoing secret values", () => {
  const secret = "do-not-print-this-secret";
  const check = checkTelegram(
    settingsOf({ storage_backend: "telegram", telegram_api_id: "123", telegram_api_hash: secret }),
  );

  expect(check.status).toBe("pass");
  expect(check.detail).not.toContain(secret);
});

test("telegram mode without build credentials names the aliases", () => {
  const check = checkTelegram(settingsOf({ storage_backend: "telegram" }));

  expect(check.status).toBe("fail");
  expect(check.detail).toContain("BENTO_TELEGRAM_API_ID");
  expect(check.detail).toContain("BENTO_TELEGRAM_API_HASH");
});

test("local mode reports credentials without requiring them", () => {
  const check = checkTelegram(settingsOf({ storage_backend: "local" }));

  expect(check.status).toBe("pass");
  expect(check.detail).toContain("missing BENTO_TELEGRAM_API_ID");
  expect(checkStorageMode(settingsOf({ storage_backend: "fake" })).detail.startsWith("fake")).toBe(true);
});

test("non-numeric api id fails", () => {
  const settings = settingsOf({ storage_backend: "telegram", telegram_api_id: "abc", telegram_api_hash: "x" });
  expect(checkTelegram(settings).status).toBe("fail");
});

test("key store mode warns for file-based wrapping keys", () => {
  const key = Buffer.from("k".repeat(32)).toString("base64url");

  expect(checkKeyStore(tmp, { BENTO_DEVICE_WRAPPING_KEY: key }).status).toBe("pass");
  expect(checkKeyStore(tmp, { BENTO_DEVICE_WRAPPING_KEY: "short" }).status).toBe("fail");
  expect(checkKeyStore(tmp, {}).status).toBe("warn");
  mkdirSync(join(tmp, "secure"));
  writeFileSync(join(tmp, "secure", "wrapping.key"), key, "utf8");
  const check = checkKeyStore(tmp, {});
  expect(check.status).toBe("warn");
  expect(check.detail).toContain("protect this folder");
  expect(check.detail).not.toContain(key);
});

// The runner is faked, so the binary only has to exist (CI runs these tests without building the engine).
function fakeEngineBinDir(): string {
  const dir = join(tmp, "bin");
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, process.platform === "win32" ? "bento-sidecar.exe" : "bento-sidecar"), "");
  return dir;
}

test("validation and external diagnostics redact secret values", () => {
  const secret = "do-not-print-this-secret";
  const calls: string[][] = [];
  const binDir = fakeEngineBinDir();
  const runner: Runner = (command) => {
    calls.push(command.slice(1));
    return command[1] === "probe"
      ? { code: 1, stdout: '{"code":"settings_invalid","probe":"runtime","status":"failed"}\n', stderr: "" }
      : {
          code: 1,
          stdout: "",
          stderr: "1 validation error(s) for Settings: worker_concurrency: Input should be less than or equal to 8\n",
        };
  };

  const detail = engineSettingsError(tmp, { BENTO_ENGINE_BIN_DIR: binDir, PATH: process.env.PATH }, runner);

  expect(calls).toEqual([["probe", "runtime"], ["migrate"]]);
  expect(detail).toBe("invalid fields: worker_concurrency");
  expect(detail).not.toContain(secret);
  expect(validationDetail("garbage")).toBe("configuration is invalid");
  expect(redactSecrets(`compose failed near ${secret}`, settingsOf({ telegram_api_hash: secret }))).toBe(
    "compose failed near [REDACTED]",
  );
});

test("valid settings need only the probe", () => {
  const runner: Runner = () => ({ code: 0, stdout: '{"probe":"runtime","status":"ok"}\n', stderr: "" });
  expect(
    engineSettingsError(tmp, { BENTO_ENGINE_BIN_DIR: fakeEngineBinDir(), PATH: process.env.PATH }, runner),
  ).toBeNull();
});
