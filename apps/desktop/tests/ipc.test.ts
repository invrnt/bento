import path from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";

const electron = vi.hoisted(() => ({
  showOpenDialog: vi.fn(),
}));

vi.mock("electron", () => ({
  dialog: { showOpenDialog: electron.showOpenDialog },
  BrowserWindow: class {},
}));

import { IPC_CHANNELS, registerIpcHandlers } from "../src/main/ipc";
import { GOOGLE_TAKEOUT_URL, MAX_PICKED_FILES } from "../src/shared/contracts";

type Handler = (event: unknown, payload?: unknown) => Promise<unknown>;

function setup() {
  const handlers = new Map<string, Handler>();
  const ipcMain = {
    handle: vi.fn((channel: string, handler: Handler) => handlers.set(channel, handler)),
    removeHandler: vi.fn((channel: string) => handlers.delete(channel)),
  };
  const send = vi.fn();
  const mainFrame = { processId: 4, routingId: 1, parent: null };
  const webContents = { send, mainFrame, isDestroyed: () => false };
  const window = { webContents, isDestroyed: () => false };
  const dependencies = {
    ipcMain: ipcMain as never,
    window: () => window as never,
    platform: vi.fn(async () => ({ desktop: true as const }) as never),
    lifecycleStatus: vi.fn(() => ({ state: "ready" as const, recoveryMode: false })),
    applySettings: vi.fn(async () => ({ ok: true, revision: 2 })),
    runProbe: vi.fn(async () => ({ status: "ok" as const })),
    updates: {
      state: { status: "idle" as const, installMode: "manual" as const, currentVersion: "0.1.0" },
      check: vi.fn(async () => ({
        status: "not-available" as const,
        installMode: "manual" as const,
        currentVersion: "0.1.0",
      })),
      download: vi.fn(async () => ({
        status: "downloaded" as const,
        installMode: "manual" as const,
        currentVersion: "0.1.0",
      })),
      install: vi.fn(async () => ({ action: "manual" as const })),
    },
    preferences: {
      get: vi.fn(() => ({ keepRunningInBackground: true, launchAtLogin: false, autoDownloadUpdates: true })),
      set: vi.fn(async (patch: Record<string, boolean>) => ({
        keepRunningInBackground: true,
        launchAtLogin: false,
        autoDownloadUpdates: true,
        ...patch,
      })),
    },
    deepLinks: { subscribe: vi.fn(), unsubscribe: vi.fn() },
    navigation: { subscribe: vi.fn(), unsubscribe: vi.fn() },
    savePageAsPdf: vi.fn(async () => ({ saved: true, fileName: "kit.pdf" })),
    openRepository: vi.fn(async () => undefined),
    openTakeout: vi.fn(async () => undefined),
    downloads: {
      start: vi.fn(async () => ({ canceled: false, started: 1 })),
      entries: [],
      cancel: vi.fn(),
      showInFolder: vi.fn(),
      clear: vi.fn(),
    },
  };
  const dispose = registerIpcHandlers(dependencies);
  const trustedEvent = {
    senderFrame: { url: "bento://app/settings", ...mainFrame },
    sender: webContents,
  };
  Object.assign(webContents, { getURL: () => "bento://app/settings" });
  return { dependencies, dispose, handlers, ipcMain, send, trustedEvent, webContents };
}

