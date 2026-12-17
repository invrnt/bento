import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { useTakeoutImport } from "../../features/takeout/useTakeoutImport";
import { FakeHttpError, sequence } from "../core/testkit";
import { preview, takeoutFakes, takeoutImport, zips } from "./fixtures";

describe("useTakeoutImport", () => {
  it("goes from choosing to preview to a started import that it polls until done", async () => {
    const { api, pickers, takeout } = takeoutFakes({
      "GET /imports/takeout/tki_1": sequence(
        takeoutImport({ imported: 5000 }),
        takeoutImport({ current: null, finished_at: "2026-12-17T02:00:00Z", imported: 8372, status: "done" }),
      ),
      "POST /imports/takeout": takeoutImport({ duplicates: 0, failed: 0, imported: 0, skipped: 0, status: "planning" }),
      "POST /imports/takeout/preview": preview,
    });
    const { result } = renderHook(() => useTakeoutImport({ api: takeout, pickers, pollIntervalMs: 5 }));

    await waitFor(() => expect(result.current.step).toBe("choose"));
    expect(result.current.canPick).toBe(true);

    await act(() => result.current.pickZips());
    expect(result.current.step).toBe("preview");
    expect(result.current.paths).toEqual(zips);
    expect(result.current.preview).toEqual(preview);
    expect(api.callsTo("POST /imports/takeout/preview")[0]?.body).toEqual({ paths: zips });

    await act(() => result.current.start());
    expect(result.current.step).toBe("progress");
    expect(api.callsTo("POST /imports/takeout")[0]?.body).toEqual({ paths: zips });

    await waitFor(() => expect(result.current.current?.status).toBe("done"));
    const polls = api.callsTo("GET /imports/takeout/tki_1").length;
    await new Promise((resolve) => setTimeout(resolve, 30));
    // A finished import is not polled any more.
    expect(api.callsTo("GET /imports/takeout/tki_1")).toHaveLength(polls);
  });

  it("shows an unfinished import instead of the explanation when opened", async () => {
    const paused = takeoutImport({ id: "tki_2", status: "paused" });
    const { takeout, pickers } = takeoutFakes({
      "GET /imports/takeout": { imports: [paused, takeoutImport({ id: "tki_old", status: "done" })] },
      "GET /imports/takeout/tki_2": paused,
    });
    const { result } = renderHook(() => useTakeoutImport({ api: takeout, pickers, pollIntervalMs: 5 }));

    await waitFor(() => expect(result.current.step).toBe("progress"));
    expect(result.current.current?.id).toBe("tki_2");
  });

  it("ignores finished imports when opened and starts with the explanation", async () => {
    const { takeout, pickers } = takeoutFakes({
      "GET /imports/takeout": { imports: [takeoutImport({ status: "done" }), takeoutImport({ status: "cancelled" })] },
    });
    const { result } = renderHook(() => useTakeoutImport({ api: takeout, pickers }));
    await waitFor(() => expect(result.current.step).toBe("choose"));
    expect(result.current.current).toBeNull();
  });

  it("maps a refused preview to its reason and stays on the explanation", async () => {
    const { takeout, pickers } = takeoutFakes({
      "POST /imports/takeout/preview": () => {
        throw new FakeHttpError(422, "validation_failed", { reason: "not_a_takeout" });
      },
    });
    const { result } = renderHook(() => useTakeoutImport({ api: takeout, pickers }));
    await waitFor(() => expect(result.current.step).toBe("choose"));

    await act(() => result.current.pickFolder());
    expect(result.current.step).toBe("choose");
    expect(result.current.error).toBe("takeout.error.not_a_takeout");
  });

  it("does nothing when the picker is canceled", async () => {
    const { api, takeout, pickers } = takeoutFakes({}, []);
    const { result } = renderHook(() => useTakeoutImport({ api: takeout, pickers }));
    await waitFor(() => expect(result.current.step).toBe("choose"));

    await act(() => result.current.pickZips());
    expect(result.current.step).toBe("choose");
    expect(api.callsTo("POST /imports/takeout/preview")).toHaveLength(0);
  });

  it("returns to the preview with a message when another import is running", async () => {
    const { takeout, pickers } = takeoutFakes({
      "POST /imports/takeout": () => {
        throw new FakeHttpError(409, "conflict", { reason: "import_running" });
      },
      "POST /imports/takeout/preview": preview,
    });
    const { result } = renderHook(() => useTakeoutImport({ api: takeout, pickers }));
    await waitFor(() => expect(result.current.step).toBe("choose"));
    await act(() => result.current.pickZips());
    await act(() => result.current.start());

    expect(result.current.step).toBe("preview");
    expect(result.current.error).toBe("takeout.error.importRunning");
  });

  it("pauses, resumes and cancels the shown import", async () => {
    const running = takeoutImport();
    const { api, takeout, pickers } = takeoutFakes({
      "GET /imports/takeout": { imports: [running] },
      "GET /imports/takeout/tki_1": running,
      "POST /imports/takeout/tki_1/cancel": takeoutImport({ status: "cancelled" }),
      "POST /imports/takeout/tki_1/pause": takeoutImport({ status: "paused" }),
      "POST /imports/takeout/tki_1/resume": takeoutImport({ status: "source_missing" }),
      "POST /imports/takeout/tki_1/retry-failed": takeoutImport({ failed: 0, status: "source_missing" }),
    });
    const { result } = renderHook(() => useTakeoutImport({ api: takeout, pickers, pollIntervalMs: 60_000 }));
    await waitFor(() => expect(result.current.step).toBe("progress"));

    await act(() => result.current.act("pause"));
    expect(result.current.current?.status).toBe("paused");
    await act(() => result.current.act("resume"));
    expect(result.current.current?.status).toBe("source_missing");
    await act(() => result.current.act("retry-failed"));
    expect(result.current.current?.failed).toBe(0);
    await act(() => result.current.act("cancel"));
    expect(result.current.current?.status).toBe("cancelled");
    expect(result.current.acting).toBeNull();
    expect(api.calls.filter((call) => call.method === "POST").map((call) => call.path)).toEqual([
      "/imports/takeout/tki_1/pause",
      "/imports/takeout/tki_1/resume",
      "/imports/takeout/tki_1/retry-failed",
      "/imports/takeout/tki_1/cancel",
    ]);

    act(() => result.current.back());
    expect(result.current.step).toBe("choose");
    expect(result.current.current).toBeNull();
  });

  it("does not let an older poll answer undo a pause", async () => {
    const running = takeoutImport();
    const { takeout, pickers } = takeoutFakes({
      "GET /imports/takeout": { imports: [running] },
      "GET /imports/takeout/tki_1": running,
      "POST /imports/takeout/tki_1/pause": takeoutImport({ status: "paused", updated_at: "2026-12-17T01:21:00Z" }),
    });
    const { result } = renderHook(() => useTakeoutImport({ api: takeout, pickers, pollIntervalMs: 5 }));
    await waitFor(() => expect(result.current.step).toBe("progress"));

    await act(() => result.current.act("pause"));
    await new Promise((resolve) => setTimeout(resolve, 30));
    expect(result.current.current?.status).toBe("paused");
  });

  it("keeps the import and says why when a transition is refused", async () => {
    const running = takeoutImport();
    const { takeout, pickers } = takeoutFakes({
      "GET /imports/takeout": { imports: [running] },
      "POST /imports/takeout/tki_1/pause": () => {
        throw new FakeHttpError(409, "conflict", { reason: "invalid_state" });
      },
    });
    const { result } = renderHook(() => useTakeoutImport({ api: takeout, pickers, pollIntervalMs: 60_000 }));
    await waitFor(() => expect(result.current.step).toBe("progress"));

    await act(() => result.current.act("pause"));
    expect(result.current.current).toEqual(running);
    expect(result.current.error).toBe("takeout.error.invalidState");
  });
});
