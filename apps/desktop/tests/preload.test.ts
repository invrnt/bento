import { beforeEach, describe, expect, it, vi } from "vitest";

const electron = vi.hoisted(() => ({
  exposeInMainWorld: vi.fn(),
  getPathForFile: vi.fn(),
  invoke: vi.fn(),
  on: vi.fn(),
  removeListener: vi.fn(),
}));

vi.mock("electron", () => ({
  contextBridge: { exposeInMainWorld: electron.exposeInMainWorld },
  ipcRenderer: {
    invoke: electron.invoke,
    on: electron.on,
    removeListener: electron.removeListener,
  },
  webUtils: { getPathForFile: electron.getPathForFile },
}));

import { readFile } from "node:fs/promises";
import path from "node:path";
import { createBentoBridge, IPC_CHANNELS as PRELOAD_CHANNELS } from "../src/preload/index";
import { IPC_CHANNELS } from "../src/shared/contracts";

describe("preload allowlisted bridge", () => {
  beforeEach(() => vi.clearAllMocks());

  it("exposes only the documented narrow surface", () => {
    const bridge = createBentoBridge(electron);
    expect(Object.keys(bridge).sort()).toEqual([
      "downloads",
      "lifecycle",
      "onDeepLink",
      "onNavigate",
      "openRepository",
      "openTakeout",
      "pathForFile",
      "pickDirectory",
      "pickFile",
      "pickFiles",
      "platform",
      "preferences",
      "savePageAsPdf",
      "settings",
      "updates",
    ]);
    expect(Object.keys(bridge.preferences).sort()).toEqual(["get", "set"]);
    expect(Object.keys(bridge.downloads).sort()).toEqual([
      "cancel",
      "clear",
      "list",
      "onChanged",
      "showInFolder",
      "start",
    ]);
    expect(Object.isFrozen(bridge.downloads)).toBe(true);
    expect(Object.isFrozen(bridge.preferences)).toBe(true);
    expect(Object.keys(bridge.settings).sort()).toEqual(["apply", "onProgress", "probe"]);
    expect(Object.keys(bridge.lifecycle).sort()).toEqual(["onStatus", "status"]);
    expect(Object.keys(bridge.updates).sort()).toEqual(["check", "download", "getState", "install", "onState"]);
    expect(Object.isFrozen(bridge)).toBe(true);
    expect(Object.isFrozen(bridge.settings)).toBe(true);
    expect(Object.isFrozen(bridge.lifecycle)).toBe(true);
    expect(bridge).not.toHaveProperty("ipcRenderer");
    expect(bridge).not.toHaveProperty("fs");
    expect(bridge).not.toHaveProperty("shell");
    expect(bridge).not.toHaveProperty("process");
  });

  it("returns the local path of a dropped file, or an empty string", () => {
    const bridge = createBentoBridge(electron, electron);
    const file = new File(["x"], "Trabajo EVM.pdf");
    electron.getPathForFile.mockReturnValueOnce("C:\\Users\\grisa\\OneDrive\\Trabajo EVM.pdf");
    expect(bridge.pathForFile(file)).toBe("C:\\Users\\grisa\\OneDrive\\Trabajo EVM.pdf");
    electron.getPathForFile.mockImplementationOnce(() => {
      throw new Error("not a file");
    });
    expect(bridge.pathForFile(file)).toBe("");
    expect(createBentoBridge(electron).pathForFile(file)).toBe("");
  });

  it("maps every command to a fixed channel", async () => {
    electron.invoke.mockResolvedValue(undefined);
    const bridge = createBentoBridge(electron);
    const apply = { revision: 1, values: {}, secrets: {} };
    const probe = { kind: "ffmpeg" as const };

    await bridge.platform();
    await bridge.pickDirectory();
    await bridge.pickFile({ title: "Modelo" });
    await bridge.pickFiles({ filters: [{ name: "Zip", extensions: ["zip"] }] });
    await bridge.settings.apply(apply);
    await bridge.settings.probe(probe);
    await bridge.lifecycle.status();
    await bridge.updates.getState();
    await bridge.updates.check();
    await bridge.updates.download();
    await bridge.updates.install();
    await bridge.preferences.get();
    await bridge.preferences.set({ launchAtLogin: true });
    await bridge.savePageAsPdf();
    await bridge.savePageAsPdf({ suggestedName: "Kit.pdf" });
    await bridge.openRepository();
    await bridge.openTakeout();
    const download = { items: [{ assetId: "a1", name: "one.txt" }] };
    await bridge.downloads.start(download);
    await bridge.downloads.list();
    await bridge.downloads.cancel("d-1");
    await bridge.downloads.showInFolder("d-1");
    await bridge.downloads.clear();

    expect(electron.invoke.mock.calls).toEqual([
      [IPC_CHANNELS.platform],
      [IPC_CHANNELS.pickDirectory, {}],
      [IPC_CHANNELS.pickFile, { title: "Modelo" }],
      [IPC_CHANNELS.pickFiles, { filters: [{ name: "Zip", extensions: ["zip"] }] }],
      [IPC_CHANNELS.settingsApply, apply],
      [IPC_CHANNELS.settingsProbe, probe],
      [IPC_CHANNELS.lifecycleStatus],
      [IPC_CHANNELS.updatesState],
      [IPC_CHANNELS.updatesCheck],
      [IPC_CHANNELS.updatesDownload],
      [IPC_CHANNELS.updatesInstall],
      [IPC_CHANNELS.preferencesGet],
      [IPC_CHANNELS.preferencesSet, { launchAtLogin: true }],
      [IPC_CHANNELS.savePageAsPdf, {}],
      [IPC_CHANNELS.savePageAsPdf, { suggestedName: "Kit.pdf" }],
      [IPC_CHANNELS.openRepository],
      [IPC_CHANNELS.openTakeout],
      [IPC_CHANNELS.downloadsStart, download],
      [IPC_CHANNELS.downloadsList],
      [IPC_CHANNELS.downloadsCancel, "d-1"],
      [IPC_CHANNELS.downloadsShowInFolder, "d-1"],
      [IPC_CHANNELS.downloadsClear],
    ]);
  });

  it("subscribes only to fixed event channels and returns exact cleanup", () => {
    const bridge = createBentoBridge(electron);
    const progress = vi.fn();
    const lifecycle = vi.fn();
    const removeProgress = bridge.settings.onProgress(progress);
    const removeLifecycle = bridge.lifecycle.onStatus(lifecycle);
    const update = vi.fn();
    const removeUpdate = bridge.updates.onState(update);

    expect(electron.on).toHaveBeenCalledTimes(3);
    expect(electron.on.mock.calls[0]?.[0]).toBe(IPC_CHANNELS.settingsProgress);
    expect(electron.on.mock.calls[1]?.[0]).toBe(IPC_CHANNELS.lifecycleChanged);
    expect(electron.on.mock.calls[2]?.[0]).toBe(IPC_CHANNELS.updatesChanged);
    const progressGuard = electron.on.mock.calls[0]?.[1] as (_event: unknown, payload: unknown) => void;
    const lifecycleGuard = electron.on.mock.calls[1]?.[1] as (_event: unknown, payload: unknown) => void;
    const updateGuard = electron.on.mock.calls[2]?.[1] as (_event: unknown, payload: unknown) => void;
    progressGuard({}, { phase: "validating", status: "ok" });
    lifecycleGuard({}, { state: "ready", recoveryMode: false });
    updateGuard({}, { status: "available", currentVersion: "0.1.0", installMode: "manual" });
    expect(progress).toHaveBeenCalledWith({ phase: "validating", status: "ok" });
    expect(lifecycle).toHaveBeenCalledWith({ state: "ready", recoveryMode: false });
    expect(update).toHaveBeenCalledWith({ status: "available", currentVersion: "0.1.0", installMode: "manual" });

    removeProgress();
    removeLifecycle();
    removeUpdate();
    expect(electron.removeListener).toHaveBeenCalledWith(IPC_CHANNELS.settingsProgress, progressGuard);
    expect(electron.removeListener).toHaveBeenCalledWith(IPC_CHANNELS.lifecycleChanged, lifecycleGuard);
    expect(electron.removeListener).toHaveBeenCalledWith(IPC_CHANNELS.updatesChanged, updateGuard);
  });

  it("subscribes buffered deep-link and navigation streams once and releases them with the last listener", async () => {
    electron.invoke.mockResolvedValue(undefined);
    const bridge = createBentoBridge(electron);
    const first = vi.fn();
    const second = vi.fn();
    const removeFirst = bridge.onDeepLink(first);
    const removeSecond = bridge.onDeepLink(second);
    expect(electron.invoke.mock.calls).toEqual([[IPC_CHANNELS.deepLinkSubscribe]]);
    const guard = electron.on.mock.calls[0]?.[1] as (_event: unknown, payload: unknown) => void;
    expect(electron.on.mock.calls[0]?.[0]).toBe(IPC_CHANNELS.deepLinkReceived);
    guard({}, { kind: "join", code: "K7Q2-MXR9-T4WA" });
    expect(first).toHaveBeenCalledWith({ kind: "join", code: "K7Q2-MXR9-T4WA" });

    removeFirst();
    removeFirst();
    expect(electron.invoke).toHaveBeenCalledTimes(1);
    removeSecond();
    expect(electron.invoke.mock.calls.at(-1)).toEqual([IPC_CHANNELS.deepLinkUnsubscribe]);
    expect(electron.removeListener).toHaveBeenCalledWith(IPC_CHANNELS.deepLinkReceived, guard);

    const navigate = vi.fn();
    const removeNavigate = bridge.onNavigate(navigate);
    expect(electron.invoke.mock.calls.at(-1)).toEqual([IPC_CHANNELS.navigateSubscribe]);
    expect(electron.on.mock.calls.at(-1)?.[0]).toBe(IPC_CHANNELS.navigateRequested);
    removeNavigate();
    expect(electron.invoke.mock.calls.at(-1)).toEqual([IPC_CHANNELS.navigateUnsubscribe]);
  });

  it("survives a rejected subscription without throwing into the renderer", async () => {
    electron.invoke.mockRejectedValue(new Error("Untrusted IPC sender"));
    const bridge = createBentoBridge(electron);
    expect(() => bridge.onDeepLink(vi.fn())()).not.toThrow();
    await Promise.resolve();
  });

  it("stays loadable in a sandboxed renderer: only electron is required at runtime", async () => {
    const source = await readFile(path.resolve(import.meta.dirname, "../src/preload/index.ts"), "utf8");
    const runtimeImports = [...source.matchAll(/^import\s+(?!type\b)[^;]*?from\s+"([^"]+)"/gmu)].map(
      (match) => match[1],
    );
    expect(runtimeImports).toEqual(["electron"]);
    expect(source).not.toMatch(/require\(/u);
    expect(PRELOAD_CHANNELS).toEqual(IPC_CHANNELS);
  });
});
