import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "../../api/client";
import type { SpaceList } from "../../api/spaces";
import { addedByText, authorText } from "../../features/spaces/addedBy";
import {
  attentionText,
  disabledSpaces,
  endedSpaces,
  endedText,
  pendingJoins,
  spaceDetail,
  spaceStanding,
} from "../../features/spaces/spaceModel";
import {
  createSpacesStore,
  loadSpaces,
  spacesBootstrapPollMs,
  spacesIdlePollMs,
} from "../../features/spaces/spacesStore";
import { makeJoin, makeSpace, makeSpacesData, personalSpace } from "./fixtures";

const list = (overrides: Partial<SpaceList> = {}): SpaceList => ({
  can_create: true,
  items: [personalSpace, makeSpace()],
  limit: 4,
  ...overrides,
});
const disabled = () =>
  new ApiError("Not Found", 404, { error: { code: "spaces_disabled", details: {}, message: "off" } });

afterEach(() => vi.useRealTimers());

describe("loadSpaces", () => {
  it("joins the list and the pending joins", async () => {
    const data = await loadSpaces({ list: async () => list(), listJoins: async () => ({ items: [makeJoin()] }) });
    expect(data).toMatchObject({ canCreate: true, enabled: true, limit: 4 });
    expect(data.spaces.map((space) => space.id)).toEqual(["personal", "spc_fam"]);
    expect(pendingJoins(data).map((join) => join.id)).toEqual(["join_1"]);
  });

  it("is off when the list says so, without asking for more", async () => {
    const listJoins = vi.fn(async () => ({ items: [] }));
    const data = await loadSpaces({ list: async () => list({ enabled: false, items: [personalSpace] }), listJoins });
    expect(data).toEqual(disabledSpaces);
    expect(listJoins).not.toHaveBeenCalled();
  });

  it("is off when an engine without `enabled` refuses the joins, or has no such routes", async () => {
    const refused = vi.fn(async () => Promise.reject(disabled()));
    await expect(loadSpaces({ list: async () => list(), listJoins: refused })).resolves.toEqual(disabledSpaces);
    await expect(loadSpaces({ list: refused, listJoins: refused })).resolves.toEqual(disabledSpaces);
    await expect(loadSpaces({ list: async () => ({}) as SpaceList, listJoins: refused })).resolves.toEqual(
      disabledSpaces,
    );
  });

  it("asks an engine without `enabled` for the joins once, and again only if it says they are on", async () => {
    const answer = vi.fn(async () => list());
    const listJoins = vi.fn(async (): Promise<{ items: [] }> => Promise.reject(disabled()));
    const probe = { off: false };
    await loadSpaces({ list: answer, listJoins }, probe);
    await expect(loadSpaces({ list: answer, listJoins }, probe)).resolves.toEqual(disabledSpaces);
    expect(listJoins).toHaveBeenCalledTimes(1);

    answer.mockResolvedValue(list({ enabled: true }));
    listJoins.mockResolvedValue({ items: [] });
    await expect(loadSpaces({ list: answer, listJoins }, probe)).resolves.toMatchObject({ enabled: true });
  });

  it("does not take an unreachable engine for spaces being off", async () => {
    const offline = async () => Promise.reject(new TypeError("Failed to fetch"));
    await expect(loadSpaces({ list: offline, listJoins: offline })).rejects.toThrow("Failed to fetch");
  });
});

