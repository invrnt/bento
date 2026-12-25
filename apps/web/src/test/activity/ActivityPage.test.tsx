import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { Activity, AttentionItem } from "../../api/activity";
import type { JobRecord, JobsListResponse, ListJobsParams } from "../../api/jobs";
import type { WorkAttentionItem, WorkGroup, WorkSummary } from "../../api/work";
import { clearToasts, ToastViewport } from "../../components/Toast";
import type { ActivityPageApi } from "../../features/activity/ActivityPage";
import { ActivityPage } from "../../features/activity/ActivityPage";
import { createActivityStore } from "../../features/activity/activityStore";
import { JobsTable } from "../../features/activity/JobsTable";
import { createWorkSummaryStore } from "../../features/activity/workStore";

const idleStats = { active: 0, bytes_done: 0, bytes_total: 0, eta_seconds: null, queued: 0 };

function activity(overrides: Partial<Activity> = {}): Activity {
  return { attention: [], downloads: idleStats, summary: "up_to_date", uploads: idleStats, ...overrides };
}

function notice(overrides: Partial<AttentionItem>): AttentionItem {
  return { action: "none", id: "att", kind: "recovery_kit", params: {}, title_key: "", ...overrides };
}

function group(overrides: Partial<WorkGroup> & Pick<WorkGroup, "id">): WorkGroup {
  return {
    current_item: null,
    done: 0,
    eta_seconds: null,
    rate_per_min: null,
    state: "active",
    total: 0,
    ...overrides,
  };
}

function failure(overrides: Partial<WorkAttentionItem>): WorkAttentionItem {
  return {
    asset_id: null,
    can_retry: true,
    error_code: "file_corrupt",
    failed_at: "2026-12-08T10:00:00Z",
    file_name: "IMG_2041.HEIC",
    group: "thumbnails",
    job_id: "job_secret_1",
    message: "decoder error at /home/ana/Pictures/IMG_2041.HEIC",
    ...overrides,
  };
}

function summary(overrides: Partial<WorkSummary> = {}): WorkSummary {
  return {
    attention: [],
    groups: [],
    headline: { eta_seconds: null, group: null, state: "idle" },
    paused: false,
    repair: null,
    up_to_date: ["smart_search", "uploads", "downloads", "text_extraction", "thumbnails", "sync", "trash"],
    ...overrides,
  };
}

const busy = summary({
  groups: [
    group({ done: 100, eta_seconds: 3300, id: "smart_search", rate_per_min: 30, total: 400 }),
    group({ current_item: "Viaje.mov", done: 3, id: "uploads", rate_per_min: 0.5, total: 8 }),
    group({ done: 72, id: "text_extraction", state: "paused", total: 100 }),
    group({ id: "thumbnails", state: "idle" }),
  ],
  headline: { eta_seconds: 3300, group: "smart_search", state: "working" },
  up_to_date: ["thumbnails", "sync", "trash"],
});

const jobs: JobRecord[] = [
  {
    attempts: 2,
    created_at: "2026-01-01T00:00:00Z",
    error: "OCR timeout reading /Users/ana/Contrato.pdf",
    id: "failed-1",
    max_attempts: 3,
    priority: 3,
    status: "failed",
    type: "ocr",
    updated_at: "2026-01-01T00:05:00Z",
  },
  {
    attempts: 0,
    created_at: "2026-01-01T00:00:00Z",
    id: "running-1",
    max_attempts: 3,
    priority: 1,
    status: "running",
    type: "thumbnail",
    updated_at: "2026-01-01T00:01:00Z",
  },
];

type SetupOptions = {
  activity?: Activity;
  api?: Partial<ActivityPageApi>;
  focusAttentionId?: string | null;
};

function setup(work: WorkSummary | (() => Promise<WorkSummary>), options: SetupOptions = {}) {
  const workFetcher = vi.fn(typeof work === "function" ? work : async () => work);
  const api: ActivityPageApi = {
    listJobs: vi.fn(async (): Promise<JobsListResponse> => ({ items: jobs, next_cursor: null })),
    pauseWork: vi.fn(async () =>
      summary({ headline: { eta_seconds: null, group: null, state: "paused" }, paused: true }),
    ),
    resumeWork: vi.fn(async () => summary()),
    retryJob: vi.fn(async () => ({})),
    syncNow: vi.fn(async () => ({ accepted: true })),
    ...options.api,
  };
  const onNavigate = vi.fn();
  render(
    <>
      <ActivityPage
        api={api}
        focusAttentionId={options.focusAttentionId ?? null}
        jobsPollMs={null}
        onNavigate={onNavigate}
        store={createActivityStore(async () => options.activity ?? activity())}
        workStore={createWorkSummaryStore(workFetcher)}
      />
      <ToastViewport />
    </>,
  );
  return { api, onNavigate, workFetcher };
}

