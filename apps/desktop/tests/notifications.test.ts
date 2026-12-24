import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type AttentionItem, parseActivity } from "../src/main/activity";
import { createStrings } from "../src/main/i18n";
import { attentionTarget, DesktopNotifier, type NotificationOptions } from "../src/main/notifications";
import { DesktopStateStore } from "../src/main/preferences";
import type { SharedSpace } from "../src/main/spaces";

const roots: string[] = [];

const FAMILY: SharedSpace = {
  id: "spc_AAAAAAAAAAAAAAAAAAAAAA",
  name: "Familia",
  ownerName: "Ana",
  state: "active",
  open: true,
};

afterEach(async () => {
  await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
});

async function fixture(options: { quiet?: boolean; supported?: boolean; locale?: string } = {}) {
  const root = await mkdtemp(path.join(os.tmpdir(), "bento-notify-"));
  roots.push(root);
  const memory = new DesktopStateStore(path.join(root, "preferences.json"));
  await memory.load();
  const shown: Array<NotificationOptions & { click(): void }> = [];
  const activate = vi.fn();
  const create = vi.fn((notificationOptions: NotificationOptions) => {
    const listeners = new Map<string, () => void>();
    const notification = {
      on: (event: string, listener: () => void) => {
        listeners.set(event, listener);
        return notification;
      },
      show: () => shown.push({ ...notificationOptions, click: () => listeners.get("click")?.() }),
    };
    return notification;
  });
  const notifier = new DesktopNotifier({
    platform: "linux",
    strings: createStrings([options.locale ?? "es-ES"]),
    supported: () => options.supported ?? true,
    create,
    memory,
    activate,
    quiet: () => options.quiet ?? false,
    spaceName: async (id) => (id === FAMILY.id ? "Familia" : null),
    icon: "/res/tray/notification.png",
  });
  return { activate, create, memory, notifier, root, shown };
}

const item = (
  id: string,
  kind: AttentionItem["kind"] = "upload_failed",
  action: AttentionItem["action"] = "retry",
): AttentionItem => ({ id, kind, action });

