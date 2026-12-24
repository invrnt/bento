import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "../../api/client";
import type { SpaceTransfer } from "../../api/spaces";
import { canUndo } from "../../features/spaces/transfers/transferActions";
import {
  spaceNames,
  transferErrorText,
  transferOutcome,
  transferPercent,
  transferPhase,
  transferProblems,
  transferTitle,
} from "../../features/spaces/transfers/transferModel";
import {
  createTransfersStore,
  transfersActivePollMs,
  transfersStreamPollMs,
  transfersStreamUploadingPollMs,
} from "../../features/spaces/transfers/transfersStore";
import { makeSpace } from "./fixtures";
import { makeTransfer, transfersApi } from "./transferFixtures";

const nameOf = spaceNames([makeSpace()]);
const refusal = (code: string, details: Record<string, unknown> = {}) =>
  new ApiError("refused", 400, { error: { code, details, message: code } });
const flush = () => vi.advanceTimersByTimeAsync(0);
const request = { mode: "move", selection_id: "sel_1", target_space_id: "spc_fam" } as const;
const origin = { href: "/photos", sourceSpaceId: "personal" };

afterEach(() => vi.useRealTimers());

describe("transfer texts", () => {
  it("says that a move is copied and still going up", () => {
    const transfer = makeTransfer({ copied: 24, done: 3, mode: "move" });
    expect(transferPhase(transfer)).toBe("uploading");
    expect(transferTitle(transfer, nameOf)).toBe("Copiado a Familia; terminando de subir");
    expect(transferPercent(transfer)).toBe(12.5);
  });

  it("tells an undo and a cancel under way from a copy", () => {
    expect(transferPhase(makeTransfer({ undone_at: "2026-12-24T10:00:00Z" }))).toBe("undoing");
    expect(transferPhase(makeTransfer({ cancelled: 3 }))).toBe("cancelling");
    expect(transferPhase(makeTransfer({ copied: 24 }))).toBe("copying");
    const undone = makeTransfer({ state: "cancelled", undone_at: "2026-12-24T10:00:00Z" });
    expect(transferTitle(undone, nameOf)).toBe("Deshecho. Lo que se movió volvió a tu espacio.");
  });

  it("counts what failed and what was skipped, with the reasons", () => {
    const { reasons, summary } = transferProblems(
      makeTransfer({
        cancelled: 1,
        done: 20,
        failed: 3,
        failures: [
          { asset_id: "a", code: "disk_full" },
          { asset_id: "b", code: "disk_full" },
          { asset_id: "c", code: "something_new" },
        ],
        state: "cancelled",
      }),
    );
    expect(summary).toEqual([
      "3 elementos no se pudieron enviar.",
      "Los originales siguen donde estaban.",
      "1 elemento no se envió porque cancelaste.",
    ]);
    expect(reasons).toEqual(["Falta espacio en este dispositivo (2)", "Algo falló al copiarlo (1)"]);
  });

  it("does not place an original that is gone, nor failures it was not told about", () => {
    const failed = { done: 23, failed: 1, state: "completed" } as const;
    const gone = makeTransfer({ ...failed, failures: [{ asset_id: "a", code: "asset_not_found" }] });
    expect(transferProblems(gone)).toEqual({
      reasons: ["El original ya no estaba"],
      summary: ["1 elemento no se pudo enviar."],
    });
    const more = makeTransfer({ ...failed, failed: 2, failures: [{ asset_id: "a", code: "disk_full" }] });
    expect(transferProblems(more).summary).toEqual(["2 elementos no se pudieron enviar."]);
  });

  it("tells an undo that brought back all, some, nothing, or had nothing to bring back", () => {
    const undone = { mode: "move", state: "cancelled", undoable: false, undone_at: "2026-12-24T10:00:00Z" } as const;
    const texts = [{ cancelled: 4 }, { cancelled: 4, failed: 18 }, { cancelled: 4, failed: 20 }, { cancelled: 24 }].map(
      (counts) => {
        const transfer = makeTransfer({ ...undone, ...counts });
        return [transferTitle(transfer, nameOf), transferOutcome(transfer)];
      },
    );
    expect(texts).toEqual([
      ["Deshecho. Lo que se movió volvió a tu espacio.", "good"],
      ["Deshecho en parte. 2 elementos están de nuevo en tu espacio.", "partial"],
      ["No se pudo deshacer. Nada volvió a tu espacio.", "bad"],
      ["Deshecho. No llegó a salir nada de tu espacio.", "good"],
    ]);
  });

  it("offers the undo of a move at any moment the engine takes it", () => {
    expect(canUndo(makeTransfer({ copied: 3, mode: "move" }))).toBe(true);
    expect(canUndo(makeTransfer({ cancelled: 3, mode: "move" }))).toBe(true);
    expect(canUndo(makeTransfer({ mode: "move", undoable: false }))).toBe(false);
    expect(canUndo(makeTransfer({ copied: 3 }))).toBe(false);
  });

  it("does not count files in an empty folder", () => {
    const empty = makeTransfer({ mode: "move", state: "completed", total: 0, undoable: false });
    expect(transferTitle(empty, nameOf)).toBe("Movido a Familia. No había archivos dentro.");
  });

  it("has its own text for each refusal", () => {
    expect(
      transferErrorText(refusal("validation_failed", { count: 60_000, max: 50_000, reason: "too_many_items" })),
    ).toBe(
      "Son demasiados elementos para una sola vez: el máximo es 50.000. Elige menos, por ejemplo unos meses, y repite.",
    );
    expect(transferErrorText(refusal("selection_not_found"))).toMatch(/^La selección caducó/);
    const texts = [
      refusal("validation_failed", { reason: "selection_and_ids" }),
      refusal("validation_failed", { reason: "too_many_ids" }),
      refusal("space_purge_not_allowed"),
      refusal("space_not_ready"),
      refusal("space_not_found"),
      refusal("disk_full"),
      new TypeError("offline"),
      refusal("unknown_code"),
    ].map(transferErrorText);
    expect(new Set(texts).size).toBe(texts.length);
  });
});