describe("ActivityPage", () => {
  afterEach(() => act(() => clearToasts()));

  it("shows the good news of shared spaces apart from what needs attention", async () => {
    const joined = notice({
      action: "open_space_people",
      id: "space_member_joined:1",
      kind: "space_member_joined",
      params: { name: "Carlos", space: "Familia", space_id: "spc_fam", user_id: 9 },
    });
    setup(summary(), { activity: activity({ attention: [joined] }) });
    const news = await screen.findByRole("list", { name: "Novedades" });
    expect(within(news).getAllByRole("listitem")).toHaveLength(1);
    expect(screen.queryByText(/Necesita tu atención/)).not.toBeInTheDocument();
    expect(news.querySelector(".bg-warning-soft")).toBeNull();
  });

  it("follows a first send to Telegram and keeps a failed one in view", async () => {
    const send = { asset_id: "a1", error_code: null, id: "s1" };
    setup(summary(), {
      activity: activity({
        telegram_sends: [
          {
            ...send,
            bytes_done: 5 * 1024 * 1024,
            bytes_total: 20 * 1024 * 1024,
            filename: "paseo.mp4",
            state: "sending",
          },
          {
            ...send,
            bytes_done: 0,
            bytes_total: 0,
            error_code: "flood_wait",
            filename: "nota.pdf",
            id: "s2",
            state: "failed",
          },
        ],
      }),
    });

    const section = await screen.findByRole("region", { name: "Enviando a Telegram (2)" });
    expect(within(section).getByRole("progressbar", { name: "Envío de paseo.mp4 a Telegram" })).toHaveAttribute(
      "aria-valuenow",
      "25",
    );
    expect(within(section).getByText("No se pudo enviar. Vuelve a intentarlo desde el archivo.")).toBeInTheDocument();
    expect(within(section).queryByRole("progressbar", { name: /nota\.pdf/ })).toBeNull();
  });

  it("leads with the main task and the time left", async () => {
    setup(busy);

    expect(await screen.findByRole("heading", { name: "Preparando la búsqueda por significado" })).toBeInTheDocument();
    expect(screen.getByText("Quedan unos 55 min · usa la CPU de este equipo, sin internet")).toBeInTheDocument();
  });

  it("groups work by purpose and shows only the groups with work left", async () => {
    setup(busy);

    const inProgress = await screen.findByRole("region", { name: "En curso" });
    const rows = within(inProgress).getAllByRole("listitem");
    expect(rows.map((row) => row.getAttribute("data-group"))).toEqual(["smart_search", "uploads", "text_extraction"]);
    expect(within(inProgress).queryByText("Creando miniaturas")).not.toBeInTheDocument();

    expect(within(rows[0]).getByRole("heading", { name: "Búsqueda por significado" })).toBeInTheDocument();
    expect(within(rows[0]).getByText("100 de 400 archivos · ~30 por minuto · quedan ~55 min")).toBeInTheDocument();
    const bar = within(rows[0]).getByRole("progressbar", { name: "Progreso: Búsqueda por significado" });
    expect(bar).toHaveAttribute("aria-valuenow", "25");
    expect(bar).toHaveAttribute("aria-valuemin", "0");
    expect(bar).toHaveAttribute("aria-valuemax", "100");

    expect(within(rows[1]).getByText("3 de 8 archivos")).toBeInTheDocument();
    expect(within(rows[1]).getByText("~30 por hora")).toBeInTheDocument();
    expect(within(rows[1]).getByText("Ahora: Viaje.mov")).toBeInTheDocument();

    expect(within(rows[2]).getByText("En pausa")).toBeInTheDocument();
    expect(within(rows[2]).getByText("72 de 100 archivos · en pausa por ahora; se reanuda sola")).toBeInTheDocument();
  });

  it("shows upload speed, bytes, the current file and a moving badge", async () => {
    const uploading = summary({
      groups: [group({ current_item: "clase 1.mp4", done: 114, eta_seconds: 21180, id: "uploads", total: 678 })],
      headline: { eta_seconds: 21180, group: "uploads", state: "working" },
    });
    const uploads = {
      ...idleStats,
      active: 1,
      bytes_done: 3 * 1024 ** 3,
      bytes_per_second: 2.5 * 1024 ** 2,
      bytes_total: 30 * 1024 ** 3,
      current_bytes_done: 120 * 1024 ** 2,
      current_bytes_total: 480 * 1024 ** 2,
      eta_seconds: 3 * 3600 + 600,
      queued: 563,
      seconds_since_progress: 0,
    };
    setup(uploading, { activity: activity({ summary: "uploading", uploads }) });

    const row = await screen.findByText("114 de 678 archivos · 3 GB de 30 GB");
    const item = row.closest("li") as HTMLElement;
    await waitFor(() => expect(item).toHaveAttribute("data-state", "moving"));
    expect(within(item).getByText("Avanzando")).toBeInTheDocument();
    expect(within(item).getByText("2,5 MB/s · quedan ~3 h 10 min")).toBeInTheDocument();
    expect(within(item).getByText("120 MB de 480 MB")).toBeInTheDocument();
    expect(within(item).getByRole("progressbar", { name: "Progreso: Subiendo a tu nube" })).toHaveAttribute(
      "aria-valuenow",
      "10",
    );
    expect(within(item).getByRole("progressbar", { name: "Progreso del archivo actual" })).toHaveAttribute(
      "aria-valuenow",
      "25",
    );
    expect(screen.getByText("Quedan unos 3 h 10 min · 2,5 MB/s")).toBeInTheDocument();
  });

  it("says when uploads wait for Telegram", async () => {
    const uploading = summary({
      attention: [failure({ error_code: "disk_full", group: "uploads" })],
      groups: [group({ done: 1, id: "uploads", total: 5 })],
      headline: { eta_seconds: null, group: "uploads", state: "working" },
    });
    const waiting = { ...idleStats, active: 1, bytes_per_second: 0, bytes_total: 100, wait_seconds: 240 };
    setup({ ...uploading, attention: [] }, { activity: activity({ summary: "uploading", uploads: waiting }) });
    expect(await screen.findByText("Telegram pidió esperar")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Esperando a Telegram" })).toBeInTheDocument();
    expect(screen.getAllByText(/Se reanuda sola en ~4 min/).length).toBeGreaterThan(0);
  });

  it("calls uploads stalled after minutes without progress", async () => {
    const stalled = { ...idleStats, active: 1, bytes_per_second: 0, bytes_total: 100, seconds_since_progress: 600 };
    const work = summary({
      groups: [group({ done: 1, id: "uploads", total: 5 })],
      headline: { eta_seconds: null, group: "uploads", state: "working" },
    });
    setup(work, { activity: activity({ summary: "uploading", uploads: stalled }) });
    expect(await screen.findByText("Sin avance hace 10 min")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Las subidas no avanzan" })).toBeInTheDocument();
  });

  it("shows idle groups as up-to-date pills", async () => {
    setup(busy);

    const upToDate = await screen.findByRole("region", { name: "Al día" });
    expect(
      within(upToDate)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    ).toEqual(["Miniaturas", "Sincronización con tus dispositivos", "Papelera"]);
  });

  it("hides the in-progress section when everything is idle", async () => {
    setup(summary());

    expect(await screen.findByRole("heading", { name: "Todo al día" })).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "En curso" })).not.toBeInTheDocument();
    expect(within(screen.getByRole("region", { name: "Al día" })).getAllByRole("listitem")).toHaveLength(7);
  });

  it("lists failures by file name with a readable error, never a job id", async () => {
    const { api } = setup(
      summary({
        attention: [
          failure({}),
          failure({
            can_retry: false,
            error_code: "something_new",
            file_name: null,
            group: "text_extraction",
            job_id: "job_secret_2",
          }),
        ],
        headline: { eta_seconds: null, group: null, state: "attention" },
      }),
    );

    expect(await screen.findByRole("region", { name: "Necesitan atención · 2" })).toBeInTheDocument();
    const list = screen.getByRole("list", { name: "Archivos con problemas" });
    const rows = within(list).getAllByRole("listitem");
    expect(within(rows[0]).getByText("IMG_2041.HEIC")).toBeInTheDocument();
    expect(within(rows[0]).getByText("Miniaturas · El archivo parece dañado.")).toBeInTheDocument();
    expect(within(rows[1]).getByText("Archivo sin nombre")).toBeInTheDocument();
    expect(within(rows[1]).getByText("Texto en fotos y PDFs · No se pudo leer el texto.")).toBeInTheDocument();
    expect(within(rows[1]).queryByRole("button")).not.toBeInTheDocument();
    expect(document.body.innerHTML).not.toContain("job_secret");
    expect(document.body.innerHTML).not.toContain("/home/ana");

    fireEvent.click(within(rows[0]).getByRole("button", { name: "Reintentar IMG_2041.HEIC" }));
    await waitFor(() => expect(api.retryJob).toHaveBeenCalledWith("job_secret_1"));
    expect(await screen.findByText("Lo intentaremos de nuevo.")).toBeInTheDocument();
  });

  it("pauses and resumes everything from the headline, with no per-group pause", async () => {
    const { api } = setup(busy);

    await screen.findByRole("region", { name: "En curso" });
    expect(screen.getAllByRole("button", { name: /pausar/i })).toHaveLength(1);

    fireEvent.click(screen.getByRole("button", { name: "Pausar todo" }));
    await waitFor(() => expect(api.pauseWork).toHaveBeenCalledOnce());
    expect(await screen.findByRole("heading", { name: "Todo en pausa" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Reanudar" }));
    await waitFor(() => expect(api.resumeWork).toHaveBeenCalledOnce());
    expect(await screen.findByRole("button", { name: "Pausar todo" })).toBeInTheDocument();
  });

  it("reports a failed pause calmly", async () => {
    setup(busy, { api: { pauseWork: vi.fn(async () => Promise.reject(new Error("nope"))) } });

    fireEvent.click(await screen.findByRole("button", { name: "Pausar todo" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("No se pudo pausar. Inténtalo otra vez.");
  });

  it("offers no way to reindex, not even in the technical details", async () => {
    setup(busy);

    await screen.findByRole("region", { name: "En curso" });
    fireEvent.click(screen.getByRole("button", { name: "Detalles técnicos (para soporte)" }));
    await screen.findByRole("table", { name: "Trabajos de fondo recientes" });

    for (const button of screen.getAllByRole("button")) {
      expect(button.textContent ?? "").not.toMatch(/reindex|rehacer|reparar|reconstruir/i);
    }
    expect(screen.queryByText(/reindexar/i)).not.toBeInTheDocument();
  });

  it("keeps cloud notices with one action each, leaving upload failures to the file list", async () => {
    const { onNavigate } = setup(summary(), {
      activity: activity({
        attention: [
          notice({ action: "retry", id: "att_upload", kind: "upload_failed", params: { job_id: "job_42" } }),
          notice({ action: "save_recovery_kit", id: "att_kit", kind: "recovery_kit" }),
        ],
        summary: "attention",
      }),
    });

    const list = await screen.findByRole("list", { name: "Avisos" });
    const rows = within(list).getAllByRole("listitem");
    expect(rows).toHaveLength(1);
    expect(screen.getByRole("region", { name: "Necesitan atención · 1" })).toBeInTheDocument();

    fireEvent.click(within(rows[0]).getByRole("button", { name: "Guardar kit" }));
    expect(onNavigate).toHaveBeenCalledWith("/settings?section=recovery");
  });

  it("highlights and focuses the notice a desktop notification points to", async () => {
    setup(summary(), {
      activity: activity({
        attention: [
          notice({ action: "open_devices", id: "new_device:dev_9", kind: "new_device", params: { name: "Torre" } }),
          notice({ action: "save_recovery_kit", id: "att_kit", kind: "recovery_kit" }),
        ],
        summary: "attention",
      }),
      focusAttentionId: "new_device:dev_9",
    });

    const list = await screen.findByRole("list", { name: "Avisos" });
    const target = list.querySelector('[data-attention-id="new_device:dev_9"]');
    await waitFor(() => expect(target).toHaveFocus());
    expect(target).toHaveAttribute("aria-current", "true");
  });

  it("lets a removed device take the headline", async () => {
    setup(busy, {
      activity: activity({
        attention: [notice({ action: "open_settings", id: "device_removed", kind: "device_removed" })],
        summary: "attention",
      }),
    });

    expect(await screen.findByRole("heading", { name: "Este equipo se quitó de tu nube" })).toBeInTheDocument();
  });

  it("offers a retry when the summary cannot load", async () => {
    setup(async () => Promise.reject(new Error("down")));

    expect(await screen.findByText("No se pudo cargar la actividad.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Reintentar" })).toBeInTheDocument();
  });
});

describe("Technical details", () => {
  afterEach(() => act(() => clearToasts()));

  it("is collapsed by default and loads the job list only when opened", async () => {
    const { api } = setup(busy);
    const toggle = await screen.findByRole("button", { name: "Detalles técnicos (para soporte)" });

    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("table")).not.toBeInTheDocument();
    expect(api.listJobs).not.toHaveBeenCalled();

    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(document.getElementById(toggle.getAttribute("aria-controls") ?? "")).toBeVisible();
    expect(await screen.findByRole("table", { name: "Trabajos de fondo recientes" })).toBeInTheDocument();
    expect(api.listJobs).toHaveBeenCalledWith({ cursor: null, limit: 25 });
  });

  it("pages through older and newer jobs with the cursor", async () => {
    const listJobs = vi.fn(
      async ({ cursor }: ListJobsParams): Promise<JobsListResponse> =>
        cursor === "c2" ? { items: [jobs[1]], next_cursor: null } : { items: [jobs[0]], next_cursor: "c2" },
    );
    setup(busy, { api: { listJobs } });

    fireEvent.click(await screen.findByRole("button", { name: "Detalles técnicos (para soporte)" }));
    const pager = await screen.findByRole("navigation", { name: "Páginas de tareas" });
    expect(within(pager).getByRole("button", { name: "Más recientes" })).toBeDisabled();

    fireEvent.click(within(pager).getByRole("button", { name: "Anteriores" }));
    await waitFor(() => expect(listJobs).toHaveBeenLastCalledWith({ cursor: "c2", limit: 25 }));
    expect(await within(pager).findByText("Página 2")).toBeInTheDocument();
    await waitFor(() => expect(within(pager).getByRole("button", { name: "Anteriores" })).toBeDisabled());

    fireEvent.click(within(pager).getByRole("button", { name: "Más recientes" }));
    await waitFor(() => expect(listJobs).toHaveBeenLastCalledWith({ cursor: null, limit: 25 }));
  });

  it("copies redacted diagnostics of the summary and the visible jobs", async () => {
    const writeText = vi.fn(async (_text: string) => undefined);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    setup(summary({ attention: [failure({})], groups: [group({ current_item: "Viaje.mov", id: "uploads" })] }));

    fireEvent.click(await screen.findByRole("button", { name: "Detalles técnicos (para soporte)" }));
    await screen.findByRole("table");
    fireEvent.click(screen.getByRole("button", { name: "Copiar diagnóstico" }));

    await waitFor(() => expect(writeText).toHaveBeenCalledOnce());
    const copied = JSON.parse(writeText.mock.calls[0][0]);
    expect(copied.summary.attention[0]).toMatchObject({ file_name: "[file]", job_id: "job_secret_1" });
    expect(copied.summary.groups[0].current_item).toBe("[file]");
    expect(copied.jobs.map((job: JobRecord) => job.id)).toEqual(["failed-1", "running-1"]);
    const text = writeText.mock.calls[0][0];
    for (const secret of ["IMG_2041.HEIC", "Viaje.mov", "/home/ana", "/Users/ana"]) {
      expect(text).not.toContain(secret);
    }
    expect(await screen.findByText("Diagnóstico copiado, sin nombres de archivo ni rutas.")).toBeInTheDocument();
  });
});

describe("JobsTable", () => {
  it("retries a failed job and shows its progress", () => {
    const onRetry = vi.fn();
    const { rerender } = render(<JobsTable jobs={jobs} onRetry={onRetry} />);

    fireEvent.click(screen.getByRole("button", { name: "Reintentar trabajo failed-1" }));
    expect(onRetry).toHaveBeenCalledWith("failed-1");

    rerender(<JobsTable jobs={jobs} onRetry={onRetry} retryingJobId="failed-1" />);
    expect(screen.getByRole("button", { name: "Reintentar trabajo failed-1" })).toBeDisabled();
    expect(screen.getByText("Fallido")).toBeInTheDocument();
  });

  it("localizes the error of a job that kept stopping the worker", () => {
    render(<JobsTable jobs={[{ ...jobs[0], error: "job_abandoned_repeatedly" }]} onRetry={vi.fn()} />);

    expect(screen.getByText(/Bento se cerró varias veces/)).toBeInTheDocument();
    expect(screen.queryByText("job_abandoned_repeatedly")).not.toBeInTheDocument();
  });

  it("labels the Google Fotos import job", () => {
    render(<JobsTable jobs={[{ ...jobs[0], error: null, type: "takeout_import" }]} onRetry={vi.fn()} />);

    expect(screen.getByText("Importando desde Google Fotos")).toBeInTheDocument();
  });
});
