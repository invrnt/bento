import { spawn } from "node:child_process";
import { cp, mkdir, rm } from "node:fs/promises";
import { resolve } from "node:path";
import {
  checkLlamaBundle,
  LLAMA_RESOURCE_DIR,
  LLAMA_SERVER_DIR_ENV,
  llamaBuildOutput,
  readLlamaPin,
  repositoryRoot,
  skipLlamaServer,
} from "./llama-server.mjs";

const output = resolve(import.meta.dirname, `../resources/sidecars/${process.platform}-${process.arch}`);
await rm(output, { recursive: true, force: true });
await mkdir(output, { recursive: true });

// BENTO_ENGINE selects the backend bundled as resources/bento-sidecar (same path and CLI surface for both);
// write-build-config.mjs records the same value so the packaged app knows not to spawn a separate worker.
const engine = process.env.BENTO_ENGINE?.trim() || "python";
if (engine === "rust") {
  // One self-contained binary: its `api` hosts the worker. Native library notes: scripts/build-engine.sh.
  // PDFium (PDF previews and text) is bundled from the pinned chromium/8179 build unless a file is given.
  process.env.BENTO_PDFIUM_LIBRARY ||= "download";
  await run("bash", [
    resolve(repositoryRoot, "scripts", "build-engine.sh"),
    "--sidecar-only",
    "--out",
    resolve(output, "bento-sidecar"),
  ]);
} else if (engine === "python") {
  // Optional persistent PyInstaller cache for local CI/iteration; releases leave this unset for a clean build.
  const sharedWorkDir = process.env.BENTO_PYINSTALLER_WORK_DIR?.trim();
  const sidecarArgs = [
    "run",
    "--project",
    resolve(import.meta.dirname, "../../api"),
    "--extra",
    "desktop",
    "python",
    resolve(import.meta.dirname, "../../api/scripts/build_desktop_sidecar.py"),
    "--output",
    output,
  ];
  if (sharedWorkDir) {
    await mkdir(resolve(sharedWorkDir), { recursive: true });
    sidecarArgs.push("--workpath", resolve(sharedWorkDir), "--no-clean");
  }

  await run("uv", sidecarArgs);
  if (!sharedWorkDir) {
    await rm(resolve(output, ".pyinstaller-work"), { recursive: true, force: true });
  }
} else {
  throw new Error(`BENTO_ENGINE must be "python" or "rust", got "${engine}"`);
}

// llama-server is downloaded on demand when the user enables smart search; set BENTO_BUNDLE_LLAMA_SERVER=1 to bundle it.
if (skipLlamaServer()) {
  console.log("Slim desktop sidecar: llama-server omitted (downloaded on demand when smart search is activated)");
} else {
  const source = llamaBuildOutput();
  if (!process.env[LLAMA_SERVER_DIR_ENV]) {
    // The build script is a no-op when its cached output already matches the pin and flags.
    if (process.platform === "win32") {
      await run("powershell", [
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        resolve(repositoryRoot, "scripts", "build-llama-server.ps1"),
        "-Out",
        source,
      ]);
    } else {
      await run("bash", [resolve(repositoryRoot, "scripts", "build-llama-server.sh"), "--out", source]);
    }
  }
  const pin = await readLlamaPin();
  const problems = await checkLlamaBundle(source, { pin });
  if (problems.length) throw new Error(`llama-server build output is not usable:\n  - ${problems.join("\n  - ")}`);
  const destination = resolve(output, LLAMA_RESOURCE_DIR);
  await cp(source, destination, { recursive: true, verbatimSymlinks: false });
  const copied = await checkLlamaBundle(destination, { pin });
  if (copied.length) throw new Error(`llama-server copy is corrupt:\n  - ${copied.join("\n  - ")}`);
}

async function run(command, args) {
  const child = spawn(command, args, { stdio: "inherit" });
  const exitCode = await new Promise((resolveExit, reject) => {
    child.once("error", reject);
    child.once("exit", (code) => resolveExit(code ?? 1));
  });
  if (exitCode !== 0) process.exit(exitCode);
}
