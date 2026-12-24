import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createStrings } from "../src/main/i18n";
import { DesktopStateStore } from "../src/main/preferences";
import { type NativeQuestion, SpaceDestinationPicker } from "../src/main/space-destination";
import { parseDueNews, SpaceNewsMonitor } from "../src/main/space-news";
import { displayName, parseSharedSpaces, type SharedSpace, SpacesClient } from "../src/main/spaces";

const FAMILY_ID = "spc_AAAAAAAAAAAAAAAAAAAAAA";
const TRIP_ID = "spc_BBBBBBBBBBBBBBBBBBBBBB";

function space(id: string, name: string | null, changes: Partial<SharedSpace> = {}): SharedSpace {
  return { id, name, ownerName: "Ana", state: "active", open: true, ...changes };
}

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });
}

const roots: string[] = [];

afterEach(async () => {
  await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
});

describe("shared spaces of the engine", () => {
  it("keeps the shared ones and tells which take files", () => {
    const shared = { kind: "shared", name: "Familia", owner: { user_id: 1, name: "Ana" } };
    expect(
      parseSharedSpaces({
        items: [
          { id: "personal", kind: "personal", name: null, state: "active" },
          { ...shared, id: FAMILY_ID, state: "active" },
          { ...shared, id: TRIP_ID, state: "removed" },
          { ...shared, id: "spc_../x", state: "active" },
          { ...shared, id: TRIP_ID, state: "active", leaving: true },
        ],
      })?.map(({ id, state, open }) => [id, state, open]),
    ).toEqual([
      [FAMILY_ID, "active", true],
      [TRIP_ID, "removed", false],
      [TRIP_ID, "active", false],
    ]);
    expect(parseSharedSpaces({ detail: "x" })).toBeNull();
  });

  it("cleans and bounds names", () => {
    expect(displayName("  Fami\u202elia\r\n ")).toBe("Fami lia");
    expect(displayName("👨‍👩‍👧 Casa")).toBe("👨‍👩‍👧 Casa");
    expect([...(displayName("x".repeat(300)) ?? "")]).toHaveLength(80);
    expect(displayName("\u200b")).toBeNull();
    expect(displayName(7)).toBeNull();
  });

  it("tells a feature that is off from an engine that cannot be reached", async () => {
    const answer = vi.fn(async () => json({ error: { code: "spaces_disabled" } }, 404));
    const client = new SpacesClient({ apiFetch: answer });
    await expect(client.enabled()).resolves.toBe(false);
    await expect(client.list()).resolves.toEqual([]);
    answer.mockImplementation(async () => json({}, 500));
    await expect(client.enabled()).resolves.toBe(true);
    await expect(client.list()).resolves.toBeNull();
    answer.mockRejectedValue(new Error("connection refused"));
    await expect(client.enabled()).rejects.toThrow();
    await expect(client.list()).resolves.toBeNull();
  });
});