describe("native notifications", () => {
  it("notifies once per new attention item id, across polls and restarts", async () => {
    const { notifier, shown, root } = await fixture();
    await notifier.attention([item("a1")]);
    await notifier.attention([item("a1")]);
    await notifier.attention([item("a1"), item("r1", "recovery_kit", "save_recovery_kit")]);
    expect(shown.map((entry) => entry.title)).toEqual(["No se pudo subir un archivo", "Guarda tu kit de recuperación"]);
    expect(shown[0]).toMatchObject({ body: "Abre Bento para revisarlo.", icon: "/res/tray/notification.png" });

    const restarted = new DesktopStateStore(path.join(root, "preferences.json"));
    await restarted.load();
    const again = new DesktopNotifier({
      platform: "linux",
      strings: createStrings(["es"]),
      supported: () => true,
      create: vi.fn(),
      memory: restarted,
      activate: vi.fn(),
    });
    await again.attention([item("a1"), item("r1", "recovery_kit")]);
    expect(shown).toHaveLength(2);
  });

  it("routes clicks to the matching renderer target", async () => {
    const { activate, notifier, shown } = await fixture();
    await notifier.attention([
      item("k1", "recovery_kit", "save_recovery_kit"),
      item("s1", "sync_error", "open_settings"),
    ]);
    shown[0]!.click();
    shown[1]!.click();
    expect(activate.mock.calls).toEqual([
      [{ target: "recovery-kit", attentionId: "k1" }],
      [{ target: "settings", attentionId: "s1" }],
    ]);
    expect(attentionTarget({ kind: "inbox_failed", action: "retry" })).toBe("activity");
  });

  it("summarizes bursts and shows flood waits in minutes", async () => {
    const { notifier, shown } = await fixture();
    await notifier.attention([{ id: "f1", kind: "flood_wait", action: "none", retryAfterSeconds: 230 }]);
    expect(shown.at(-1)?.title).toBe("Telegram pidió esperar 4 min");
    await notifier.attention([item("b1"), item("b2"), item("b3")]);
    expect(shown.at(-1)?.title).toBe("Bento tiene 3 avisos para ti");
    expect(shown).toHaveLength(2);
  });

  it("stays quiet while the window is focused but still marks items as seen", async () => {
    const { notifier, shown, memory } = await fixture({ quiet: true });
    await notifier.attention([item("q1")]);
    expect(shown).toHaveLength(0);
    expect(memory.notifiedAttentionIds.has("q1")).toBe(true);
  });

  it("reports Send-to results with plural-aware copy", async () => {
    const { activate, notifier, shown } = await fixture();
    notifier.sendToSummary({ added: 1, failed: 0, rejected: 0 });
    notifier.sendToSummary({ added: 12000, failed: 2, rejected: 1 });
    notifier.sendToSummary({ added: 0, failed: 0, rejected: 2 });
    notifier.sendToSummary({ added: 0, failed: 0, rejected: 0 });
    expect(shown.map((entry) => [entry.title, entry.body])).toEqual([
      ["1 archivo añadido a Bento", ""],
      ["12.000 archivos añadidos a Bento", "3 archivos no se pudieron añadir."],
      ["No se pudieron añadir los archivos", "2 archivos no se pudieron añadir."],
    ]);
    shown[0]!.click();
    expect(activate).toHaveBeenCalledWith({ target: "drive" });
  });

  it("reports backup folders added from the file manager, explaining a single failure", async () => {
    const { activate, notifier, shown } = await fixture();
    notifier.folderBackupSummary({ added: ["/home/ana/Fotos"], failed: [] });
    notifier.folderBackupSummary({ added: [], failed: [{ path: "/home/ana/Fotos/2024", reason: "overlap" }] });
    notifier.folderBackupSummary({
      added: ["/a", "/b"],
      failed: [
        { path: "/c", reason: "duplicate" },
        { path: "/d", reason: "failed" },
      ],
    });
    notifier.folderBackupSummary({ added: [], failed: [] });
    expect(shown.map((entry) => [entry.title, entry.body])).toEqual([
      ["Bento respaldará esta carpeta", "Verás el avance en Actividad."],
      ["No se pudo respaldar la carpeta", "«2024» está dentro de una carpeta que ya respaldas, o la contiene."],
      ["Bento respaldará 2 carpetas", "No se pudieron respaldar 2 carpetas"],
    ]);
    shown[0]!.click();
    expect(activate).toHaveBeenCalledWith({ target: "activity" });
  });

  it("shows the background notice only once", async () => {
    const { notifier, shown } = await fixture({ locale: "en-GB" });
    await notifier.backgroundNotice();
    await notifier.backgroundNotice();
    expect(shown).toHaveLength(1);
    expect(shown[0]).toMatchObject({ title: "Bento keeps running in the background", silent: true });
    shown[0]!.click();
  });

  it("does nothing when the OS does not support notifications", async () => {
    const { create, notifier } = await fixture({ supported: false });
    await notifier.attention([item("n1")]);
    notifier.sendToSummary({ added: 2, failed: 0, rejected: 0 });
    expect(create).not.toHaveBeenCalled();
  });
});

