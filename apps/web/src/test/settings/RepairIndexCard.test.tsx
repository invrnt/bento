import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ReindexEstimate } from "../../api/jobs";
import type { IndexRepair } from "../../api/work";
import { clearToasts, ToastViewport } from "../../components/Toast";
import { createWorkSummaryStore } from "../../features/activity/workStore";
import { RepairIndexCard } from "../../features/settings/smart-search/RepairIndexCard";
import type { RepairIndexApi } from "../../features/settings/smart-search/useRepairIndex";

function setup(options: { estimate?: ReindexEstimate; repairs?: Array<IndexRepair | null> } = {}) {
  const repairs = [...(options.repairs ?? [null])];
  let current = repairs.shift() ?? null;
  const fetcher = vi.fn(async () => {
    const summary = { headline: { state: current ? "working" : "idle" }, repair: current };
    if (repairs.length > 0) current = repairs.shift() ?? null;
    return summary;
  });
  const api: RepairIndexApi = {
    cancel: vi.fn(async () => ({ cancelled_jobs: 4 })),
    estimateMissing: vi.fn(async () => options.estimate ?? estimate),
    startMissing: vi.fn(async () => ({ created: true, enqueued: 12, job_ids: [], repair_id: "rep_1" })),
  };
  render(
    <>
      <RepairIndexCard api={api} store={createWorkSummaryStore(fetcher, { activeMs: 60_000, idleMs: 60_000 })} />
      <ToastViewport />
    </>,
  );
  return { api, fetcher };
}

const estimate: ReindexEstimate = { estimated_seconds: 180, files: 12, scope: "missing_only" };
const running: IndexRepair = { done: 30, id: "rep_1", scope: "missing_only", state: "running", total: 120 };

describe("RepairIndexCard", () => {
  afterEach(() => act(() => clearToasts()));

  it("counts the missing files and only offers to fill them in", async () => {
    const { api } = setup();

    const card = await screen.findByRole("region", { name: "Reparar el índice de búsqueda" });
    expect(await within(card).findByText(/Ahora: 12 archivos · ~3 min\./)).toBeInTheDocument();
    expect(within(card).getByText("Completar lo que falta")).toBeInTheDocument();
    expect(within(card).getByText("Recomendado")).toBeInTheDocument();
    expect(within(card).getAllByRole("button")).toHaveLength(1);
    expect(within(card).queryByText(/Rehacer todo desde cero$/)).not.toBeInTheDocument();
    expect(within(card).getByText("bento index repair --all")).toBeInTheDocument();

    fireEvent.click(within(card).getByRole("button", { name: "Reparar" }));
    await waitFor(() => expect(api.startMissing).toHaveBeenCalledOnce());
  });

  it("says it is instant and disables the button when nothing is missing", async () => {
    setup({ estimate: { estimated_seconds: 0, files: 0, scope: "missing_only" } });

    expect(await screen.findByText(/Ahora: 0 archivos · instantáneo\./)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Reparar" })).toBeDisabled();
  });

  it("shows a running repair's progress and cancels it", async () => {
    const { api, fetcher } = setup({ repairs: [running, null] });

    const status = await screen.findByRole("status");
    expect(status).toHaveTextContent("Reparación en curso · 30 de 120 archivos");
    expect(within(status).getByRole("progressbar", { name: "Progreso de la reparación" })).toHaveAttribute(
      "aria-valuenow",
      "25",
    );
    expect(screen.queryByRole("button", { name: "Reparar" })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Cancelar reparación" }));
    await waitFor(() => expect(api.cancel).toHaveBeenCalledWith("rep_1"));
    expect(await screen.findByText("Reparación cancelada.")).toBeInTheDocument();
    await waitFor(() => expect(fetcher).toHaveBeenCalledTimes(2));
    expect(await screen.findByRole("button", { name: "Reparar" })).toBeInTheDocument();
  });
});