describe("spaces store", () => {
  it("reads again on the topic `spaces`, and faster while a space downloads", async () => {
    vi.useFakeTimers();
    let changed: () => void = () => undefined;
    const stream = {
      isOpen: () => true,
      subscribe: vi.fn((_topics: readonly string[], onChange: () => void) => {
        changed = onChange;
        return () => undefined;
      }),
    };
    const answer = vi.fn(async () => list());
    const store = createSpacesStore({ list: answer, listJoins: async () => ({ items: [] }) }, stream);
    const stop = store.subscribe(() => undefined);
    await vi.advanceTimersByTimeAsync(0);
    expect(stream.subscribe).toHaveBeenCalledWith(["spaces"], expect.any(Function));
    expect(answer).toHaveBeenCalledTimes(1);

    answer.mockResolvedValue(list({ items: [personalSpace, makeSpace({ bootstrap: { done: 1, total: 9 } })] }));
    changed();
    await vi.advanceTimersByTimeAsync(0);
    expect(answer).toHaveBeenCalledTimes(2);

    answer.mockResolvedValue(list());
    await vi.advanceTimersByTimeAsync(spacesBootstrapPollMs);
    expect(answer).toHaveBeenCalledTimes(3);
    await vi.advanceTimersByTimeAsync(spacesIdlePollMs - 1);
    expect(answer).toHaveBeenCalledTimes(3);
    stop();
  });
});

describe("space model", () => {
  it("says what the URL's space is on this device", () => {
    const data = makeSpacesData({
      spaces: [personalSpace, makeSpace(), makeSpace({ id: "spc_old", state: "removed" })],
    });
    expect(spaceStanding("personal", null, true).kind).toBe("ready");
    expect(spaceStanding("spc_fam", null, false).kind).toBe("loading");
    expect(spaceStanding("spc_fam", null, true).kind).toBe("unreachable");
    expect(spaceStanding("spc_fam", data, false).kind).toBe("ready");
    expect(spaceStanding("spc_old", data, false)).toMatchObject({
      kind: "gone",
      silent: false,
      space: { id: "spc_old" },
    });
    expect(spaceStanding("spc_none", data, false)).toEqual({ kind: "gone", silent: false, space: null });
    expect(spaceStanding("spc_fam", disabledSpaces, false)).toMatchObject({ kind: "gone", silent: true });
  });

  it("describes a space in words", () => {
    expect(spaceDetail(personalSpace)).toBe("Solo tú");
    expect(spaceDetail(makeSpace())).toBe("Miembro · 4 personas");
    expect(spaceDetail(makeSpace({ bootstrap: { done: 0, total: 0 } }))).toBe("Descargando…");
    expect(attentionText(makeSpace({ pending_requests: 1 }))).toBe("1 solicitud pendiente");
    expect(attentionText(makeSpace())).toBeNull();
    expect(endedText(makeSpace({ state: "removed" }))).toBe("Ana te quitó de Familia");
    expect(endedText(makeSpace({ state: "closed" }))).toBe("Ana eliminó Familia");
    expect(endedText(makeSpace({ state: "left" }))).toBe("Saliste de Familia");
    expect(endedText(makeSpace({ role: "owner", state: "closed" }))).toBe("Eliminaste Familia");
  });

  it("only gives notice of the spaces that ended because of somebody else", () => {
    const spaces = [
      makeSpace({ id: "spc_here" }),
      makeSpace({ id: "spc_left", state: "left" }),
      makeSpace({ id: "spc_mine", role: "owner", state: "closed" }),
      makeSpace({ id: "spc_closed", state: "closed" }),
      makeSpace({ id: "spc_removed", state: "removed" }),
    ];
    expect(endedSpaces(makeSpacesData({ spaces })).map((space) => space.id)).toEqual(["spc_closed", "spc_removed"]);
  });

  it("names who added something only when it is known", () => {
    const now = new Date("2026-12-24T12:00:00");
    expect(addedByText({ name: "Carlos", user_id: 9 }, "2026-12-03T12:00:00", now)).toMatch(
      /^Añadido por Carlos · 3 dic/,
    );
    expect(addedByText({ name: "Carlos", user_id: 9 })).toBe("Añadido por Carlos");
    expect(addedByText({ name: null, user_id: 9 }, "2026-12-03T12:00:00", now)).toBeNull();
    expect(addedByText(undefined)).toBeNull();
    // Beside a label that says "Añadido por".
    expect(authorText({ name: "Carlos", user_id: 9 }, "2026-12-03T12:00:00", now)).toMatch(/^Carlos · 3 dic/);
    expect(authorText({ name: "Carlos", user_id: 9 })).toBe("Carlos");
  });
});