describe("destination of the host's hand-offs", () => {
  async function fixture(options: {
    spaces: SharedSpace[] | null;
    answers?: number[];
    remembered?: string;
    enabled?: boolean;
  }) {
    const root = await mkdtemp(path.join(os.tmpdir(), "bento-destination-"));
    roots.push(root);
    const file = path.join(root, "preferences.json");
    const memory = new DesktopStateStore(file);
    await memory.load();
    if (options.remembered) await memory.rememberSendToSpace(options.remembered);
    const answers = [...(options.answers ?? [])];
    const questions: NativeQuestion[] = [];
    const picker = new SpaceDestinationPicker({
      spaces: { list: async () => options.spaces, enabled: async () => options.enabled ?? true },
      strings: createStrings(["es"]),
      memory,
      ask: async (question) => {
        questions.push(question);
        return answers.shift() ?? question.cancelId;
      },
    });
    return { file, memory, picker, questions };
  }

  it("asks nothing without shared spaces", async () => {
    const { picker, questions } = await fixture({ spaces: [] });
    await expect(picker.sendTo(2)).resolves.toEqual({ space: null });
    expect(questions).toEqual([]);
  });

  it("starts at the personal space and remembers the last choice across launches", async () => {
    const family = space(FAMILY_ID, "Familia");
    const { file, memory, picker, questions } = await fixture({ spaces: [family], answers: [1, 1, 0] });
    await expect(picker.sendTo(3)).resolves.toEqual({ space: family });
    expect(questions[0]).toMatchObject({
      message: "¿Guardar 3 archivos en Bento?",
      detail: "Guardar en: Mi espacio",
      buttons: ["Guardar", "Cambiar destino…", "Cancelar"],
    });
    expect(questions[1]).toMatchObject({ buttons: ["Mi espacio", "Familia", "Cancelar"], defaultId: 0, cancelId: 2 });
    expect(memory.sendToSpaceId).toBe(FAMILY_ID);

    await expect(picker.sendTo(1)).resolves.toEqual({ space: family });
    expect(questions[2]?.detail).toBe("Guardar en: Familia\nLos verán todas las personas de Familia.");

    const reloaded = new DesktopStateStore(file);
    await reloaded.load();
    expect(reloaded.sendToSpaceId).toBe(FAMILY_ID);
  });

  it("keeps the last choice when the person cancels", async () => {
    const { memory, picker } = await fixture({ spaces: [space(FAMILY_ID, "Familia")], remembered: FAMILY_ID });
    await expect(picker.sendTo(1)).resolves.toBeNull();
    expect(memory.sendToSpaceId).toBe(FAMILY_ID);
  });

  it("asks with nothing preselected when the remembered space ended", async () => {
    const trip = space(TRIP_ID, "Viaje");
    const { picker, questions } = await fixture({ spaces: [trip], remembered: FAMILY_ID });
    await expect(picker.sendTo(1)).resolves.toBeNull();
    expect(questions).toHaveLength(1);
    expect(questions[0]).toMatchObject({ buttons: ["Mi espacio", "Viaje", "Cancelar"], defaultId: 2, cancelId: 2 });
    expect(questions[0]?.message).toContain("ya no está");
  });

  it("asks even when no shared space is left, but not when the feature was turned off", async () => {
    const ended = await fixture({ spaces: [], remembered: FAMILY_ID, answers: [0] });
    await expect(ended.picker.sendTo(1)).resolves.toEqual({ space: null });
    expect(ended.questions).toHaveLength(1);
    expect(ended.memory.sendToSpaceId).toBeNull();

    const off = await fixture({ spaces: [], remembered: FAMILY_ID, enabled: false });
    await expect(off.picker.sendTo(1)).resolves.toEqual({ space: null });
    expect(off.questions).toEqual([]);
  });

  it("does not send files meant for a shared space elsewhere when the spaces cannot be read", async () => {
    const { picker } = await fixture({ spaces: null, remembered: FAMILY_ID });
    await expect(picker.sendTo(1)).rejects.toThrow("spaces_unavailable");
    const personal = await fixture({ spaces: null });
    await expect(personal.picker.sendTo(1)).resolves.toEqual({ space: null });
  });

  it("tells apart spaces with the same name and escapes access keys", async () => {
    const { picker, questions } = await fixture({
      spaces: [
        space(FAMILY_ID, "Ana & Luis"),
        space(TRIP_ID, "ana & luis", { ownerName: "Luis" }),
        space("spc_CCCCCCCCCCCCCCCCCCCCCC", "Mi espacio", { ownerName: null }),
      ],
      answers: [1],
    });
    await picker.sendTo(1);
    expect(questions[1]?.buttons).toEqual([
      "Mi espacio",
      "Ana && Luis · Ana",
      "ana && luis · Luis",
      "Mi espacio · Espacio compartido",
      "Cancelar",
    ]);
  });

  it("asks about backup folders as before when there are no shared spaces", async () => {
    const { picker, questions } = await fixture({ spaces: [], answers: [0] });
    await expect(picker.backup(["/home/ana/Fotos"])).resolves.toEqual({ space: null });
    expect(questions[0]?.buttons).toEqual(["Respaldar", "Cancelar"]);
    expect(questions[0]?.detail).toContain("/home/ana/Fotos");
  });

  it("starts every backup at the personal space and confirms who will see it", async () => {
    const family = space(FAMILY_ID, "Familia");
    const { picker, questions } = await fixture({ spaces: [family], remembered: FAMILY_ID, answers: [1, 1, 0] });
    await expect(picker.backup(["/home/ana/Fotos"])).resolves.toEqual({ space: family });
    expect(questions[0]?.detail).toContain("Guardar en: Mi espacio");
    expect(questions[2]?.detail).toContain("Los verán todas las personas de Familia.");
    expect(questions[2]?.detail).toContain("Lo que la carpeta ya tiene no se envía.");
  });
});

