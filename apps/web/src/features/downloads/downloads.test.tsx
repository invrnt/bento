import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { type DownloadEntry, downloadAssets, interceptDownloadClick } from "./assetDownloads";
import { DownloadsTrayView } from "./DownloadsTray";
import { summarizeDownloads } from "./downloadsModel";

function installBridge() {
  const downloads = {
    cancel: vi.fn(async () => undefined),
    clear: vi.fn(async () => undefined),
    list: vi.fn(async () => []),
    onChanged: vi.fn(() => () => undefined),
    showInFolder: vi.fn(async () => undefined),
    start: vi.fn(async () => ({ canceled: false, started: 1 })),
  };
  (window as unknown as { bento?: unknown }).bento = { downloads };
  return downloads;
}

afterEach(() => {
  delete (window as unknown as { bento?: unknown }).bento;
  vi.restoreAllMocks();
});

const entry = (overrides: Partial<DownloadEntry>): DownloadEntry => ({
  id: "d-1",
  name: "factura.pdf",
  receivedBytes: 0,
  state: "queued",
  totalBytes: 2048,
  ...overrides,
});

describe("downloadAssets", () => {
  it("hands files to the desktop host by id, name and size", async () => {
    const downloads = installBridge();
    const open = vi.spyOn(window, "open").mockImplementation(() => null);

    await downloadAssets([
      { href: "/api/assets/a1/download", id: "a1", name: "uno.pdf", sizeBytes: 10 },
      { id: "a2", name: "dos.jpg", sizeBytes: null },
    ]);

    expect(downloads.start).toHaveBeenCalledWith({
      items: [
        { assetId: "a1", name: "uno.pdf", sizeBytes: 10 },
        { assetId: "a2", name: "dos.jpg" },
      ],
    });
    expect(open).not.toHaveBeenCalled();
  });

  it("opens attachments in a browser", async () => {
    const open = vi.spyOn(window, "open").mockImplementation(() => null);
    await downloadAssets([{ href: "/api/assets/a1/download", id: "a1", name: "uno.pdf" }]);
    expect(open).toHaveBeenCalledWith("/api/assets/a1/download", "_blank", "noopener,noreferrer");
  });

  it("lets download links work in a browser and routes them to the host on desktop", () => {
    const browserEvent = { preventDefault: vi.fn() };
    interceptDownloadClick({ id: "a1", name: "uno.pdf" })(browserEvent);
    expect(browserEvent.preventDefault).not.toHaveBeenCalled();

    const downloads = installBridge();
    const desktopEvent = { preventDefault: vi.fn() };
    interceptDownloadClick({ id: "a1", name: "uno.pdf" })(desktopEvent);
    expect(desktopEvent.preventDefault).toHaveBeenCalled();
    expect(downloads.start).toHaveBeenCalledWith({ items: [{ assetId: "a1", name: "uno.pdf" }] });
  });
});

describe("DownloadsTray", () => {
  it("shows overall and per-file progress and cancels a running file", () => {
    const downloads = installBridge();
    render(
      <DownloadsTrayView
        entries={[
          entry({ id: "d-1", receivedBytes: 1024, state: "downloading" }),
          entry({ id: "d-2", name: "foto.jpg", state: "queued", totalBytes: 2048 }),
        ]}
      />,
    );

    expect(screen.getByRole("region", { name: "Descargas" })).toBeInTheDocument();
    expect(screen.getByText("Descargando 1 de 2")).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "Descargas" })).toHaveAttribute("aria-valuenow", "25");
    expect(screen.getByText("En espera")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cerrar descargas" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Cancelar descarga de factura.pdf" }));
    expect(downloads.cancel).toHaveBeenCalledWith("d-1");
  });

  it("offers to show finished files in their folder and reports failures", () => {
    const downloads = installBridge();
    render(
      <DownloadsTrayView
        entries={[
          entry({ id: "d-1", receivedBytes: 2048, state: "completed" }),
          entry({ error: "disk_full", id: "d-2", name: "video.mp4", state: "failed" }),
        ]}
      />,
    );

    expect(screen.getByText("1 archivo descargado")).toBeInTheDocument();
    expect(screen.getByText("1 descarga falló")).toBeInTheDocument();
    expect(screen.getByText("No hay espacio en el disco")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Mostrar factura.pdf en la carpeta" }));
    expect(downloads.showInFolder).toHaveBeenCalledWith("d-1");
    fireEvent.click(screen.getByRole("button", { name: "Cerrar descargas" }));
    expect(downloads.clear).toHaveBeenCalled();
  });

  it("renders nothing without downloads", () => {
    const { container } = render(<DownloadsTrayView entries={[]} />);
    expect(container).toBeEmptyDOMElement();
  });
});

describe("summarizeDownloads", () => {
  it("leaves cancelled files out and waits for unknown sizes", () => {
    expect(
      summarizeDownloads([
        entry({ receivedBytes: 512, state: "downloading" }),
        entry({ id: "d-2", state: "cancelled" }),
      ]),
    ).toMatchObject({ busy: true, cancelled: 1, percent: 25, total: 1 });
    expect(summarizeDownloads([entry({ state: "preparing", totalBytes: null })]).percent).toBeNull();
  });
});
