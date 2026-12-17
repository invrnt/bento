import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { TakeoutApi } from "../../api/takeout";
import { TooManyFilesError } from "../../features/onboarding/desktopHost";
import { TakeoutImportDialog, takeoutUrl } from "../../features/takeout/TakeoutImportDialog";
import type { TakeoutPickers } from "../../features/takeout/useTakeoutImport";
import { FakeHttpError, sequence } from "../core/testkit";
import { preview, takeoutFakes, takeoutImport } from "./fixtures";

function renderDialog(api: TakeoutApi, pickers?: TakeoutPickers) {
  const onClose = vi.fn();
  const onNavigate = vi.fn();
  render(
    <TakeoutImportDialog
      api={api}
      onClose={onClose}
      onNavigate={onNavigate}
      open
      pickers={pickers}
      pollIntervalMs={5}
    />,
  );
  return { onClose, onNavigate };
}

describe("TakeoutImportDialog", () => {
  it("explains how to get a Takeout and offers both pickers", async () => {
    const { pickers, takeout } = takeoutFakes();
    renderDialog(takeout, pickers);

    const dialog = await screen.findByRole("dialog", { name: "Importar desde Google Fotos" });
    expect(await within(dialog).findByRole("heading", { name: "Cómo conseguir tu exportación" })).toBeInTheDocument();
    const link = within(dialog).getByRole("link", { name: /takeout\.google\.com/ });
    expect(link).toHaveAttribute("href", takeoutUrl);
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
    expect(within(dialog).getByText("Elige solo Google Fotos y el formato .zip.")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Elegir archivos .zip" })).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Elegir carpeta" })).toBeInTheDocument();
  });

  it("opens takeout.google.com through the desktop host, or as a plain link without it", async () => {
    const { pickers, takeout } = takeoutFakes();
    const openTakeout = vi.fn(() => true);
    renderDialog(takeout, { ...pickers, openTakeout });
    const link = await screen.findByRole("link", { name: /takeout\.google\.com/ });
    // `fireEvent.click` is false when the click's default (following the link) was prevented.
    expect(fireEvent.click(link)).toBe(false);
    expect(openTakeout).toHaveBeenCalledTimes(1);

    openTakeout.mockReturnValue(false);
    expect(fireEvent.click(link)).toBe(true);
  });

  it("says how many files can be picked when too many were chosen", async () => {
    const { pickers, takeout } = takeoutFakes();
    renderDialog(takeout, {
      ...pickers,
      pickZips: async () => {
        throw new TooManyFilesError(200);
      },
    });
    fireEvent.click(await screen.findByRole("button", { name: "Elegir archivos .zip" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Elige como máximo 200 archivos.");
  });

  it("asks for the desktop app when there is no desktop bridge", async () => {
    const { takeout } = takeoutFakes();
    renderDialog(takeout);

    expect(await screen.findByText(/abre Bento en la aplicación de escritorio/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Elegir archivos .zip" })).not.toBeInTheDocument();
  });

  it("previews the counts with Spanish number formatting and starts the import", async () => {
    const { api, pickers, takeout } = takeoutFakes({
      "GET /imports/takeout/tki_1": takeoutImport(),
      "POST /imports/takeout": takeoutImport(),
      "POST /imports/takeout/preview": preview,
    });
    renderDialog(takeout, pickers);

    fireEvent.click(await screen.findByRole("button", { name: "Elegir archivos .zip" }));
    const summary = await screen.findByRole("region", { name: "Lo que se importará" });
    const stat = (label: string) => within(summary).getByText(label).nextElementSibling?.textContent;
    expect(stat("Fotos")).toBe("8.412");
    expect(stat("Videos")).toBe("1.203");
    expect(stat("Álbumes")).toBe("3");
    expect(stat("Favoritas")).toBe("312");
    expect(stat("Con ubicación")).toBe("6.120");
    expect(stat("Tamaño")).toBe("48,7 GB");
    expect(within(summary).getByText("2 archivos elegidos")).toBeInTheDocument();
    expect(within(summary).getByText("40 elementos de la papelera de Google no se importarán.")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Importar" }));
    expect(await screen.findByRole("heading", { name: "Importando desde Google Fotos…" })).toBeInTheDocument();
    expect(api.callsTo("POST /imports/takeout")).toHaveLength(1);
  });

  it("shows the reason a preview was refused", async () => {
    const { pickers, takeout } = takeoutFakes({
      "POST /imports/takeout/preview": () => {
        throw new FakeHttpError(422, "validation_failed", { reason: "not_a_takeout" });
      },
    });
    renderDialog(takeout, pickers);

    fireEvent.click(await screen.findByRole("button", { name: "Elegir carpeta" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Estos archivos no parecen una exportación de Google Fotos",
    );
    expect(screen.getByRole("button", { name: "Elegir archivos .zip" })).toBeInTheDocument();
  });

  it("opens on an unfinished import with its progress, current file and pause button", async () => {
    const running = takeoutImport();
    const { api, pickers, takeout } = takeoutFakes({
      "GET /imports/takeout": { imports: [running] },
      "GET /imports/takeout/tki_1": running,
      "POST /imports/takeout/tki_1/pause": takeoutImport({ status: "paused", updated_at: "2026-12-17T01:21:00Z" }),
    });
    renderDialog(takeout, pickers);

    const bar = await screen.findByRole("progressbar", { name: "Progreso de la importación" });
    expect(bar).toHaveAttribute("aria-valuenow", "55");
    expect(screen.getByText("5.255 de 9.615")).toBeInTheDocument();
    expect(screen.getByText("Importando IMG_20190704_101112.jpg")).toBeInTheDocument();
    expect(screen.getByText("Si cancelas, lo que ya se importó se queda en Bento.")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Pausar" }));
    expect(await screen.findByRole("heading", { name: "Importación en pausa" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Reanudar" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancelar importación" })).toBeInTheDocument();
    await waitFor(() => expect(api.callsTo("GET /imports/takeout/tki_1").length).toBeGreaterThan(0));
  });

  it("says the sources are missing and retries with resume", async () => {
    const missing = takeoutImport({ status: "source_missing" });
    const { api, pickers, takeout } = takeoutFakes({
      "GET /imports/takeout": { imports: [missing] },
      "GET /imports/takeout/tki_1": sequence(missing),
      "POST /imports/takeout/tki_1/resume": takeoutImport(),
    });
    renderDialog(takeout, pickers);

    expect(await screen.findByRole("alert")).toHaveTextContent("Vuelve a conectar el disco");
    fireEvent.click(screen.getByRole("button", { name: "Reintentar" }));
    await waitFor(() => expect(api.callsTo("POST /imports/takeout/tki_1/resume")).toHaveLength(1));
    expect(await screen.findByRole("button", { name: "Pausar" })).toBeInTheDocument();
  });

  it("summarizes a finished import and goes to Fotos", async () => {
    const running = takeoutImport({ duplicates: 0, failed: 0, imported: 10, skipped: 0 });
    const done = takeoutImport({
      current: null,
      duplicates: 1200,
      errors: [{ error: "content_unreadable", path: "Photos from 2020/broken.jpg" }],
      failed: 3,
      finished_at: "2026-12-17T02:00:00Z",
      imported: 8412,
      skipped: 0,
      status: "done",
      total: 9615,
    });
    const { pickers, takeout } = takeoutFakes({
      "GET /imports/takeout": { imports: [running] },
      "GET /imports/takeout/tki_1": done,
    });
    const { onClose, onNavigate } = renderDialog(takeout, pickers);

    expect(await screen.findByRole("heading", { name: "Importación terminada" })).toBeInTheDocument();
    expect(screen.getByText("8.412 importadas · 1.200 ya estaban en Bento · 3 con error")).toBeInTheDocument();
    expect(screen.getByText("Photos from 2020/broken.jpg")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Pausar" })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Ver en Fotos" }));
    expect(onClose).toHaveBeenCalled();
    expect(onNavigate).toHaveBeenCalledWith("/photos");
  });

  it("shows a started import as preparing, with cancel but no pause", async () => {
    const planning = takeoutImport({
      current: null,
      duplicates: 0,
      failed: 0,
      imported: 0,
      skipped: 0,
      status: "planning",
      total: 0,
    });
    const { pickers, takeout } = takeoutFakes({
      "GET /imports/takeout/tki_1": planning,
      "POST /imports/takeout": planning,
      "POST /imports/takeout/preview": preview,
    });
    renderDialog(takeout, pickers);

    fireEvent.click(await screen.findByRole("button", { name: "Elegir archivos .zip" }));
    fireEvent.click(await screen.findByRole("button", { name: "Importar" }));
    expect(await screen.findByRole("heading", { name: "Preparando la importación…" })).toBeInTheDocument();
    const bar = screen.getByRole("progressbar", { name: "Progreso de la importación" });
    expect(bar).not.toHaveAttribute("aria-valuenow");
    expect(screen.queryByText("0 de 0")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Pausar" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancelar importación" })).toBeInTheDocument();
  });

  it("says the disk is full when the engine paused the import", async () => {
    const paused = takeoutImport({ failed: 0, reason: "storage_full", status: "paused" });
    const { pickers, takeout } = takeoutFakes({
      "GET /imports/takeout": { imports: [paused] },
      "GET /imports/takeout/tki_1": paused,
    });
    renderDialog(takeout, pickers);

    expect(await screen.findByRole("alert")).toHaveTextContent("está lleno. Libera espacio y toca Reanudar.");
    expect(screen.getByRole("button", { name: "Reanudar" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /con error/ })).not.toBeInTheDocument();
  });

  it("says why planning failed", async () => {
    const planning = takeoutImport({ failed: 0, status: "planning", total: 0 });
    const failed = takeoutImport({ failed: 0, reason: "unreadable_zip", status: "failed", total: 0 });
    const { pickers, takeout } = takeoutFakes({
      "GET /imports/takeout": { imports: [planning] },
      "GET /imports/takeout/tki_1": failed,
    });
    renderDialog(takeout, pickers);

    expect(await screen.findByRole("heading", { name: "La importación se detuvo por un error" })).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("Uno de los archivos .zip está dañado o incompleto.");
    expect(screen.getByRole("button", { name: "Importar otra exportación" })).toBeInTheDocument();
  });

  it("retries the failed files of a finished import", async () => {
    const done = takeoutImport({ current: null, failed: 3, finished_at: "2026-12-17T02:00:00Z", status: "done" });
    const { api, pickers, takeout } = takeoutFakes({
      "GET /imports/takeout": { imports: [takeoutImport()] },
      "GET /imports/takeout/tki_1": done,
      "POST /imports/takeout/tki_1/retry-failed": takeoutImport({ failed: 0, status: "importing" }),
    });
    renderDialog(takeout, pickers);

    fireEvent.click(await screen.findByRole("button", { name: "Reintentar 3 con error" }));
    await waitFor(() => expect(api.callsTo("POST /imports/takeout/tki_1/retry-failed")).toHaveLength(1));
  });

  it("keeps keyboard focus inside the dialog when the step changes", async () => {
    const { pickers, takeout } = takeoutFakes({ "POST /imports/takeout/preview": preview });
    renderDialog(takeout, pickers);

    const pick = await screen.findByRole("button", { name: "Elegir archivos .zip" });
    pick.focus();
    fireEvent.click(pick);
    await screen.findByRole("region", { name: "Lo que se importará" });
    expect(screen.getByRole("dialog").contains(document.activeElement)).toBe(true);
  });
});