describe("createTransfersStore", () => {
  it("follows a transfer to its end with no page on screen, and tells it", async () => {
    vi.useFakeTimers();
    const api = transfersApi();
    const onUnseen = vi.fn();
    const store = createTransfersStore({ api, onUnseen, stream: null });
    api.startTransfer.mockResolvedValue({ accepted: 24, transfer_id: "xfer_1" });
    api.listTransfers.mockResolvedValue({ items: [makeTransfer({ mode: "move" })] });

    await store.start(request, origin);
    expect(store.getSnapshot().followed).toMatchObject([{ id: "xfer_1", state: "running", total: 24 }]);
    await flush();
    expect(onUnseen).not.toHaveBeenCalled();

    const done = makeTransfer({ copied: 24, done: 24, mode: "move", state: "completed" });
    api.listTransfers.mockResolvedValue({ items: [done] });
    await vi.advanceTimersByTimeAsync(transfersActivePollMs);
    expect(onUnseen).toHaveBeenCalledTimes(1);
    expect(onUnseen.mock.calls[0][0]).toEqual(done);

    // Nothing runs and nobody looks: it stops asking.
    const asked = api.listTransfers.mock.calls.length;
    await vi.advanceTimersByTimeAsync(300_000);
    expect(api.listTransfers).toHaveBeenCalledTimes(asked);
  });

  it("asks by its id for one that left the list, and forgets one the engine forgot", async () => {
    vi.useFakeTimers();
    const api = transfersApi();
    const store = createTransfersStore({ api, stream: null });
    const stop = store.subscribe(() => undefined);
    api.listTransfers.mockResolvedValue({ items: [makeTransfer(), makeTransfer({ id: "xfer_2" })] });
    await vi.advanceTimersByTimeAsync(60_000);
    expect(store.getSnapshot().followed.map((transfer) => transfer.id)).toEqual(["xfer_1", "xfer_2"]);

    api.listTransfers.mockResolvedValue({ items: [] });
    api.getTransfer.mockImplementation(async (id: string) => {
      if (id === "xfer_2") throw refusal("space_transfer_not_found");
      return makeTransfer({ failed: 24, state: "failed", undoable: false });
    });
    await vi.advanceTimersByTimeAsync(transfersActivePollMs);
    expect(store.getSnapshot().followed).toMatchObject([{ id: "xfer_1", state: "failed" }]);
    stop();
  });

  it("does not let a list asked for before an undo bring the move back", async () => {
    vi.useFakeTimers();
    const api = transfersApi();
    const store = createTransfersStore({ api, stream: null });
    const moved = makeTransfer({ copied: 24, done: 24, mode: "move", state: "completed" });
    api.listTransfers.mockResolvedValue({ items: [moved] });
    const stop = store.subscribe(() => undefined);
    await flush();
    expect(store.getSnapshot()).toMatchObject({ followed: [], recent: [{ id: "xfer_1" }] });

    let answerOld: (value: { items: SpaceTransfer[] }) => void = () => undefined;
    api.listTransfers.mockImplementationOnce(() => new Promise((resolve) => (answerOld = resolve)));
    await vi.advanceTimersByTimeAsync(60_000);
    const settled = vi.fn();
    store.onSettled(settled);
    api.undoTransfer.mockResolvedValue({
      ...moved,
      state: "cancelled",
      undoable: false,
      undone_at: "2026-12-24T10:00:00Z",
    });
    await store.undo("xfer_1");
    expect(settled).toHaveBeenCalledTimes(1);
    answerOld({ items: [moved] });
    await flush();
    expect(store.getSnapshot().followed).toMatchObject([{ id: "xfer_1", state: "cancelled" }]);
    expect(settled).toHaveBeenCalledTimes(1);
    stop();
  });

  it("follows a long undo until it ends, and tells the end of one whose card was hidden", async () => {
    vi.useFakeTimers();
    const api = transfersApi();
    const store = createTransfersStore({ api, stream: null });
    const stop = store.subscribe(() => undefined);
    await flush();
    const undoing = makeTransfer({ mode: "move", undoable: false, undone_at: "2026-12-24T10:00:00Z" });
    api.undoTransfer.mockResolvedValue(undoing);
    api.listTransfers.mockResolvedValue({ items: [undoing] });
    await store.undo("xfer_1");
    store.dismiss("xfer_1");
    await flush();
    expect(store.getSnapshot().followed).toEqual([]);

    api.listTransfers.mockResolvedValue({ items: [] });
    api.getTransfer.mockResolvedValue({ ...undoing, state: "cancelled" });
    await vi.advanceTimersByTimeAsync(transfersActivePollMs);
    expect(store.getSnapshot().followed).toMatchObject([{ id: "xfer_1", state: "cancelled" }]);
    stop();
  });

  it("asks less with the stream open, and even less while only the upload is left", async () => {
    vi.useFakeTimers();
    const api = transfersApi();
    const store = createTransfersStore({ api, stream: { isOpen: () => true, subscribe: () => () => undefined } });
    api.listTransfers.mockResolvedValue({ items: [makeTransfer({ copied: 1, mode: "move" })] });
    const stop = store.subscribe(() => undefined);
    await flush();
    expect(api.listTransfers).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(transfersStreamPollMs - 1);
    expect(api.listTransfers).toHaveBeenCalledTimes(1);
    api.listTransfers.mockResolvedValue({ items: [makeTransfer({ copied: 24, mode: "move" })] });
    await vi.advanceTimersByTimeAsync(1);
    expect(api.listTransfers).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(transfersStreamUploadingPollMs - 1);
    expect(api.listTransfers).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(1);
    expect(api.listTransfers).toHaveBeenCalledTimes(3);
    stop();
  });

  it("stops and forgets everything once shared spaces are off", async () => {
    vi.useFakeTimers();
    const api = transfersApi();
    const store = createTransfersStore({ api, stream: null });
    api.listTransfers.mockResolvedValue({ items: [makeTransfer()] });
    const stop = store.subscribe(() => undefined);
    await flush();
    expect(store.getSnapshot().followed).toHaveLength(1);
    api.listTransfers.mockRejectedValue(refusal("spaces_disabled"));
    await vi.advanceTimersByTimeAsync(transfersActivePollMs);
    expect(store.getSnapshot()).toEqual({ followed: [], recent: [] });
    const asked = api.listTransfers.mock.calls.length;
    await vi.advanceTimersByTimeAsync(600_000);
    expect(api.listTransfers).toHaveBeenCalledTimes(asked);
    stop();
  });
});