describe("news of the shared spaces", () => {
  const entry = {
    id: "added:777:2026-12-23",
    user: { user_id: 777, name: "Carlos Ruiz" },
    kind: "added",
    count: 24,
    day: "2026-12-23",
    last_at: "2026-12-23T10:00:00.123456Z",
    sample_asset_ids: ["asset_1"],
    seen: false,
    notify: true,
  };

  function fixture(options: { enabled?: boolean; ackStatus?: number } = {}) {
    let stream: ReadableStreamDefaultController<Uint8Array> | null = null;
    let items: unknown[] = [entry, { ...entry, id: "added:8:2026-12-23", notify: false }];
    const apiFetch = vi.fn(async (pathname: string, _init?: RequestInit): Promise<Response> => {
      if (pathname.startsWith("/api/events"))
        return new Response(
          new ReadableStream<Uint8Array>({
            start: (controller) => {
              stream = controller;
            },
          }),
        );
      if (pathname.endsWith("/ack")) {
        if ((options.ackStatus ?? 200) === 200) items = [];
        return json({ items }, options.ackStatus ?? 200);
      }
      return json({ items });
    });
    const list = vi.fn(async () => [
      space(FAMILY_ID, "Familia"),
      space(TRIP_ID, "Viaje", { state: "removed", open: false }),
    ]);
    const announce = vi.fn(async () => true);
    const timers = new Set<() => void>();
    const write = vi.fn();
    const monitor = new SpaceNewsMonitor({
      client: { apiFetch },
      spaces: { list, enabled: async () => options.enabled ?? true },
      announce,
      log: { write } as never,
      schedule: (callback) => {
        timers.add(callback);
        return () => timers.delete(callback);
      },
    });
    const emit = (event: string, topics: string[]): void =>
      stream?.enqueue(new TextEncoder().encode(`event: ${event}\ndata: ${JSON.stringify({ topics })}\n\n`));
    const fire = async (): Promise<void> => {
      await vi.waitFor(() => expect(timers.size).toBe(1));
      for (const timer of [...timers]) {
        timers.delete(timer);
        timer();
      }
    };
    const requests = (): string[] => apiFetch.mock.calls.map(([pathname]) => pathname);
    return { announce, apiFetch, emit, fire, list, monitor, requests, streaming: () => stream !== null, timers, write };
  }

  it("asks nothing more while shared spaces are off", async () => {
    const { apiFetch, list, monitor, timers } = fixture({ enabled: false });
    monitor.start();
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(apiFetch).not.toHaveBeenCalled();
    expect(list).not.toHaveBeenCalled();
    expect(timers.size).toBe(0);
    monitor.stop();
  });

  it("posts what the engine marked in active spaces and acknowledges it as it came", async () => {
    const { announce, apiFetch, emit, fire, monitor, requests, streaming } = fixture();
    monitor.start();
    await vi.waitFor(() => expect(streaming()).toBe(true));
    emit("ready", ["library", "spaces"]);
    await fire();
    await vi.waitFor(() => expect(requests()).toContain(`/api/spaces/${FAMILY_ID}/events/ack`));
    expect(announce).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({ id: FAMILY_ID }),
      expect.objectContaining({ person: "Carlos Ruiz", count: 24 }),
    );
    const ack = apiFetch.mock.calls.find(([pathname]) => pathname.endsWith("/ack"));
    expect(JSON.parse(String(ack?.[1]?.body))).toEqual({
      mark: "notified",
      items: [{ id: entry.id, count: 24, last_at: entry.last_at }],
    });
    expect(requests().some((pathname) => pathname.includes(TRIP_ID))).toBe(false);

    // The ack fires `spaces`: nothing is due any more, so the exchange ends there.
    emit("change", ["spaces"]);
    await fire();
    await vi.waitFor(() => expect(requests().filter((pathname) => pathname.includes("/events?limit"))).toHaveLength(2));
    expect(announce).toHaveBeenCalledTimes(1);
    monitor.stop();
  });

  it("does not acknowledge what could not be posted", async () => {
    const { announce, emit, fire, monitor, requests, streaming } = fixture();
    announce.mockResolvedValue(false);
    monitor.start();
    await vi.waitFor(() => expect(streaming()).toBe(true));
    emit("ready", []);
    await fire();
    await vi.waitFor(() => expect(announce).toHaveBeenCalled());
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(requests().some((pathname) => pathname.endsWith("/ack"))).toBe(false);
    monitor.stop();
  });

  it("ignores the personal library while no shared space is active", async () => {
    const { emit, fire, list, monitor, streaming, timers } = fixture();
    list.mockResolvedValue([]);
    monitor.start();
    await vi.waitFor(() => expect(streaming()).toBe(true));
    emit("ready", []);
    await fire();
    await vi.waitFor(() => expect(list).toHaveBeenCalledTimes(1));
    await new Promise((resolve) => setTimeout(resolve, 10));
    emit("change", ["library"]);
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(timers.size).toBe(0);
    monitor.stop();
  });

  it("never writes names to the log", async () => {
    const { emit, fire, monitor, streaming, write } = fixture({ ackStatus: 500 });
    monitor.start();
    await vi.waitFor(() => expect(streaming()).toBe(true));
    emit("ready", []);
    await fire();
    await vi.waitFor(() => expect(write).toHaveBeenCalled());
    expect(JSON.stringify(write.mock.calls)).not.toMatch(/Carlos|Familia/u);
    monitor.stop();
  });

  it("follows the engine's decision and skips malformed entries", () => {
    expect(
      parseDueNews({
        items: [
          entry,
          { ...entry, notify: "true" },
          { ...entry, kind: "trashed" },
          { ...entry, id: "../x" },
          { ...entry, count: 0 },
          null,
        ],
      }),
    ).toEqual([{ id: entry.id, count: 24, lastAt: entry.last_at, person: "Carlos Ruiz" }]);
    expect(parseDueNews(null)).toEqual([]);
  });
});