describe("shared space notifications", () => {
  /** The items as the engine lists them, through the parser the host uses. */
  function notices(...attention: Array<Record<string, unknown>>): AttentionItem[] {
    return parseActivity({ summary: "attention", attention })?.attention ?? [];
  }

  it("names the person and the space, and opens the matching page", async () => {
    const { activate, notifier, shown } = await fixture();
    const space_id = FAMILY.id;
    const items = notices(
      {
        id: "space_join_request:inv_1:7",
        kind: "space_join_request",
        action: "open_space_people",
        params: { space_id, invite_id: "inv_1", user_id: 7, name: "Carlos Ruiz" },
      },
      { id: "space_joined:join_1", kind: "space_joined", action: "open_space", params: { space_id, name: "Familia" } },
      {
        id: `space_bulk_trash:${space_id}:7:1766500000`,
        kind: "space_bulk_trash",
        action: "open_space_trash",
        params: { space_id, user_id: 7, name: "Carlos Ruiz", count: 240 },
      },
      {
        id: `space_removed:${space_id}`,
        kind: "space_removed",
        action: "dismiss_space",
        params: { space_id, name: "Familia", by: "Ana" },
      },
      { id: `space_closed:${space_id}`, kind: "space_closed", action: "dismiss_space", params: { space_id } },
    );
    for (const notice of items) await notifier.attention([notice]);
    expect(shown.map((entry) => entry.title)).toEqual([
      "Carlos Ruiz quiere entrar en Familia",
      "Ya estás en Familia",
      "Carlos Ruiz movió 240 elementos a la papelera de Familia",
      "Ana te quitó de Familia",
      "Ya no tienes acceso a un espacio compartido",
    ]);
    for (const entry of shown) entry.click();
    expect(activate.mock.calls.map(([request]) => [request.target, request.spaceId])).toEqual([
      ["space-people", space_id],
      ["space-photos", space_id],
      ["space-trash", space_id],
      ["activity", undefined],
      ["activity", undefined],
    ]);
  });

  it("announces each notice once and cleans names that come from other people", async () => {
    const { notifier, shown } = await fixture({ locale: "en-GB" });
    const items = notices({
      id: "space_join_request:inv_1:7",
      kind: "space_join_request",
      action: "open_space_people",
      params: { space_id: "spc_../../settings", name: "Carlos" },
    });
    expect(items[0]?.space).toBeUndefined();
    expect(attentionTarget(items[0]!)).toBe("activity");
    const hostile = notices({
      id: "space_join_request:inv_2:8",
      kind: "space_join_request",
      action: "open_space_people",
      params: { space_id: FAMILY.id, name: "Car\u202elos\nRuiz" },
    });
    await notifier.attention(hostile);
    await notifier.attention(hostile);
    expect(shown.map((entry) => entry.title)).toEqual(["Car los Ruiz wants to join Familia"]);
  });

  it("posts what others added even with the window focused, once per entry", async () => {
    const { activate, notifier, shown } = await fixture({ quiet: true });
    const news = { id: "added:777:2026-12-23", count: 24, lastAt: "2026-12-23T10:00:00Z", person: "Carlos Ruiz" };
    await expect(notifier.spaceNews(FAMILY, news)).resolves.toBe(true);
    await expect(notifier.spaceNews(FAMILY, { ...news, count: 30 })).resolves.toBe(true);
    expect(shown.map((entry) => entry.title)).toEqual(["Carlos Ruiz añadió 24 fotos a Familia"]);
    shown[0]!.click();
    expect(activate).toHaveBeenCalledWith({ target: "space-photos", spaceId: FAMILY.id });
  });

  it("does not claim news as posted when the OS has no notifications", async () => {
    const { notifier } = await fixture({ supported: false });
    const news = { id: "added:7:2026-12-23", count: 1, lastAt: "2026-12-23T10:00:00Z", person: null };
    await expect(notifier.spaceNews(FAMILY, news)).resolves.toBe(false);
  });

  it("says where Send-to files and backup folders went", async () => {
    const { activate, notifier, shown } = await fixture();
    notifier.sendToSummary({ added: 3, failed: 0, rejected: 0, space: FAMILY });
    notifier.sendToSummary({ added: 0, failed: 2, rejected: 0, space: FAMILY, problem: "space_ended" });
    notifier.folderBackupSummary({ added: ["/a"], failed: [], space: FAMILY, onlyNew: true });
    expect(shown.map((entry) => [entry.title, entry.body])).toEqual([
      ["3 archivos añadidos a Familia", ""],
      ["No se pudieron añadir los archivos", "2 archivos no se pudieron añadir. Familia ya no está disponible."],
      ["Bento respaldará esta carpeta", "Solo las fotos y archivos nuevos. Verás el avance en Actividad."],
    ]);
    shown[0]!.click();
    expect(activate).toHaveBeenCalledWith({ target: "space-drive", spaceId: FAMILY.id });
  });
});