describe("main IPC handlers", () => {
  beforeEach(() => vi.clearAllMocks());

  it("registers and removes only the allowlisted command channels", () => {
    const { dispose, handlers, ipcMain } = setup();
    expect([...handlers.keys()].sort()).toEqual(
      [
        IPC_CHANNELS.platform,
        IPC_CHANNELS.lifecycleStatus,
        IPC_CHANNELS.pickDirectory,
        IPC_CHANNELS.pickFile,
        IPC_CHANNELS.pickFiles,
        IPC_CHANNELS.settingsApply,
        IPC_CHANNELS.settingsProbe,
        IPC_CHANNELS.updatesState,
        IPC_CHANNELS.updatesCheck,
        IPC_CHANNELS.updatesDownload,
        IPC_CHANNELS.updatesInstall,
        IPC_CHANNELS.preferencesGet,
        IPC_CHANNELS.preferencesSet,
        IPC_CHANNELS.deepLinkSubscribe,
        IPC_CHANNELS.deepLinkUnsubscribe,
        IPC_CHANNELS.navigateSubscribe,
        IPC_CHANNELS.navigateUnsubscribe,
        IPC_CHANNELS.savePageAsPdf,
        IPC_CHANNELS.openRepository,
        IPC_CHANNELS.openTakeout,
        IPC_CHANNELS.downloadsStart,
        IPC_CHANNELS.downloadsList,
        IPC_CHANNELS.downloadsCancel,
        IPC_CHANNELS.downloadsShowInFolder,
        IPC_CHANNELS.downloadsClear,
      ].sort(),
    );
    dispose();
    expect(ipcMain.removeHandler).toHaveBeenCalledTimes(25);
    expect(handlers.size).toBe(0);
  });

  it.each([
    "https://attacker.example",
    "bento://evil/settings",
    "file:///tmp/index.html",
    "javascript:alert(1)",
    "not a url",
  ])("rejects an untrusted sender before invoking dependencies: %s", async (url) => {
    const { dependencies, handlers } = setup();
    const handler = handlers.get(IPC_CHANNELS.platform)!;
    await expect(handler({ senderFrame: { url }, sender: { getURL: () => url } })).rejects.toThrow();
    expect(dependencies.platform).not.toHaveBeenCalled();
  });

  it("validates settings before application and sends progress on a fixed outbound channel", async () => {
    const { dependencies, handlers, send, trustedEvent } = setup();
    const handler = handlers.get(IPC_CHANNELS.settingsApply)!;
    const payload = { revision: 1, values: { ocr_enabled: false }, secrets: {} };
    await expect(handler(trustedEvent, payload)).resolves.toEqual({ ok: true, revision: 2 });
    const progress = dependencies.applySettings.mock.calls[0]?.[1];
    progress?.({ phase: "validating", status: "started" });
    expect(send).toHaveBeenCalledWith(IPC_CHANNELS.settingsProgress, {
      phase: "validating",
      status: "started",
    });

    await expect(handler(trustedEvent, { ...payload, arbitraryCommand: "open-shell" })).rejects.toThrow(TypeError);
    expect(dependencies.applySettings).toHaveBeenCalledTimes(1);
  });

  it("uses native pickers with fixed capabilities and rejects an unsafe returned path", async () => {
    const { handlers, trustedEvent } = setup();
    const safePath = path.join(path.parse(process.cwd()).root, "tmp", "bento-data");
    electron.showOpenDialog.mockResolvedValueOnce({ canceled: false, filePaths: [safePath] });
    await expect(handlers.get(IPC_CHANNELS.pickDirectory)!(trustedEvent, { title: "Datos" })).resolves.toEqual({
      canceled: false,
      path: safePath,
    });
    expect(electron.showOpenDialog).toHaveBeenCalledWith(expect.anything(), {
      title: "Datos",
      properties: ["openDirectory", "createDirectory", "promptToCreate"],
    });

    electron.showOpenDialog.mockResolvedValueOnce({ canceled: false, filePaths: [path.parse(process.cwd()).root] });
    await expect(handlers.get(IPC_CHANNELS.pickFile)!(trustedEvent, {})).rejects.toThrow(/root/i);
  });

  it("picks several zip files at once and validates every returned path", async () => {
    const { handlers, trustedEvent } = setup();
    const handler = handlers.get(IPC_CHANNELS.pickFiles)!;
    const root = path.parse(process.cwd()).root;
    const first = path.join(root, "tmp", "takeout-001.zip");
    const second = path.join(root, "tmp", "takeout-002.zip");
    const filters = [{ name: "Zip", extensions: ["zip"] }];
    electron.showOpenDialog.mockResolvedValueOnce({ canceled: false, filePaths: [first, second] });
    await expect(handler(trustedEvent, { title: "Takeout", filters })).resolves.toEqual({
      canceled: false,
      paths: [first, second],
    });
    expect(electron.showOpenDialog).toHaveBeenCalledWith(expect.anything(), {
      title: "Takeout",
      filters,
      properties: ["openFile", "multiSelections"],
    });

    electron.showOpenDialog.mockResolvedValueOnce({ canceled: true, filePaths: [] });
    await expect(handler(trustedEvent, {})).resolves.toEqual({ canceled: true });
    electron.showOpenDialog.mockResolvedValueOnce({ canceled: false, filePaths: [] });
    await expect(handler(trustedEvent, {})).resolves.toEqual({ canceled: true });

    electron.showOpenDialog.mockResolvedValueOnce({ canceled: false, filePaths: [first, root] });
    await expect(handler(trustedEvent, {})).rejects.toThrow(/root/i);
    electron.showOpenDialog.mockResolvedValueOnce({ canceled: false, filePaths: [first, "relative/takeout.zip"] });
    await expect(handler(trustedEvent, {})).rejects.toThrow(TypeError);
    // More than the engine takes: nothing is returned, and the renderer learns the limit to say so.
    electron.showOpenDialog.mockResolvedValueOnce({
      canceled: false,
      filePaths: Array(MAX_PICKED_FILES + 1).fill(first),
    });
    await expect(handler(trustedEvent, {})).resolves.toEqual({ canceled: true, maxFiles: 200 });
    electron.showOpenDialog.mockResolvedValueOnce({ canceled: false, filePaths: Array(MAX_PICKED_FILES).fill(first) });
    await expect(handler(trustedEvent, {})).resolves.toMatchObject({ canceled: false });
  });

  it("rejects hostile multi-file picker payloads and untrusted senders before opening a dialog", async () => {
    const { handlers, trustedEvent } = setup();
    const handler = handlers.get(IPC_CHANNELS.pickFiles)!;
    await expect(handler(trustedEvent, { properties: ["openDirectory"] })).rejects.toThrow(TypeError);
    await expect(handler(trustedEvent, { filters: [{ name: "Any", extensions: ["*"] }] })).rejects.toThrow(TypeError);
    const url = "https://attacker.example";
    await expect(handler({ senderFrame: { url }, sender: { getURL: () => url } }, {})).rejects.toThrow();
    expect(electron.showOpenDialog).not.toHaveBeenCalled();
  });

  it("never forwards hostile probes", async () => {
    const { dependencies, handlers, trustedEvent } = setup();
    const handler = handlers.get(IPC_CHANNELS.settingsProbe)!;
    await expect(handler(trustedEvent, { kind: "ffmpeg" })).resolves.toEqual({ status: "ok" });
    await expect(handler(trustedEvent, { kind: "shell", command: "whoami" })).rejects.toThrow(TypeError);
    await expect(handler(trustedEvent, { kind: "telegram", secrets: { token: "new-secret" } })).rejects.toThrow(
      TypeError,
    );
    expect(dependencies.runProbe).toHaveBeenCalledTimes(1);
  });

  it("validates update senders and rejects command-like payloads", async () => {
    const { dependencies, handlers, trustedEvent } = setup();
    const check = handlers.get(IPC_CHANNELS.updatesCheck)!;
    await expect(check(trustedEvent)).resolves.toMatchObject({ status: "not-available" });
    await expect(check(trustedEvent, { url: "https://attacker.example", command: "download" })).rejects.toThrow(
      TypeError,
    );
    await expect(
      check({ senderFrame: { url: "https://attacker.example" }, sender: { getURL: () => "https://attacker.example" } }),
    ).rejects.toThrow(/Untrusted/u);
    expect(dependencies.updates.check).toHaveBeenCalledTimes(1);
  });

  it("validates preference patches before applying them", async () => {
    const { dependencies, handlers, trustedEvent } = setup();
    await expect(handlers.get(IPC_CHANNELS.preferencesGet)!(trustedEvent)).resolves.toMatchObject({
      launchAtLogin: false,
    });
    await expect(handlers.get(IPC_CHANNELS.preferencesGet)!(trustedEvent, { launchAtLogin: true })).rejects.toThrow(
      TypeError,
    );
    await expect(
      handlers.get(IPC_CHANNELS.preferencesSet)!(trustedEvent, { launchAtLogin: true }),
    ).resolves.toMatchObject({ launchAtLogin: true });
    await expect(handlers.get(IPC_CHANNELS.preferencesSet)!(trustedEvent, { launchAtLogin: "true" })).rejects.toThrow(
      TypeError,
    );
    await expect(handlers.get(IPC_CHANNELS.preferencesSet)!(trustedEvent, { dataDir: "/" })).rejects.toThrow(TypeError);
    expect(dependencies.preferences.set).toHaveBeenCalledTimes(1);
    expect(dependencies.preferences.set).toHaveBeenCalledWith({ launchAtLogin: true });
  });

  it("subscribes buffered streams only for the main window's top-level frame", async () => {
    const { dependencies, handlers, trustedEvent, webContents } = setup();
    await handlers.get(IPC_CHANNELS.deepLinkSubscribe)!(trustedEvent);
    await handlers.get(IPC_CHANNELS.navigateSubscribe)!(trustedEvent);
    await handlers.get(IPC_CHANNELS.deepLinkUnsubscribe)!(trustedEvent);
    expect(dependencies.deepLinks.subscribe).toHaveBeenCalledWith(webContents);
    expect(dependencies.navigation.subscribe).toHaveBeenCalledWith(webContents);
    expect(dependencies.deepLinks.unsubscribe).toHaveBeenCalledWith(webContents);

    const subframe = { ...trustedEvent, senderFrame: { ...trustedEvent.senderFrame, routingId: 9, parent: {} } };
    await expect(handlers.get(IPC_CHANNELS.deepLinkSubscribe)!(subframe)).rejects.toThrow(/main window/u);
    const otherContents = { ...webContents };
    await expect(
      handlers.get(IPC_CHANNELS.navigateSubscribe)!({ ...trustedEvent, sender: otherContents }),
    ).rejects.toThrow(/main window/u);
    await expect(handlers.get(IPC_CHANNELS.deepLinkSubscribe)!(trustedEvent, { replay: true })).rejects.toThrow(
      TypeError,
    );
    expect(dependencies.deepLinks.subscribe).toHaveBeenCalledTimes(1);
    expect(dependencies.navigation.subscribe).toHaveBeenCalledTimes(1);
  });

  it("validates PDF requests and never forwards HTML or paths", async () => {
    const { dependencies, handlers, trustedEvent } = setup();
    const save = handlers.get(IPC_CHANNELS.savePageAsPdf)!;
    await expect(save(trustedEvent, { suggestedName: "Kit.pdf" })).resolves.toEqual({
      saved: true,
      fileName: "kit.pdf",
    });
    await expect(save(trustedEvent, { html: "<p>x</p>" })).rejects.toThrow(TypeError);
    await expect(save(trustedEvent, { suggestedName: "../../x.pdf" })).rejects.toThrow(TypeError);
    await expect(
      save(
        { senderFrame: { url: "https://attacker.example" }, sender: { getURL: () => "https://attacker.example" } },
        {},
      ),
    ).rejects.toThrow(/Untrusted/u);
    expect(dependencies.savePageAsPdf).toHaveBeenCalledTimes(1);
    expect(dependencies.savePageAsPdf.mock.calls[0]?.[1]).toEqual({ suggestedName: "Kit.pdf" });
  });

  it("opens only the fixed repository and accepts no URL from the renderer", async () => {
    const { dependencies, handlers, trustedEvent } = setup();
    const open = handlers.get(IPC_CHANNELS.openRepository)!;
    await expect(open(trustedEvent, "https://attacker.example")).rejects.toThrow();
    expect(dependencies.openRepository).not.toHaveBeenCalled();
    await open(trustedEvent);
    expect(dependencies.openRepository).toHaveBeenCalledTimes(1);
  });

  it("opens only Google Takeout and accepts no URL from the renderer", async () => {
    const { dependencies, handlers, trustedEvent } = setup();
    const open = handlers.get(IPC_CHANNELS.openTakeout)!;
    await expect(open(trustedEvent, "https://attacker.example")).rejects.toThrow();
    expect(dependencies.openTakeout).not.toHaveBeenCalled();
    const url = "https://attacker.example";
    await expect(open({ senderFrame: { url }, sender: { getURL: () => url } })).rejects.toThrow(/Untrusted/u);
    expect(dependencies.openTakeout).not.toHaveBeenCalled();
    await open(trustedEvent);
    expect(dependencies.openTakeout).toHaveBeenCalledTimes(1);
    expect(GOOGLE_TAKEOUT_URL).toBe("https://takeout.google.com");
  });

  it("starts downloads by asset id only and validates every field", async () => {
    const { dependencies, handlers, trustedEvent } = setup();
    const start = handlers.get(IPC_CHANNELS.downloadsStart)!;
    const items = [{ assetId: "asset_1", name: "Factura.pdf", sizeBytes: 42 }];
    await expect(start(trustedEvent, { items })).resolves.toEqual({ canceled: false, started: 1 });
    expect(dependencies.downloads.start).toHaveBeenCalledWith({ items });

    for (const payload of [
      { items: [] },
      { items: [{ assetId: "../etc", name: "x" }] },
      { items: [{ assetId: "a1", name: "" }] },
      { items: [{ assetId: "a1", name: "x", sizeBytes: -1 }] },
      { items: [{ assetId: "a1", name: "x", url: "https://attacker.example" }] },
      { items: [{ assetId: "a1", name: "x" }], path: "/tmp" },
    ]) {
      await expect(start(trustedEvent, payload)).rejects.toThrow();
    }
    expect(dependencies.downloads.start).toHaveBeenCalledTimes(1);

    const cancel = handlers.get(IPC_CHANNELS.downloadsCancel)!;
    await expect(cancel(trustedEvent, "../x")).rejects.toThrow();
    await cancel(trustedEvent, "abc-1");
    expect(dependencies.downloads.cancel).toHaveBeenCalledWith("abc-1");
  });
});
