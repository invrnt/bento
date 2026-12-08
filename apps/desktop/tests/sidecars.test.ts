import { EventEmitter } from "node:events";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { PassThrough } from "node:stream";
import { describe, expect, it, vi } from "vitest";
import { type SidecarEngine, sidecarRuntimeEnvironment } from "../src/main/build-config";
import { RedactingLog } from "../src/main/redaction";
import { LEGACY_SECRET_SETTING_KEYS } from "../src/main/secrets";
import {
  parseApiReadyLine,
  resolveSidecarCommand,
  SECRET_ENVIRONMENT,
  SECRET_SETTING_KEYS,
  SidecarSupervisor,
} from "../src/main/sidecars";
import { BENTO_ORIGIN } from "../src/shared/contracts";

class FakeChild extends EventEmitter {
  pid = 42;
  exitCode: number | null = null;
  stdout = new PassThrough();
  stderr = new PassThrough();
  signals: NodeJS.Signals[] = [];

  kill(signal: NodeJS.Signals = "SIGTERM"): boolean {
    this.signals.push(signal);
    if (signal === "SIGTERM") this.exit(0, signal);
    return true;
  }

  exit(code: number, signal: NodeJS.Signals | null = null): void {
    if (this.exitCode !== null) return;
    this.exitCode = code;
    this.emit("exit", code, signal);
  }
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
}

const API_PORT = 43127;

/** Mimics the sidecar: one-shot commands exit, the API announces the port it bound itself. */
function sidecarBehaviour(command: string, child: FakeChild, port = API_PORT): void {
  if (command === "migrate" || command === "probe") queueMicrotask(() => child.exit(0));
  if (command === "api") queueMicrotask(() => child.stdout.write(`BENTO_API_READY {"port":${port}}\n`));
}

function setup(engine?: SidecarEngine) {
  const launches: Array<{ command: string; args: string[]; child: FakeChild; env: NodeJS.ProcessEnv }> = [];
  const fetch = vi.fn(async () => jsonResponse({ status: "ready" }));
  const delay = vi.fn(async () => undefined);
  const supervisor = new SidecarSupervisor({
    command: { executable: "bento-sidecar", prefixArguments: [] },
    ...(engine ? { engine } : {}),
    dataDir: "/tmp/bento-test-data",
    secretEnvironment: { legacy_bot_token: "legacy-secret" },
    randomToken: () => "unguessable-per-launch-token-1234567890",
    fetch,
    delay,
    spawnProcess: (_executable, arguments_, options) => {
      const child = new FakeChild();
      const command = arguments_[0] ?? "";
      launches.push({ command, args: arguments_.slice(1), child, env: options.env });
      sidecarBehaviour(command, child);
      return child;
    },
  });
  return { delay, fetch, launches, supervisor };
}

