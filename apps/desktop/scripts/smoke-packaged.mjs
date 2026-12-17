import { spawn } from "node:child_process";
import { constants } from "node:fs";
import { access, mkdir, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { LLAMA_RESOURCE_DIR, llamaServerExecutable, readLlamaPin, skipLlamaServer } from "./llama-server.mjs";
import { apiStartupMs, findLogFiles, formatLogDiagnostics } from "./smoke-diagnostics.mjs";

// `--appimage FILE` smokes a Linux AppImage instead of the unpacked bundle. It runs with --appimage-extract-and-run
// (CI runners have no FUSE), so the AppImage runtime, AppRun and its sandbox probe are exercised as users run them.
const appImageIndex = process.argv.indexOf("--appimage");
const appImage = appImageIndex === -1 ? undefined : process.argv[appImageIndex + 1];
if (appImageIndex !== -1 && !appImage) throw new Error("--appimage needs the AppImage file");
const roots = [resolve(import.meta.dirname, "../out"), resolve(import.meta.dirname, "../../../dist/desktop")];
let executable;
if (appImage) {
  executable = resolve(appImage);
  await access(executable, constants.X_OK);
}
for (const root of appImage ? [] : roots) {
  try {
    const directories = await readdir(root, { withFileTypes: true });
    const packaged = directories.find(
      (entry) => entry.isDirectory() && entry.name.includes(`${process.platform}-${process.arch}`),
    );
    if (!packaged) continue;
    executable =
      process.platform === "darwin"
        ? join(root, packaged.name, "Bento.app", "Contents", "MacOS", "bento")
        : process.platform === "win32"
          ? join(root, packaged.name, "bento.exe")
          : join(root, packaged.name, "bento");
    await access(executable, constants.X_OK);
    break;
  } catch {}
}
if (!executable) throw new Error("No native packaged Bento executable was found; run npm run package first");

const profile = join(tmpdir(), `bento-desktop-smoke-${process.pid}`);
await smokeLlamaServer();
// Run 1 is the cold first start (new profile, fresh database migrations); run 2 reuses the profile.
await runWithDiagnostics(1);
await mkdir(join(profile, "retention"), { recursive: true });
await writeFile(join(profile, "retention", "sentinel"), "retain desktop data across upgrades and uninstall", "utf8");
await runWithDiagnostics(2);
await access(join(profile, "retention", "sentinel"), constants.R_OK);
await rm(profile, { recursive: true, force: true });

/** Reports each run's timing; on failure prints which run failed and the redacted tail of the profile's logs. */
async function runWithDiagnostics(run) {
  const started = Date.now();
  const seconds = () => ((Date.now() - started) / 1000).toFixed(1);
  try {
    await runPackaged();
  } catch (error) {
    console.error(`Packaged smoke run ${run} of 2 failed after ${seconds()} s`);
    const files = await findLogFiles(profile, { home: homedir() });
    console.error(await formatLogDiagnostics(files));
    throw error;
  }
  const desktopLog = (await findLogFiles(profile, { home: homedir() })).find(
    (file) => basename(file) === "desktop.jsonl",
  );
  const startup = desktopLog ? apiStartupMs(await readFile(desktopLog, "utf8").catch(() => "")) : null;
  const api = startup === null ? "" : `; the API reported its port ${(startup / 1000).toFixed(1)} s after spawn`;
  console.log(`Packaged smoke run ${run} of 2 passed in ${seconds()} s${api}`);
}

async function runPackaged() {
  const command = process.platform === "linux" && process.env.DISPLAY === undefined ? "xvfb-run" : executable;
  const executableArgs = [...(appImage ? ["--appimage-extract-and-run"] : []), `--user-data-dir=${profile}`];
  const args = command === executable ? executableArgs : ["-a", executable, ...executableArgs];
  const child = spawn(command, args, {
    env: { ...process.env, BENTO_DESKTOP_SMOKE: "1", XDG_CONFIG_HOME: profile, XDG_CACHE_HOME: join(profile, "cache") },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let output = "";
  child.stdout.on("data", (chunk) => {
    output += String(chunk);
  });
  child.stderr.on("data", (chunk) => {
    output += String(chunk);
  });
  const exitCode = await new Promise((resolveExit, reject) => {
    const timeout = setTimeout(() => {
      child.kill("SIGKILL");
      reject(new Error(`Packaged smoke timed out: ${output.slice(-4000)}`));
    }, 75_000);
    child.once("error", (error) => {
      clearTimeout(timeout);
      reject(error);
    });
    child.once("exit", (code) => {
      clearTimeout(timeout);
      resolveExit(code ?? 1);
    });
  });
  if (exitCode !== 0) throw new Error(`Packaged Bento exited with ${exitCode}: ${output.slice(-2000)}`);
  if (/electron\/default_app|localhost:5173|ERR_FILE_NOT_FOUND/u.test(output))
    throw new Error(`Packaged smoke found a development/runtime leak: ${output.slice(-2000)}`);
}

/** The bundled llama-server must start on this machine and report the pinned build (no model, no network). */
async function smokeLlamaServer() {
  if (appImage) {
    console.log("AppImage: llama-server smoke skipped (run on the unpacked bundle it was built from)");
    return;
  }
  if (skipLlamaServer()) {
    console.log("Slim desktop package: llama-server smoke skipped (installed on demand)");
    return;
  }
  const resources =
    process.platform === "darwin"
      ? resolve(dirname(executable), "..", "Resources")
      : join(dirname(executable), "resources");
  const llamaServer = join(resources, LLAMA_RESOURCE_DIR, llamaServerExecutable());
  await access(llamaServer, process.platform === "win32" ? constants.R_OK : constants.X_OK);
  const pin = await readLlamaPin();
  const child = spawn(llamaServer, ["--version"], { cwd: tmpdir(), stdio: ["ignore", "pipe", "pipe"] });
  let output = "";
  child.stdout.on("data", (chunk) => {
    output += String(chunk);
  });
  child.stderr.on("data", (chunk) => {
    output += String(chunk);
  });
  const exitCode = await new Promise((resolveExit, reject) => {
    const timeout = setTimeout(() => {
      child.kill("SIGKILL");
      reject(new Error(`llama-server --version timed out: ${output.slice(-2000)}`));
    }, 15_000);
    child.once("error", (error) => {
      clearTimeout(timeout);
      reject(error);
    });
    child.once("exit", (code) => {
      clearTimeout(timeout);
      resolveExit(code ?? 1);
    });
  });
  if (exitCode !== 0) throw new Error(`llama-server --version exited with ${exitCode}: ${output.slice(-2000)}`);
  if (!output.includes(pin.buildNumber))
    throw new Error(`llama-server does not report build ${pin.buildNumber}: ${output.slice(-2000)}`);
}