describe("authenticated sidecar lifecycle", () => {
  it("starts api with --migrate, waits for authenticated API readiness, then starts worker", async () => {
    const { fetch, launches, supervisor } = setup();
    await supervisor.start();

    expect(launches.map((launch) => launch.command)).toEqual(["api", "worker"]);
    expect(launches[0]?.args).toEqual(["--migrate"]);
    // Neither the port nor the token is ever on a command line.
    for (const launch of launches) expect(launch.args.join(" ")).not.toMatch(/--port|unguessable/u);
    expect(launches[0]?.env).toMatchObject({
      BENTO_RUNTIME_MODE: "desktop",
      HOST: "127.0.0.1",
      DATA_DIR: "/tmp/bento-test-data",
      BENTO_DESKTOP_ORIGIN: BENTO_ORIGIN,
    });
    // Every sidecar learns the host PID so it can stop itself if the host dies.
    for (const launch of launches) expect(launch.env.BENTO_PARENT_PID).toBe(String(process.pid));
    expect(launches[0]?.env).not.toHaveProperty("API_PORT");
    expect(Object.values(launches[0]!.env)).not.toContain("legacy-secret");
    expect(launches[0]?.env.BENTO_DESKTOP_API_TOKEN).toBe("unguessable-per-launch-token-1234567890");
    // Only the API needs the token.
    expect(launches[1]!.env).not.toHaveProperty("BENTO_DESKTOP_API_TOKEN");
    const [url, init] = fetch.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toBe("http://127.0.0.1:43127/api/desktop/readiness");
    const headers = new Headers(init.headers);
    expect(headers.get("origin")).toBe(BENTO_ORIGIN);
    expect(headers.get("authorization")).toBe("Bearer unguessable-per-launch-token-1234567890");
    expect(supervisor.status).toEqual({ state: "ready", recoveryMode: false });
  });

  it("forwards no Bot API secrets and only registry-backed secret aliases", async () => {
    for (const legacy of LEGACY_SECRET_SETTING_KEYS) {
      expect(SECRET_SETTING_KEYS).not.toContain(legacy);
      expect(SECRET_ENVIRONMENT).not.toHaveProperty(legacy);
    }
    const registryPath = path.resolve(import.meta.dirname, "../../api/src/bento/domain/settings_registry.py");
    const registry = await readFile(registryPath, "utf8");
    const registeredSecrets = Object.fromEntries(
      [
        ...registry.matchAll(/_field\("([a-z0-9_]+)", \("([A-Z0-9_]+)"(?:,\s*"[A-Z0-9_]+")*,?\),[^\n]*secret=True\)/gu),
      ].map((match) => [match[1], match[2]] as const),
    );
    for (const [key, alias] of Object.entries(SECRET_ENVIRONMENT)) {
      expect(registeredSecrets[key]).toBe(alias);
      expect(SECRET_SETTING_KEYS).toContain(key);
    }

    const legacyValues = Object.fromEntries(LEGACY_SECRET_SETTING_KEYS.map((key) => [key, `value-for-${key}`]));
    const launches: Array<{ command: string; env: NodeJS.ProcessEnv }> = [];
    const supervisor = new SidecarSupervisor({
      command: { executable: "bento-sidecar", prefixArguments: [] },
      dataDir: "/tmp/bento-test-data",
      secretEnvironment: legacyValues,
      randomToken: () => "unguessable-per-launch-token-1234567890",
      fetch: async () => jsonResponse({ status: "ready" }),
      spawnProcess: (_executable, arguments_, options) => {
        const child = new FakeChild();
        const command = arguments_[0] ?? "";
        launches.push({ command, env: options.env });
        sidecarBehaviour(command, child);
        return child;
      },
    });
    await supervisor.start();
    const apiEnvironment = launches.find((launch) => launch.command === "api")!.env;
    for (const value of Object.values(legacyValues)) expect(Object.values(apiEnvironment)).not.toContain(value);
    expect(apiEnvironment).not.toHaveProperty("TELEGRAM_BOT_TOKEN");
    expect(apiEnvironment).not.toHaveProperty("BENTO_ENCRYPTION_KEY");
  });

  it("injects the device wrapping key and build configuration, stripping inherited overrides", async () => {
    const launches: Array<{ command: string; env: NodeJS.ProcessEnv }> = [];
    const inherited = {
      BENTO_DEVICE_WRAPPING_KEY: "inherited-wrapping-key",
      BENTO_RELAY_URL: "wss://inherited.example",
      PATH: process.env.PATH,
    };
    const previous = { ...process.env };
    Object.assign(process.env, inherited);
    try {
      const key = Buffer.alloc(32, 7).toString("base64url");
      const supervisor = new SidecarSupervisor({
        command: { executable: "bento-sidecar", prefixArguments: [] },
        dataDir: "/tmp/bento-test-data",
        runtimeEnvironment: { BENTO_TELEGRAM_API_ID: "12345", BENTO_RUNTIME_MODE: "headless" },
        strippedEnvironment: ["BENTO_RELAY_URL"],
        deviceWrappingKey: key,
        randomToken: () => "unguessable-per-launch-token-1234567890",
        fetch: async () => jsonResponse({ status: "ready" }),
        spawnProcess: (_executable, arguments_, options) => {
          const child = new FakeChild();
          const command = arguments_[0] ?? "";
          launches.push({ command, env: options.env });
          sidecarBehaviour(command, child);
          return child;
        },
      });
      await supervisor.start();
      await supervisor.runProbe({ kind: "ffmpeg" });
      for (const command of ["api", "worker", "probe"]) {
        const environment = launches.find((launch) => launch.command === command)!.env;
        expect(environment.BENTO_DEVICE_WRAPPING_KEY).toBe(key);
        expect(environment.BENTO_TELEGRAM_API_ID).toBe("12345");
        expect(environment).not.toHaveProperty("BENTO_RELAY_URL");
        // Fixed desktop values cannot be overridden by runtime configuration.
        expect(environment.BENTO_RUNTIME_MODE).toBe("desktop");
      }
    } finally {
      for (const key of Object.keys(inherited)) delete process.env[key];
      Object.assign(process.env, previous);
    }
  });

  it("spawns packaged API and worker sidecars as production without the fake cloud", async () => {
    const launches: Array<{ command: string; env: NodeJS.ProcessEnv }> = [];
    const inherited = { ENVIRONMENT: "local", STORAGE_BACKEND: "fake", BENTO_DEV_STORAGE_BACKEND: "fake" };
    Object.assign(process.env, inherited);
    try {
      const runtime = sidecarRuntimeEnvironment({ packaged: true, buildConfig: {}, environment: process.env });
      const supervisor = new SidecarSupervisor({
        command: { executable: "bento-sidecar", prefixArguments: [] },
        dataDir: "/tmp/bento-test-data",
        runtimeEnvironment: runtime.set,
        strippedEnvironment: runtime.strip,
        randomToken: () => "unguessable-per-launch-token-1234567890",
        fetch: async () => jsonResponse({ status: "ready" }),
        spawnProcess: (_executable, arguments_, options) => {
          const child = new FakeChild();
          launches.push({ command: arguments_[0] ?? "", env: options.env });
          sidecarBehaviour(arguments_[0] ?? "", child);
          return child;
        },
      });
      await supervisor.start();
      for (const command of ["api", "worker"]) {
        const environment = launches.find((launch) => launch.command === command)!.env;
        expect(environment.ENVIRONMENT).toBe("production");
        expect(environment).not.toHaveProperty("STORAGE_BACKEND");
        expect(environment).not.toHaveProperty("BENTO_DEV_STORAGE_BACKEND");
      }
    } finally {
      for (const key of Object.keys(inherited)) delete process.env[key];
    }
  });

  it("never forwards an inherited wrapping key when the backend must use its key file", async () => {
    const launches: Array<{ command: string; env: NodeJS.ProcessEnv }> = [];
    process.env.BENTO_DEVICE_WRAPPING_KEY = "inherited-wrapping-key";
    try {
      const supervisor = new SidecarSupervisor({
        command: { executable: "bento-sidecar", prefixArguments: [] },
        dataDir: "/tmp/bento-test-data",
        randomToken: () => "unguessable-per-launch-token-1234567890",
        fetch: async () => jsonResponse({ status: "ready" }),
        spawnProcess: (_executable, arguments_, options) => {
          const child = new FakeChild();
          launches.push({ command: arguments_[0] ?? "", env: options.env });
          sidecarBehaviour(arguments_[0] ?? "", child);
          return child;
        },
      });
      await supervisor.start();
      for (const launch of launches) expect(launch.env).not.toHaveProperty("BENTO_DEVICE_WRAPPING_KEY");
    } finally {
      delete process.env.BENTO_DEVICE_WRAPPING_KEY;
    }
  });

  it("waits for readiness and rejects when the supervisor enters recovery", async () => {
    const { supervisor } = setup();
    const ready = supervisor.waitUntilReady(1_000);
    await supervisor.start();
    await expect(ready).resolves.toBeUndefined();
    await expect(supervisor.waitUntilReady()).resolves.toBeUndefined();
    await supervisor.stop();
    const pending = supervisor.waitUntilReady(1_000);
    supervisor.emit("status", { state: "recovery", recoveryMode: true });
    await expect(pending).rejects.toThrow(/not available/u);
  });

  it("never proxies outside the relative API allowlist", async () => {
    const { fetch, supervisor } = setup();
    await supervisor.start();
    for (const candidate of ["/health", "http://evil.test/api/x", "//evil.test/api/x", "/api/../admin"]) {
      await expect(supervisor.apiFetch(candidate)).rejects.toThrow();
    }
    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it("restarts only the requested process group", async () => {
    const { launches, supervisor } = setup();
    await supervisor.start();
    const originalApi = launches[0]!.child;
    const originalWorker = launches[1]!.child;

    await supervisor.restart(["worker"]);
    expect(originalWorker.signals).toEqual(["SIGTERM"]);
    expect(originalApi.signals).toEqual([]);
    expect(launches.map((launch) => launch.command)).toEqual(["api", "worker", "worker"]);

    await supervisor.restart(["api"]);
    expect(originalApi.signals).toEqual(["SIGTERM"]);
    expect(launches.slice(-2).map((launch) => launch.command)).toEqual(["api", "worker"]);
  });

  it("uses bounded exponential crash backoff and enters recovery after three crashes", async () => {
    const { delay, launches, supervisor } = setup();
    const statuses: unknown[] = [];
    supervisor.on("status", (status) => statuses.push(status));
    await supervisor.start();

    launches[1]!.child.exit(1);
    await vi.waitFor(() => expect(launches.filter((item) => item.command === "worker")).toHaveLength(2));
    launches.at(-1)!.child.exit(1);
    await vi.waitFor(() => expect(launches.filter((item) => item.command === "worker")).toHaveLength(3));
    launches.at(-1)!.child.exit(1);
    await vi.waitFor(() => expect(supervisor.status).toEqual({ state: "recovery", recoveryMode: true }));

    expect(delay.mock.calls.slice(0, 2).map(([milliseconds]) => milliseconds)).toEqual([500, 1_000]);
    expect(statuses).toContainEqual({ state: "recovery", recoveryMode: true });
  });

  it("stops worker and API gracefully without spawning recovery replacements", async () => {
    const { launches, supervisor } = setup();
    await supervisor.start();
    await supervisor.stop();
    expect(launches[0]?.child.signals).toEqual(["SIGTERM"]);
    expect(launches[1]?.child.signals).toEqual(["SIGTERM"]);
    await Promise.resolve();
    expect(launches).toHaveLength(2);
    expect(supervisor.status.state).toBe("stopping");
  });

  it("restores crash monitoring after a controlled restart throws", async () => {
    const launches: Array<{ command: string; child: FakeChild }> = [];
    let failNextWorker = false;
    const supervisor = new SidecarSupervisor({
      command: { executable: "bento-sidecar", prefixArguments: [] },
      dataDir: "/tmp/bento-test-data",
      randomToken: () => "unguessable-per-launch-token-1234567890",
      fetch: async () => jsonResponse({ status: "ready" }),
      delay: async () => undefined,
      spawnProcess: (_executable, arguments_) => {
        const command = arguments_[0] ?? "";
        if (command === "worker" && failNextWorker) {
          failNextWorker = false;
          throw new Error("worker launch failed");
        }
        const child = new FakeChild();
        launches.push({ command, child });
        sidecarBehaviour(command, child);
        return child;
      },
    });
    await supervisor.start();
    const api = launches.find((launch) => launch.command === "api")!.child;
    failNextWorker = true;
    await expect(supervisor.restart(["worker"])).rejects.toThrow("worker launch failed");

    api.exit(1);
    await vi.waitFor(() => expect(launches.filter((launch) => launch.command === "api")).toHaveLength(2));
    expect(supervisor.status).toEqual({ state: "ready", recoveryMode: false });
  });

  it("rejects weak launch authentication before starting migrations", async () => {
    const { launches } = setup();
    const weak = new SidecarSupervisor({
      command: { executable: "bento-sidecar", prefixArguments: [] },
      dataDir: "/tmp/bento-test-data",
      randomToken: () => "weak",
      spawnProcess: () => {
        throw new Error("must not spawn");
      },
    });
    await expect(weak.start()).rejects.toThrow(/token.*short/i);
    expect(launches).toHaveLength(0);
  });
  it("reads the API port only from the API's own stdout and sends no token before it", async () => {
    const fetch = vi.fn(async () => jsonResponse({ status: "ready" }));
    let api: FakeChild | null = null;
    const supervisor = new SidecarSupervisor({
      command: { executable: "bento-sidecar", prefixArguments: [] },
      dataDir: "/tmp/bento-test-data",
      randomToken: () => "unguessable-per-launch-token-1234567890",
      fetch,
      delay: async () => undefined,
      spawnProcess: (_executable, arguments_) => {
        const child = new FakeChild();
        const command = arguments_[0] ?? "";
        if (command === "api") api = child;
        else sidecarBehaviour(command, child);
        return child;
      },
    });
    const started = supervisor.start();
    await vi.waitFor(() => expect(api).not.toBeNull());
    // Other output, partial lines, and malformed announcements are not a port.
    api!.stdout.write('INFO starting\nBENTO_API_READY {"port":0}\nBENTO_API_READY {"port":1,"x":2}\nBENTO_API_');
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(fetch).not.toHaveBeenCalled();
    await expect(supervisor.apiFetch("/api/health")).rejects.toThrow(/not available/u);
    api!.stdout.write('READY {"port":50123}\r\n');
    await started;
    const [url, init] = fetch.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toBe("http://127.0.0.1:50123/api/desktop/readiness");
    expect(init.redirect).toBe("error");
  });

  it("fails startup when the API exits or never reports its port", async () => {
    for (const behaviour of ["exit", "silent"] as const) {
      const fetch = vi.fn(async () => jsonResponse({ status: "ready" }));
      const lines: string[] = [];
      const supervisor = new SidecarSupervisor({
        command: { executable: "bento-sidecar", prefixArguments: [] },
        dataDir: "/tmp/bento-test-data",
        randomToken: () => "unguessable-per-launch-token-1234567890",
        fetch,
        log: new RedactingLog((line) => lines.push(line)),
        readinessTimeoutMs: 50,
        shutdownTimeoutMs: 10,
        spawnProcess: (_executable, arguments_) => {
          const child = new FakeChild();
          const command = arguments_[0] ?? "";
          if (command === "api" && behaviour === "exit") queueMicrotask(() => child.exit(1));
          else if (command !== "api") sidecarBehaviour(command, child);
          return child;
        },
      });
      await expect(supervisor.start()).rejects.toThrow(behaviour === "exit" ? /exited/u : /report its port/u);
      expect(fetch).not.toHaveBeenCalled();
      // The log (printed by the packaged smoke on failure) says when the API started and how the wait ended.
      const entries = lines.map((line) => JSON.parse(line) as { message: string; context: Record<string, unknown> });
      expect(entries[0]).toMatchObject({ message: "sidecar started", context: { command: "api", pid: 42 } });
      const failure = entries.find((entry) => entry.message === "desktop api startup failed");
      expect(failure?.context).toMatchObject({ readinessTimeoutMs: 50, running: behaviour === "silent" });
      expect(failure?.context.error).toMatch(behaviour === "exit" ? /exited/u : /report its port/u);
      expect(failure?.context.elapsedMs).toEqual(expect.any(Number));
    }
  });

  it("logs how long the API took to report its port", async () => {
    const lines: string[] = [];
    const supervisor = new SidecarSupervisor({
      command: { executable: "bento-sidecar", prefixArguments: [] },
      dataDir: "/tmp/bento-test-data",
      randomToken: () => "unguessable-per-launch-token-1234567890",
      fetch: async () => jsonResponse({ status: "ready" }),
      log: new RedactingLog((line) => lines.push(line)),
      spawnProcess: (_executable, arguments_) => {
        const child = new FakeChild();
        sidecarBehaviour(arguments_[0] ?? "", child);
        return child;
      },
    });
    await supervisor.start();
    const entries = lines.map((line) => JSON.parse(line) as { message: string; context: Record<string, unknown> });
    const reported = entries.find((entry) => entry.message === "desktop api reported its port");
    expect(reported?.context.elapsedMs).toEqual(expect.any(Number));
    const started = entries.filter((entry) => entry.message === "sidecar started");
    expect(started.map((entry) => entry.context.command)).toEqual(["api", "worker"]);
  });

  it("stops sending the token to a port as soon as its API exits and rotates the token per launch", async () => {
    let issued = 0;
    const launches: Array<{ command: string; child: FakeChild; env: NodeJS.ProcessEnv }> = [];
    const supervisor = new SidecarSupervisor({
      command: { executable: "bento-sidecar", prefixArguments: [] },
      dataDir: "/tmp/bento-test-data",
      randomToken: () => {
        issued += 1;
        return `unguessable-per-launch-token-${String(issued).padStart(12, "0")}`;
      },
      fetch: async () => jsonResponse({ status: "ready" }),
      delay: () => new Promise((resolve) => setTimeout(resolve, 5)),
      spawnProcess: (_executable, arguments_, options) => {
        const child = new FakeChild();
        const command = arguments_[0] ?? "";
        launches.push({ command, child, env: options.env });
        sidecarBehaviour(command, child, 40000 + launches.length);
        return child;
      },
    });
    await supervisor.start();
    const firstApi = launches.find((launch) => launch.command === "api")!;
    firstApi.child.exit(1);
    await expect(supervisor.apiFetch("/api/health")).rejects.toThrow(/not available/u);
    await vi.waitFor(() => expect(launches.filter((launch) => launch.command === "api")).toHaveLength(2));
    await vi.waitFor(() => expect(supervisor.status.state).toBe("ready"));
    const tokens = launches
      .filter((launch) => launch.command === "api")
      .map((launch) => launch.env.BENTO_DESKTOP_API_TOKEN);
    expect(new Set(tokens).size).toBe(2);
    // Each launch also issues a CLI token; every issued token is redacted.
    const apiLaunches = launches.filter((launch) => launch.command === "api");
    const issuedTokens = apiLaunches.flatMap((launch) => [
      launch.env.BENTO_DESKTOP_API_TOKEN,
      launch.env.BENTO_DESKTOP_CLI_TOKEN,
    ]);
    expect(new Set(issuedTokens).size).toBe(4);
    expect(supervisor.redactionValues()).toEqual(issuedTokens);
  });

  it("redacts sidecar output line by line, even when a secret is split across chunks", async () => {
    const lines: string[] = [];
    let supervisorRef: SidecarSupervisor | null = null;
    const log = new RedactingLog(
      (line) => lines.push(line),
      () => supervisorRef?.redactionValues() ?? [],
    );
    let api: FakeChild | null = null;
    const supervisor = new SidecarSupervisor({
      command: { executable: "bento-sidecar", prefixArguments: [] },
      dataDir: "/tmp/bento-test-data",
      randomToken: () => "unguessable-per-launch-token-1234567890",
      fetch: async () => jsonResponse({ status: "ready" }),
      log,
      spawnProcess: (_executable, arguments_) => {
        const child = new FakeChild();
        const command = arguments_[0] ?? "";
        if (command === "api") api = child;
        sidecarBehaviour(command, child);
        return child;
      },
    });
    supervisorRef = supervisor;
    await supervisor.start();
    api!.stderr.write("leaked unguessable-per-launch");
    api!.stderr.write("-token-1234567890 in a traceback\n");
    await vi.waitFor(() => expect(lines.some((line) => line.includes("in a traceback"))).toBe(true));
    const output = lines.join("\n");
    expect(output).not.toContain("unguessable-per-launch-token-1234567890");
    expect(output).not.toContain("-token-1234567890");
    expect(output).toContain("leaked [REDACTED] in a traceback");
  });

  it("parses only exact readiness announcements", () => {
    expect(parseApiReadyLine('BENTO_API_READY {"port":43127}')).toBe(43127);
    expect(parseApiReadyLine('BENTO_API_READY {"port": 1}')).toBe(1);
    for (const line of [
      'BENTO_API_READY {"port":0}',
      'BENTO_API_READY {"port":65536}',
      'BENTO_API_READY {"port":"43127"}',
      'BENTO_API_READY {"port":4312.7}',
      'BENTO_API_READY {"port":43127,"host":"0.0.0.0"}',
      "BENTO_API_READY [43127]",
      'bento_api_ready {"port":43127}',
      ' BENTO_API_READY {"port":43127}',
      'BENTO_API_READY {"port":43127',
    ])
      expect(parseApiReadyLine(line)).toBeNull();
  });

  it("ignores BENTO_SIDECAR_PATH in packaged builds and never forwards it", async () => {
    const environment = { BENTO_SIDECAR_PATH: "/tmp/evil-sidecar" };
    expect(resolveSidecarCommand("/opt/Bento/resources", true, "/src/api", environment, "linux")).toEqual({
      executable: path.join("/opt/Bento/resources", "bento-sidecar", "bento-sidecar"),
      prefixArguments: [],
    });
    expect(resolveSidecarCommand("C:/Bento/resources", true, "/src/api", environment, "win32").executable).toMatch(
      /bento-sidecar\.exe$/u,
    );
    expect(resolveSidecarCommand("/opt/Bento/resources", false, "/src/api", environment, "linux")).toEqual({
      executable: "/tmp/evil-sidecar",
      prefixArguments: [],
    });
    expect(resolveSidecarCommand("/opt/Bento/resources", false, "/src/api", {}, "linux")).toEqual({
      executable: "uv",
      prefixArguments: ["run", "--project", "/src/api", "bento-sidecar"],
    });

    const inherited = {
      BENTO_SIDECAR_PATH: "/tmp/evil-sidecar",
      BENTO_DESKTOP_API_TOKEN: "inherited-token",
      API_PORT: "1",
    };
    Object.assign(process.env, inherited);
    try {
      const { launches, supervisor } = setup();
      await supervisor.start();
      for (const launch of launches) {
        expect(launch.env).not.toHaveProperty("BENTO_SIDECAR_PATH");
        expect(launch.env).not.toHaveProperty("API_PORT");
        expect(launch.env.BENTO_DESKTOP_API_TOKEN).not.toBe("inherited-token");
      }
    } finally {
      for (const key of Object.keys(inherited)) delete process.env[key];
    }
  });

  it("issues a separate per-launch CLI token to the API only and announces the endpoint while ready", async () => {
    let counter = 0;
    const launches: Array<{ command: string; args: string[]; child: FakeChild; env: NodeJS.ProcessEnv }> = [];
    const lines: string[] = [];
    const supervisor: SidecarSupervisor = new SidecarSupervisor({
      command: { executable: "bento-sidecar", prefixArguments: [] },
      dataDir: "/tmp/bento-test-data",
      randomToken: () => `per-launch-token-${String(++counter).padStart(2, "0")}-abcdefghijklmnopqrstuvwxyz`,
      fetch: async () => jsonResponse({ status: "ready" }),
      delay: async () => undefined,
      log: new RedactingLog(
        (line) => lines.push(line),
        () => supervisor.redactionValues(),
      ),
      spawnProcess: (_executable, arguments_, options) => {
        const child = new FakeChild();
        const command = arguments_[0] ?? "";
        launches.push({ command, args: arguments_.slice(1), child, env: options.env });
        sidecarBehaviour(command, child);
        return child;
      },
    });
    const endpoints: unknown[] = [];
    supervisor.on("api-endpoint", (endpoint) => endpoints.push(endpoint));
    process.env.BENTO_DESKTOP_CLI_TOKEN = "inherited-cli-token-000000000000000000";
    try {
      await supervisor.start();
    } finally {
      delete process.env.BENTO_DESKTOP_CLI_TOKEN;
    }
    const api = launches.find((launch) => launch.command === "api")!;
    const cliToken = api.env.BENTO_DESKTOP_CLI_TOKEN!;
    expect(cliToken.length).toBeGreaterThanOrEqual(32);
    expect(cliToken).not.toBe(api.env.BENTO_DESKTOP_API_TOKEN);
    for (const launch of launches.filter((candidate) => candidate.command !== "api")) {
      expect(launch.env).not.toHaveProperty("BENTO_DESKTOP_CLI_TOKEN");
    }
    expect(api.args.join(" ")).not.toContain(cliToken);
    expect(supervisor.apiEndpoint).toEqual({ port: API_PORT, cliToken });
    expect(endpoints).toEqual([{ port: API_PORT, cliToken }]);
    expect(supervisor.redactionValues()).toContain(cliToken);

    api.child.stdout.write(`diagnostic ${cliToken}\n`);
    await new Promise((resolve) => setImmediate(resolve));
    expect(lines.some((line) => line.includes("diagnostic"))).toBe(true);
    expect(lines.join("\n")).not.toContain(cliToken);

    await supervisor.restart(["api"]);
    const restarted = launches.filter((launch) => launch.command === "api")[1]!;
    const nextToken = restarted.env.BENTO_DESKTOP_CLI_TOKEN!;
    expect(nextToken).not.toBe(cliToken);
    expect(endpoints).toEqual([{ port: API_PORT, cliToken }, null, { port: API_PORT, cliToken: nextToken }]);

    await supervisor.stop();
    expect(supervisor.apiEndpoint).toBeNull();
    expect(endpoints.at(-1)).toBeNull();
  });

  it("withdraws the CLI endpoint as soon as the API crashes", async () => {
    const { launches, supervisor } = setup();
    const endpoints: unknown[] = [];
    supervisor.on("api-endpoint", (endpoint) => endpoints.push(endpoint));
    await supervisor.start();
    launches[0]!.child.exit(1);
    expect(endpoints).toHaveLength(2);
    expect(endpoints[1]).toBeNull();
    expect(supervisor.apiEndpoint).toBeNull();
    await supervisor.stop();
  });
});

describe("rust engine", () => {
  it("starts only the API, which hosts the worker in-process", async () => {
    const { launches, supervisor } = setup("rust");
    await supervisor.start();
    expect(supervisor.engine).toBe("rust");
    expect(launches.map((launch) => launch.command)).toEqual(["api"]);
    expect(launches[0]?.args).toEqual(["--migrate"]);
    expect(supervisor.status).toEqual({ state: "ready", recoveryMode: false });
  });

  it("defaults to the python engine with a separate worker", async () => {
    const { launches, supervisor } = setup();
    await supervisor.start();
    expect(supervisor.engine).toBe("python");
    expect(launches.map((launch) => launch.command)).toEqual(["api", "worker"]);
  });

  it("restarts the API when the worker must restart, and never spawns a worker", async () => {
    const { launches, supervisor } = setup("rust");
    await supervisor.start();
    const originalApi = launches[0]!.child;

    await supervisor.restart(["worker"]);
    expect(originalApi.signals).toEqual(["SIGTERM"]);
    expect(launches.map((launch) => launch.command)).toEqual(["api", "api"]);

    await supervisor.restart(["api", "worker"]);
    expect(launches.map((launch) => launch.command)).toEqual(["api", "api", "api"]);

    await supervisor.restart([]);
    expect(launches).toHaveLength(3);
    expect(supervisor.status.state).toBe("ready");
  });

  it("recovers from an API crash without a worker and stops only the API", async () => {
    const { launches, supervisor } = setup("rust");
    await supervisor.start();
    launches[0]!.child.exit(1);
    await vi.waitFor(() => expect(launches).toHaveLength(2));
    await vi.waitFor(() => expect(supervisor.status.state).toBe("ready"));
    expect(launches.map((launch) => launch.command)).toEqual(["api", "api"]);

    await supervisor.stop();
    expect(launches[1]?.child.signals).toEqual(["SIGTERM"]);
    await Promise.resolve();
    expect(launches).toHaveLength(2);
  });

  it("runs probes through the same binary", async () => {
    const { launches, supervisor } = setup("rust");
    await supervisor.runProbe({ kind: "ffmpeg" });
    expect(launches.map((launch) => launch.command)).toEqual(["probe"]);
  });

  it("resolves the bundled binary when packaged and a local Cargo build in development", () => {
    const engine = "/src/engine";
    const release = path.join(engine, "target", "release", "bento-sidecar");
    const debug = path.join(engine, "target", "debug", "bento-sidecar");
    const only = (...present: string[]) => ({
      engine: "rust" as const,
      engineProjectPath: engine,
      exists: (candidate: string) => present.includes(candidate),
    });

    expect(resolveSidecarCommand("/opt/Bento/resources", true, "/src/api", {}, "linux", only())).toEqual({
      executable: path.join("/opt/Bento/resources", "bento-sidecar", "bento-sidecar"),
      prefixArguments: [],
    });
    expect(resolveSidecarCommand("", false, "/src/api", {}, "linux", only(release, debug))).toEqual({
      executable: release,
      prefixArguments: [],
    });
    expect(resolveSidecarCommand("", false, "/src/api", {}, "linux", only(debug)).executable).toBe(debug);
    // Nothing built yet: the release path, so the spawn error names the binary to build.
    expect(resolveSidecarCommand("", false, "/src/api", {}, "linux", only()).executable).toBe(release);
    expect(resolveSidecarCommand("", false, "/src/api", {}, "win32", only(`${release}.exe`)).executable).toBe(
      `${release}.exe`,
    );
    expect(
      resolveSidecarCommand("", false, "/src/api", { BENTO_SIDECAR_PATH: "/tmp/sidecar" }, "linux", only(release)),
    ).toEqual({ executable: "/tmp/sidecar", prefixArguments: [] });
    // Defaults to apps/engine next to apps/api.
    expect(
      resolveSidecarCommand("", false, "/src/api", {}, "linux", { engine: "rust", exists: () => false }).executable,
    ).toBe(path.join("/src/engine", "target", "release", "bento-sidecar"));
    expect(resolveSidecarCommand("", false, "/src/api", {}, "linux", { engine: "python" }).executable).toBe("uv");
  });
});
